//! Codex-style inline terminal UI. A pure view over the public JSONL CLI
//! (`run` / `resume` / `inspect` / `wasm-list`): frames, WASM scratch, budgets and
//! persistence all stay in the Setun runtime child process.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use setun::control::debug_log;
use std::{
    collections::{BTreeMap, VecDeque},
    io::{self, IsTerminal, Read, Write},
    os::fd::AsRawFd,
    process::{Child, ChildStdout, Command, Stdio},
    time::Instant,
};

pub fn safe_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

// ---------- styled text ----------
type Sty = &'static str;
type Chars = Vec<(char, Sty)>;

fn cw(c: char) -> usize {
    let u = c as u32;
    if (0x300..=0x36F).contains(&u) || (0x200B..=0x200F).contains(&u) || (0xFE00..=0xFE0F).contains(&u)
    {
        0
    } else if (0x1100..=0x115F).contains(&u)
        || (0x2E80..=0xA4CF).contains(&u)
        || (0xAC00..=0xD7A3).contains(&u)
        || (0xF900..=0xFAFF).contains(&u)
        || (0xFE30..=0xFE4F).contains(&u)
        || (0xFF00..=0xFF60).contains(&u)
        || (0xFFE0..=0xFFE6).contains(&u)
        || (0x1F300..=0x1FAFF).contains(&u)
        || (0x20000..=0x3FFFD).contains(&u)
    {
        2
    } else {
        1
    }
}
fn plain(text: &str, style: Sty) -> Chars {
    text.chars().map(|c| (c, style)).collect()
}
/// Minimal inline markdown: **bold** and `code`.
fn inline(text: &str, base: Sty) -> Chars {
    let (mut out, mut bold, mut code) = (Chars::new(), false, false);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if c == '`' {
            code = !code;
        } else if c == '*' && !code && it.peek() == Some(&'*') {
            it.next();
            bold = !bold;
        } else {
            out.push((c, if code { "36" } else if bold { "1" } else { base }));
        }
    }
    out
}
fn wrap(chars: &[(char, Sty)], width: usize) -> Vec<Chars> {
    let width = width.max(4);
    let (mut rows, mut row, mut w, mut space) = (vec![], Chars::new(), 0, None);
    for &(c, s) in chars {
        if c == '\n' {
            rows.push(std::mem::take(&mut row));
            (w, space) = (0, None);
            continue;
        }
        let c = if c == '\t' { ' ' } else { c };
        let n = cw(c);
        if w + n > width {
            if let Some(i) = space.filter(|_| c != ' ') {
                let rest = row.split_off(i);
                rows.push(std::mem::replace(&mut row, rest));
                w = row.iter().map(|(c, _)| cw(*c)).sum();
            } else {
                rows.push(std::mem::take(&mut row));
                w = 0;
                if c == ' ' {
                    space = None;
                    continue;
                }
            }
            space = None;
        }
        row.push((c, s));
        w += n;
        if c == ' ' {
            space = Some(row.len());
        }
    }
    rows.push(row);
    rows
}
fn paint(row: &[(char, Sty)]) -> String {
    let (mut out, mut cur) = (String::new(), "");
    for &(c, s) in row {
        if s != cur {
            out.push_str("\x1b[0m");
            if !s.is_empty() {
                out.push_str(&format!("\x1b[{s}m"));
            }
            cur = s;
        }
        out.push(c);
    }
    if !cur.is_empty() {
        out.push_str("\x1b[0m");
    }
    out
}
fn clip(text: &str, max: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(max)
        .map(|l| l.chars().take(240).collect())
        .collect();
    if lines.len() > max {
        out.push(format!("… +{} lines", lines.len() - max));
    }
    out
}

// ---------- history cells ----------
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Kind {
    User,
    Assistant,
    Tool,
    Info,
    Error,
}
#[derive(Debug)]
pub struct Cell {
    pub kind: Kind,
    pub title: String,
    pub detail: Vec<String>,
}
impl Cell {
    fn new(kind: Kind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: safe_text(&title.into()),
            detail: vec![],
        }
    }
    fn detail(mut self, lines: Vec<String>) -> Self {
        self.detail = lines.iter().map(|l| safe_text(l)).collect();
        self
    }
    pub fn lines(&self, width: usize) -> Vec<String> {
        let body = width.saturating_sub(2);
        let (bullet, chars): (Chars, Chars) = match self.kind {
            Kind::User => (plain("› ", "1;2"), plain(&self.title, "1")),
            Kind::Assistant => {
                let (mut all, mut fence) = (Chars::new(), false);
                for (i, line) in self.title.lines().enumerate() {
                    if i > 0 {
                        all.push(('\n', ""));
                    }
                    if line.trim_start().starts_with("```") {
                        fence = !fence;
                        all.extend(plain(line.trim_start().trim_start_matches('`'), "2"));
                    } else if fence {
                        all.extend(plain(line, "36"));
                    } else if line.starts_with('#') {
                        all.extend(inline(line.trim_start_matches('#').trim_start(), "1"));
                    } else {
                        all.extend(inline(line, ""));
                    }
                }
                (plain("• ", ""), all)
            }
            Kind::Tool => (plain("• ", "2"), inline(&self.title, "")),
            Kind::Info => (plain("• ", "2"), inline(&self.title, "2")),
            Kind::Error => (plain("■ ", "31"), plain(&self.title, "31")),
        };
        let mut out = vec![String::new()];
        for (i, row) in wrap(&chars, body).into_iter().enumerate() {
            let mut line = if i == 0 { bullet.clone() } else { plain("  ", "") };
            line.extend(row);
            out.push(paint(&line));
        }
        let mut first = true;
        for d in &self.detail {
            for row in wrap(&plain(d, "2"), width.saturating_sub(4)) {
                let mut line = plain(if first { "  └ " } else { "    " }, "2");
                first = false;
                line.extend(row);
                out.push(paint(&line));
            }
        }
        out
    }
}

/// Folds runtime JSONL events into history cells and live activity.
#[derive(Default)]
pub struct View {
    pub session: Option<String>,
    pub activity: String,
    pub usage: Value,
    pub depth: usize,
    pub stopped: bool,
    pub failed: bool,
    tools: BTreeMap<String, (String, Value)>,
}
impl View {
    pub fn event(&mut self, event: &Value) -> Option<Cell> {
        if let Some(id) = event["session"].as_str() {
            self.session = Some(id.into());
        }
        let d = &event["data"];
        let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
        match event["kind"].as_str()? {
            "assistant" if d["host_generated"] != true => d["message"]["content"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|s| Cell::new(Kind::Assistant, s)),
            "provider_request" => {
                self.activity = "Thinking".into();
                None
            }
            "tool_started" => {
                let name = text(&d["call"]["name"]);
                let args = serde_json::from_str(d["call"]["arguments"].as_str().unwrap_or(""))
                    .unwrap_or(Value::Null);
                self.activity = format!("Running {name}");
                self.tools.insert(text(&d["call"]["id"]), (name, args));
                None
            }
            "tool_completed" => {
                let (name, a) = self.tools.remove(d["call_id"].as_str()?)?;
                let r = &d["output"]["result"];
                let first = |v: &Value| text(v).lines().next().unwrap_or("").to_owned();
                let (title, detail) = match name.as_str() {
                    "shell" => {
                        let mut lines = clip(&format!("{}\n{}", text(&r["stdout"]), text(&r["stderr"])), 6);
                        if r["interrupted"] == true {
                            lines.push("interrupted; side effects may have occurred".into());
                        } else if r["exit_code"].as_i64().is_some_and(|c| c != 0) {
                            lines.push(format!("exit {}", r["exit_code"]));
                        }
                        (format!("**Ran** `{}`", first(&a["command"])), lines)
                    }
                    "read_file" => (format!("**Read** `{}`", text(&a["path"])), vec![]),
                    "write_file" => (format!("**Wrote** `{}`", text(&a["path"])), vec![]),
                    "wasm_run" => {
                        let mut lines = clip(&text(&a["code"]), 4);
                        if !r["execution_handle"].is_null() {
                            lines.push(format!(
                                "result {}{}",
                                r["result"].to_string().chars().take(200).collect::<String>(),
                                if r["verified"] == true { " · Lean verified ✓" } else { "" }
                            ));
                            lines.extend(clip(&text(&r["stdout"]), 4));
                        }
                        (
                            format!("**WASM** ran `{}`", a["name"].as_str().unwrap_or("scratch")),
                            lines,
                        )
                    }
                    "wasm_fork" => (
                        format!("**WASM** forked `{}` → `{}`", text(&a["name"]), text(&a["to"])),
                        vec![],
                    ),
                    "wasm_list" => ("**WASM** listed machines".into(), vec![]),
                    "work_verify" => (
                        "**Verified** execution with Lean".into(),
                        vec![format!("{} · verified {}", text(&a["spec_id"]), r["verified"])],
                    ),
                    "inspect_evidence" => (
                        format!("**Inspected** evidence `{:.12}`", text(&a["handle"])),
                        vec![],
                    ),
                    "mem" => (
                        format!("**Memory** {}", text(&a["operation"]["op"])),
                        clip(&text(&a["operation"]["title"]), 1),
                    ),
                    other => (format!("**Tool** {other}"), vec![]),
                };
                let (title, mut detail) = if a.is_null() {
                    // Unparseable arguments: the provider response was cut off mid tool call.
                    (format!("**{name} failed** · tool call was cut off by the output limit"), vec![])
                } else {
                    (title, detail)
                };
                if let Some(error) = r["error"].as_str() {
                    detail.extend(clip(&format!("error: {error}"), 3));
                }
                Some(Cell::new(Kind::Tool, title).detail(detail))
            }
            "frame_pushed" => {
                self.depth += 1;
                self.activity = "Working in child frame".into();
                Some(
                    Cell::new(Kind::Tool, format!("**Frame pushed** `{:.8}`", text(&d["frame"])))
                        .detail(clip(&text(&d["task"]), 3)),
                )
            }
            "frame_returned" => {
                self.depth = self.depth.saturating_sub(1);
                let mut lines = clip(&text(&d["summary"]), 4);
                for q in d["unresolved"].as_array().into_iter().flatten() {
                    lines.push(format!("unresolved: {}", text(q)));
                }
                Some(
                    Cell::new(Kind::Tool, format!("**Frame returned** `{:.8}`", text(&d["frame"])))
                        .detail(lines),
                )
            }
            "mem_transition" => {
                self.activity = "Updating task memory".into();
                None
            }
            "provider_truncated" => {
                self.activity = "Retrying after the output limit".into();
                Some(Cell::new(Kind::Info, format!("Model used its whole {}-token output budget on thinking; retrying with a nudge.", d["output_tokens"])))
            }
            "session_stopped" => {
                self.stopped = true;
                self.failed = d["reason"] != "completed";
                self.usage = d["usage"].clone();
                let reason = text(&d["reason"]);
                match reason.as_str() {
                    "completed" => None,
                    "error" => Some(Cell::new(Kind::Error, format!("Turn failed: {}", text(&d["error"])))),
                    "open_tasks" => Some(Cell::new(Kind::Info, "Turn ended with open tasks in task memory (the model could not close them). /tree shows them; /mem can drop or reopen them, or just keep chatting.")),
                    "cancelled" => Some(Cell::new(Kind::Error, "Turn cancelled; session is persisted. /resume continues it.")),
                    _ => Some(Cell::new(Kind::Error, format!("Turn stopped: {reason}. Raise the ceiling with `setun resume … --turns/--tokens/--seconds`."))),
                }
            }
            _ => None,
        }
    }
}

// ---------- terminal ----------
struct Raw(libc::termios);
impl Raw {
    fn enter() -> Result<Self> {
        // termios is plain C data, fully initialised by tcgetattr before use.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            ensure!(libc::tcgetattr(0, &mut t) == 0, "cannot read terminal mode");
            let old = t;
            libc::cfmakeraw(&mut t);
            ensure!(libc::tcsetattr(0, libc::TCSANOW, &t) == 0, "cannot set raw mode");
            print!("\x1b[?2004h");
            Ok(Self(old))
        }
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
        }
        print!("\x1b[?2004l\x1b[?25h\x1b[0m");
        let _ = io::stdout().flush();
    }
}
fn size() -> (usize, usize) {
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    (80, 24)
}

#[derive(Debug, PartialEq)]
pub enum Key {
    Char(char),
    Paste(String),
    Enter,
    Newline,
    Back,
    Del,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Tab,
    Esc,
    Ctrl(u8),
}
/// Decodes raw terminal bytes; incomplete sequences stay in `pending`.
pub fn parse(pending: &mut Vec<u8>, paste: &mut Option<Vec<u8>>) -> Vec<Key> {
    const END: &[u8] = b"\x1b[201~";
    let b = pending.clone();
    let (mut keys, mut i) = (vec![], 0);
    while i < b.len() {
        if let Some(p) = paste {
            if let Some(j) = b[i..].windows(END.len()).position(|w| w == END) {
                p.extend_from_slice(&b[i..i + j]);
                let text = String::from_utf8_lossy(p).replace("\r\n", "\n").replace('\r', "\n");
                keys.push(Key::Paste(safe_text(&text)));
                *paste = None;
                i += j + END.len();
                continue;
            }
            let keep = (b.len() - i).min(END.len() - 1);
            p.extend_from_slice(&b[i..b.len() - keep]);
            i = b.len() - keep;
            break;
        }
        let arrow = |c: u8| match c {
            b'A' => Some(Key::Up),
            b'B' => Some(Key::Down),
            b'C' => Some(Key::Right),
            b'D' => Some(Key::Left),
            b'H' => Some(Key::Home),
            b'F' => Some(Key::End),
            _ => None,
        };
        match b[i] {
            0x1b if i + 1 >= b.len() => {
                keys.push(Key::Esc);
                i += 1;
            }
            0x1b if b[i + 1] == b'[' => {
                let Some(j) = b[i + 2..].iter().position(|c| (0x40..=0x7e).contains(c)) else {
                    break;
                };
                let (body, fin) = (&b[i + 2..i + 2 + j], b[i + 2 + j]);
                i += j + 3;
                match (body, fin) {
                    (b"200", b'~') => *paste = Some(vec![]),
                    (b"3", b'~') => keys.push(Key::Del),
                    (b"1" | b"7", b'~') => keys.push(Key::Home),
                    (b"4" | b"8", b'~') => keys.push(Key::End),
                    (b"13;2", b'u') | (b"27;2;13", b'~') => keys.push(Key::Newline),
                    _ => keys.extend(arrow(fin)),
                }
            }
            0x1b if b[i + 1] == b'O' => {
                if i + 2 >= b.len() {
                    break;
                }
                keys.extend(arrow(b[i + 2]));
                i += 3;
            }
            0x1b if b[i + 1] == b'\r' => {
                keys.push(Key::Newline);
                i += 2;
            }
            0x1b => {
                keys.push(Key::Esc);
                i += 1;
            }
            b'\r' => {
                keys.push(Key::Enter);
                i += 1;
            }
            b'\n' => {
                keys.push(Key::Newline);
                i += 1;
            }
            b'\t' => {
                keys.push(Key::Tab);
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(Key::Back);
                i += 1;
            }
            c if c < 0x20 => {
                keys.push(Key::Ctrl(c + 0x60));
                i += 1;
            }
            c => {
                let n = match c {
                    0xC0..=0xDF => 2,
                    0xE0..=0xEF => 3,
                    0xF0..=0xF7 => 4,
                    _ => 1,
                };
                if i + n > b.len() {
                    break;
                }
                if let Ok(s) = std::str::from_utf8(&b[i..i + n]) {
                    keys.extend(s.chars().map(Key::Char));
                }
                i += n;
            }
        }
    }
    pending.drain(..i);
    keys
}

// ---------- application ----------
const COMMANDS: &[(&str, &str)] = &[
    ("/status", "session, budgets and harness state"),
    ("/frames", "recoverable frame stack of this session"),
    ("/wasm", "persistent WASM scratch machines"),
    ("/tree", "memory task tree (wasm-mem) or frame tree; /tree TASK_ID"),
    ("/push", "load a task frame into context: /push TASK_ID"),
    ("/pop", "close + clean up the current task frame: /pop RESULT"),
    ("/trim", "retire finished rounds from the context now: /trim [KEEP]"),
    ("/autotrim", "toggle trimming automatically after every turn"),
    ("/logs", "path and tail of the local debug log"),
    ("/mem", "raw memory operation: /mem {\"op\":\"next\"}"),
    ("/resume", "continue the session without a new message"),
    ("/new", "start a fresh session in this workspace"),
    ("/help", "keys and commands"),
    ("/quit", "exit Setun"),
];
const HELP: &str = "Setun chat — Codex-style terminal UI over the Setun runtime\n\nsetun chat --workspace DIR [--task TEXT] [run provider/budget options]\nsetun chat --workspace DIR --session ID\n\n/status /frames /wasm /tree [ID] /push ID /pop RESULT /trim [KEEP] /autotrim /logs /mem JSON /resume /new /help /quit\n\nEnter send · Ctrl-J newline · Esc or Ctrl-C interrupt turn · Ctrl-D exit\nMessages typed while a turn runs are queued. Budgets are cumulative per session.\n";

struct Turn {
    child: Child,
    out: ChildStdout,
    buf: Vec<u8>,
    began: Instant,
}
struct App {
    workspace: String,
    options: BTreeMap<String, String>,
    shell: bool,
    view: View,
    turn: Option<Turn>,
    out: Vec<String>,
    buf: Vec<char>,
    cur: usize,
    sel: usize,
    past: Vec<String>,
    past_at: usize,
    queue: VecDeque<String>,
    up: usize,
    tick: usize,
    armed: bool,
    autotrim: bool,
    token_limit: u64,
}
impl App {
    fn width(&self) -> usize {
        size().0.saturating_sub(1).max(20)
    }
    fn push(&mut self, cell: Cell) {
        let width = self.width();
        self.out.extend(cell.lines(width));
    }
    fn popup(&self) -> Vec<&'static (&'static str, &'static str)> {
        let text: String = self.buf.iter().collect();
        if !text.starts_with('/') || text.contains([' ', '\n']) {
            return vec![];
        }
        COMMANDS.iter().filter(|(c, _)| c.starts_with(&text)).collect()
    }
    fn draw(&mut self) -> Result<()> {
        let (width, rows) = (self.width(), size().1);
        let mut pane = vec![String::new()];
        if let Some(turn) = &self.turn {
            let secs = turn.began.elapsed().as_secs();
            let label = if self.view.activity.is_empty() { "Working" } else { &self.view.activity };
            // Shimmer: a bright band sweeps across the dim label.
            let band = self.tick % (label.chars().count() + 8);
            let mut line = plain(if self.tick % 8 < 4 { "• " } else { "◦ " }, "");
            line.extend(label.chars().enumerate().map(|(i, c)| {
                (c, if i + 4 >= band && i < band { "1" } else { "2;1" })
            }));
            let frames = if self.view.depth > 0 { format!(" • frame depth {}", self.view.depth) } else { String::new() };
            line.extend(plain(&format!(" ({secs}s{frames} • esc to interrupt)"), "2"));
            pane.push(paint(&line));
            for q in &self.queue {
                let first: String = q.lines().next().unwrap_or("").chars().take(width.saturating_sub(6)).collect();
                pane.push(paint(&plain(&format!("  ↳ {first}"), "2")));
            }
            pane.push(String::new());
        }
        let (mut row, mut col, mut at) = (String::new(), 0, (pane.len(), 2));
        let start = pane.len();
        let prefix = |n: usize| if n == start { "\x1b[1m›\x1b[0m " } else { "  " };
        row.push_str(prefix(pane.len()));
        for (i, &c) in self.buf.iter().enumerate() {
            if c == '\n' || col + cw(c) > width - 2 {
                pane.push(std::mem::take(&mut row));
                row.push_str(prefix(pane.len()));
                col = 0;
            }
            if i == self.cur {
                at = (pane.len(), col + 2);
            }
            if c != '\n' {
                row.push(c);
                col += cw(c);
            }
        }
        if self.cur == self.buf.len() {
            at = (pane.len(), col + 2);
        }
        if self.buf.is_empty() {
            row.push_str("\x1b[2mAsk Setun to do anything\x1b[0m");
        }
        pane.push(row);
        pane.push(String::new());
        let popup = self.popup();
        if popup.is_empty() {
            let left = match (&self.turn, self.view.usage["tokens"].as_u64()) {
                _ if self.armed => "ctrl + c again to quit".to_owned(),
                (_, Some(used)) if self.token_limit > 0 => format!(
                    "/ for commands · {}% token budget left",
                    100u64.saturating_sub(used.saturating_mul(100) / self.token_limit)
                ),
                _ => "/ for commands · ⏎ send · ⌃J newline · ⌃D quit".to_owned(),
            };
            pane.push(paint(&plain(&format!("  {left}"), "2")));
        } else {
            self.sel = self.sel.min(popup.len() - 1);
            for (i, (name, about)) in popup.iter().enumerate() {
                let text: String = format!("  {name:<10} {about}").chars().take(width).collect();
                pane.push(paint(&plain(&text, if i == self.sel { "36;1" } else { "2" })));
            }
        }
        // Keep the pane inside the screen so relative cursor motion stays valid.
        let drop = pane.len().saturating_sub(rows.saturating_sub(1).max(3));
        pane.drain(..drop.min(at.0));
        at.0 -= drop.min(at.0);
        let mut s = String::from("\x1b[?2026h\x1b[?25l");
        if self.up > 0 {
            s.push_str(&format!("\x1b[{}A", self.up));
        }
        s.push_str("\r\x1b[J");
        for line in self.out.drain(..) {
            s.push_str(&line);
            s.push_str("\r\n");
        }
        s.push_str(&pane.join("\r\n"));
        let back = pane.len() - 1 - at.0;
        if back > 0 {
            s.push_str(&format!("\x1b[{back}A"));
        }
        s.push_str(&format!("\r\x1b[{}C\x1b[?25h\x1b[?2026l", at.1));
        self.up = at.0;
        let mut stdout = io::stdout().lock();
        stdout.write_all(s.as_bytes())?;
        stdout.flush()?;
        Ok(())
    }
    fn cli(&self, args: &[&str]) -> Result<Value> {
        let out = Command::new(std::env::current_exe()?)
            .args(args)
            .args(["--workspace", &self.workspace])
            .stdin(Stdio::null())
            .output()?;
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        debug_log(
            "tui_cli",
            json!({"args":args,"code":out.status.code(),"stderr":stderr,"stdout_bytes":out.stdout.len()}),
        );
        if !out.status.success() {
            bail!("{stderr}");
        }
        Ok(serde_json::from_slice(&out.stdout)?)
    }
    fn inspect(&mut self) -> Result<Value> {
        let id = self.view.session.clone().context("No session yet. Type a task to start one.")?;
        let state = self.cli(&["inspect", "--session", &id])?;
        self.view.usage = state["usage"].clone();
        self.token_limit = state["config"]["limits"]["tokens"].as_u64().unwrap_or(0);
        Ok(state)
    }
    fn mem(&mut self, op: Value) -> Result<Value> {
        let id = self.view.session.clone().context("No session yet. Type a task to start one.")?;
        self.cli(&["mem", "--session", &id, "--operation", &op.to_string()])
            .context("memory operations need a wasm-mem session (--policy wasm-mem) that is not mid-turn")
    }
    fn trim(&mut self, keep: &str) -> Result<Cell> {
        let id = self.view.session.clone().context("No session yet. Type a task to start one.")?;
        let r = self.cli(&["trim", "--session", &id, "--keep", keep])?;
        Ok(if r["retired_rounds"] == 0 {
            Cell::new(Kind::Info, "**Trim** nothing to retire; the context is already minimal.")
        } else {
            Cell::new(Kind::Tool, format!("**Trimmed** {} rounds from the context", r["retired_rounds"])).detail(vec![
                format!("{} → {} bytes in the active frame", r["bytes_before"], r["bytes_after"]),
                format!("archived as {:.12}… (recoverable with inspect_evidence)", r["archive"].as_str().unwrap_or("?")),
            ])
        })
    }
    fn command(&mut self, line: &str) -> Result<bool> {
        let (name, arg) = line.split_once(' ').map_or((line, ""), |(n, a)| (n, a.trim()));
        let pretty = |v: &Value| clip(&serde_json::to_string_pretty(v).unwrap_or_default(), 60);
        match name {
            "/tree" => {
                let s = self.inspect()?;
                if s["memory"].is_null() {
                    // Frame tree: children indented under their parent.
                    fn walk(s: &Value, parent: &Value, depth: usize, out: &mut Vec<String>) {
                        for (id, f) in s["frames"].as_object().into_iter().flatten() {
                            if f["parent"] == *parent {
                                let task: String = f["messages"][1]["content"].as_str().unwrap_or("").lines().next().unwrap_or("").chars().take(70).collect();
                                out.push(format!("{}{} {:.8} [{}] {}", "  ".repeat(depth), if s["active"] == **id { "▶" } else { "•" }, id, f["status"].as_str().unwrap_or("?"), task));
                                walk(s, &Value::String(id.clone()), depth + 1, out);
                            }
                        }
                    }
                    let mut lines = vec![];
                    walk(&s, &Value::Null, 0, &mut lines);
                    self.push(Cell::new(Kind::Info, "**Frame tree**").detail(lines));
                } else {
                    let task = if arg.is_empty() { Value::Null } else { Value::String(arg.into()) };
                    let shown = self.mem(serde_json::json!({"op":"show","task_id":task,"cursor":null}))?;
                    // Indent tasks under their parent; roots are tasks whose parent is not on this page.
                    fn walk(tasks: &[Value], parent: Option<&str>, depth: usize, out: &mut Vec<String>) {
                        for t in tasks {
                            let pid = t["parent_id"].as_str();
                            let root = parent.is_none() && !tasks.iter().any(|o| o["id"].as_str() == pid && pid.is_some());
                            if (parent.is_some() && pid == parent) || root {
                                let mark = match t["status"].as_str().unwrap_or("") {
                                    "done" => "✔",
                                    "active" => "▶",
                                    "waiting" | "blocked" | "question" => "⏸",
                                    "dropped" => "✗",
                                    _ => "□",
                                };
                                let line = |v: &Value| v.as_str().unwrap_or("").lines().next().unwrap_or("").chars().take(70).collect::<String>();
                                let result = line(&t["result"]);
                                out.push(format!("{}{mark} {:.8} [{}] {}{}", "  ".repeat(depth), t["id"].as_str().unwrap_or("?"), t["status"].as_str().unwrap_or("?"), line(&t["title"]), if result.is_empty() { String::new() } else { format!(" → {result}") }));
                                if depth < 32 {
                                    walk(tasks, t["id"].as_str(), depth + 1, out);
                                }
                            }
                        }
                    }
                    let mut lines = vec![];
                    walk(shown["tasks"].as_array().map_or(&[][..], |t| t), None, 0, &mut lines);
                    if lines.is_empty() {
                        lines = pretty(&shown);
                    }
                    if let Some(next) = shown["next_cursor"].as_str() {
                        lines.push(format!("more: /mem {{\"op\":\"show\",\"task_id\":null,\"cursor\":\"{next}\"}}"));
                    }
                    lines.push("load a task with /push ID · close the current one with /pop RESULT".into());
                    self.push(Cell::new(Kind::Info, format!("**Memory tree** (version {})", shown["base_version"])).detail(lines));
                }
                return Ok(false);
            }
            "/logs" => {
                let path = std::env::var("SETUN_DEBUG_LOG").unwrap_or_default();
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                let mut tail: Vec<String> = lines[lines.len().saturating_sub(12)..].iter().map(|l| l.chars().take(200).collect()).collect();
                tail.insert(0, format!("{path} ({} records)", lines.len()));
                self.push(Cell::new(Kind::Info, "**Debug log**").detail(tail));
                return Ok(false);
            }
            "/trim" => {
                let report = self.trim(if arg.is_empty() { "1" } else { arg })?;
                self.push(report);
                return Ok(false);
            }
            "/autotrim" => {
                self.autotrim = !self.autotrim;
                self.push(Cell::new(Kind::Info, format!("Autotrim **{}** — finished rounds are {} after every turn.", if self.autotrim { "on" } else { "off" }, if self.autotrim { "archived out of the context" } else { "kept until the harness retires them" })));
                return Ok(false);
            }
            "/push" | "/pop" | "/mem" => {
                ensure!(!arg.is_empty(), "usage: /push TASK_ID · /pop RESULT · /mem JSON");
                let op = match name {
                    "/push" => serde_json::json!({"op":"push","task_id":arg}),
                    "/pop" => serde_json::json!({"op":"pop","result":arg,"evidence":[],"unresolved":[]}),
                    _ => serde_json::from_str(arg).context("operation must be JSON")?,
                };
                let result = self.mem(op)?;
                self.push(Cell::new(Kind::Tool, format!("**Memory** {} (manual)", &name[1..])).detail(pretty(&result)));
                return Ok(false);
            }
            _ => ensure!(arg.is_empty(), "{name} takes no argument"),
        }
        match line {
            "/quit" | "/exit" => return Ok(true),
            "/help" => self.push(Cell::new(Kind::Info, "Keys and commands").detail(
                HELP.lines().skip(5).filter(|l| !l.is_empty()).map(str::to_owned).collect(),
            )),
            "/new" => {
                self.view = View::default();
                self.push(Cell::new(Kind::Info, "Started a fresh conversation; the next message opens a new session."));
            }
            "/resume" | "/continue" => {
                ensure!(self.view.session.is_some(), "No session yet. Type a task to start one.");
                self.start(None)?;
            }
            "/status" => {
                let s = self.inspect()?;
                let (u, l) = (&s["usage"], &s["config"]["limits"]);
                let lines = vec![
                    format!("Session    {} ({})", s["id"].as_str().unwrap_or("?"), s["status"].as_str().unwrap_or("?")),
                    format!("Model      {}", s["config"]["model"].as_str().unwrap_or("?")),
                    format!("Harness    {} · {}", s["config"]["policy"].as_str().unwrap_or("?"), if s["memory"].is_null() { "frame memory" } else { "WASM task memory" }),
                    format!("Shell      {}", if s["config"]["shell"] == true { "enabled (UNSANDBOXED)" } else { "disabled" }),
                    format!("Turns      {} / {}", u["turns"], l["turns"]),
                    format!("Tools      {} / {}", u["tools"], l["tools"]),
                    format!("Tokens     {} / {} (conservative byte charge)", u["tokens"], l["tokens"]),
                    format!("Time       {}s / {}s", u["elapsed_ms"].as_u64().unwrap_or(0) / 1000, l["seconds"]),
                    format!("Frames     {} · active {:.8}", s["frames"].as_object().map_or(0, |f| f.len()), s["active"].as_str().unwrap_or("?")),
                ];
                self.push(Cell::new(Kind::Info, "**Status**").detail(lines));
            }
            "/frames" => {
                let s = self.inspect()?;
                let lines = s["frames"].as_object().into_iter().flatten().map(|(id, f)| {
                    let task: String = f["messages"][1]["content"].as_str().unwrap_or("").lines().next().unwrap_or("").chars().take(80).collect();
                    format!("{}{:.8}  {:<8}  {}", if s["active"] == **id { "▶ " } else { "  " }, id, f["status"].as_str().unwrap_or("?"), task)
                }).collect();
                self.push(Cell::new(Kind::Info, "**Frames**").detail(lines));
            }
            "/wasm" => {
                let id = self.view.session.clone().context("No session yet. Type a task to start one.")?;
                let list = self.cli(&["wasm-list", "--session", &id])?;
                let mut lines: Vec<String> = list["machines"].as_array().into_iter().flatten().map(|m| {
                    let mut m = m.clone();
                    let name = m["name"].as_str().unwrap_or("?").to_owned();
                    if let Some(o) = m.as_object_mut() { o.remove("name"); }
                    format!("{name}  {}", m.to_string().chars().take(160).collect::<String>())
                }).collect();
                if lines.is_empty() {
                    lines.push("no machines yet; the model creates them with wasm_run".into());
                }
                self.push(Cell::new(Kind::Info, "**WASM scratch machines**").detail(lines));
            }
            _ => bail!("Unknown command {line}. Type / to see commands."),
        }
        Ok(false)
    }
    fn start(&mut self, message: Option<&str>) -> Result<()> {
        let mut command = Command::new(std::env::current_exe()?);
        if let Some(id) = &self.view.session {
            command.args(["resume", "--workspace", &self.workspace, "--session", id]);
            if let Some(text) = message {
                command.args(["--instruction", text]);
            }
            if let Some(lean) = self.options.get("--lean-bin") {
                command.args(["--lean-bin", lean]);
            }
            if self.shell {
                command.arg("--enable-shell");
            }
        } else {
            let task = message.context("No session yet. Type a task to start one.")?;
            command.args(["run", "--workspace", &self.workspace, "--task", task]);
            for (key, value) in &self.options {
                command.args([key, value]);
            }
            if self.shell {
                command.arg("--enable-shell");
            }
        }
        if let Some(text) = message {
            self.push(Cell::new(Kind::User, text));
        }
        debug_log(
            "tui_turn_start",
            json!({"args":command.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>()}),
        );
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start runtime; check executable permissions")?;
        let out = child.stdout.take().context("runtime stdout unavailable")?;
        self.view.activity.clear();
        self.view.stopped = false;
        self.view.failed = false;
        self.turn = Some(Turn { child, out, buf: vec![], began: Instant::now() });
        Ok(())
    }
    fn interrupt(&mut self) {
        if let Some(turn) = &self.turn {
            self.view.activity = "Interrupting".into();
            // Only our own runtime child is signalled; it persists a cancellation boundary.
            unsafe {
                libc::kill(turn.child.id() as i32, libc::SIGINT);
            }
        }
    }
    fn submit(&mut self, line: String) -> Result<bool> {
        if line.is_empty() {
            return Ok(false);
        }
        if self.past.last() != Some(&line) {
            self.past.push(line.clone());
        }
        self.past_at = self.past.len();
        if line == "/quit" || line == "/exit" {
            return Ok(true);
        }
        debug_log("tui_input", json!({"line":line,"queued":self.turn.is_some()}));
        if self.turn.is_some() {
            self.queue.push_back(line);
            return Ok(false);
        }
        let result = if line.starts_with('/') {
            self.command(&line)
        } else {
            self.start(Some(&line)).map(|_| false)
        };
        result.or_else(|error| {
            debug_log("tui_error", json!({"input":line,"error":format!("{error:#}")}));
            self.push(Cell::new(Kind::Error, format!("{error:#}")));
            Ok(false)
        })
    }
    fn set(&mut self, text: &str) {
        self.buf = text.chars().collect();
        self.cur = self.buf.len();
    }
    /// Returns true when the application should exit.
    fn key(&mut self, key: Key) -> Result<bool> {
        let popup = self.popup();
        let armed = std::mem::take(&mut self.armed);
        match key {
            Key::Char(c) => {
                self.buf.insert(self.cur, c);
                self.cur += 1;
            }
            Key::Paste(text) => {
                for c in text.chars() {
                    self.buf.insert(self.cur, c);
                    self.cur += 1;
                }
            }
            Key::Newline => {
                self.buf.insert(self.cur, '\n');
                self.cur += 1;
            }
            Key::Enter => {
                let line = match popup.get(self.sel) {
                    Some((name, _)) => name.to_string(),
                    None => self.buf.iter().collect::<String>().trim().to_owned(),
                };
                self.set("");
                self.sel = 0;
                return self.submit(line);
            }
            Key::Tab => {
                if let Some((name, _)) = popup.get(self.sel) {
                    self.set(name);
                }
            }
            Key::Back if self.cur > 0 => {
                self.cur -= 1;
                self.buf.remove(self.cur);
            }
            Key::Del if self.cur < self.buf.len() => {
                self.buf.remove(self.cur);
            }
            Key::Left => self.cur = self.cur.saturating_sub(1),
            Key::Right => self.cur = (self.cur + 1).min(self.buf.len()),
            Key::Home | Key::Ctrl(b'a') => self.cur = 0,
            Key::End | Key::Ctrl(b'e') => self.cur = self.buf.len(),
            Key::Up if !popup.is_empty() => self.sel = self.sel.saturating_sub(1),
            Key::Down if !popup.is_empty() => self.sel += 1,
            Key::Up if self.past_at > 0 => {
                self.past_at -= 1;
                let text = self.past[self.past_at].clone();
                self.set(&text);
            }
            Key::Down if self.past_at < self.past.len() => {
                self.past_at += 1;
                let text = self.past.get(self.past_at).cloned().unwrap_or_default();
                self.set(&text);
            }
            Key::Ctrl(b'u') => {
                self.buf.drain(..self.cur);
                self.cur = 0;
            }
            Key::Ctrl(b'k') => self.buf.truncate(self.cur),
            Key::Ctrl(b'w') => {
                let mut i = self.cur;
                while i > 0 && self.buf[i - 1] == ' ' {
                    i -= 1;
                }
                while i > 0 && self.buf[i - 1] != ' ' {
                    i -= 1;
                }
                self.buf.drain(i..self.cur);
                self.cur = i;
            }
            Key::Esc if self.turn.is_some() => self.interrupt(),
            Key::Ctrl(b'c') => {
                if !self.buf.is_empty() {
                    self.set("");
                } else if self.turn.is_some() {
                    self.interrupt();
                } else if armed {
                    return Ok(true);
                } else {
                    self.armed = true;
                }
            }
            Key::Ctrl(b'd') if self.buf.is_empty() => return Ok(true),
            _ => {}
        }
        Ok(false)
    }
    fn feed(&mut self) -> Result<()> {
        let Some(turn) = &mut self.turn else { return Ok(()) };
        let mut chunk = [0u8; 65536];
        let n = turn.out.read(&mut chunk)?;
        turn.buf.extend_from_slice(&chunk[..n]);
        let mut cells = vec![];
        while let Some(end) = turn.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = turn.buf.drain(..=end).collect();
            if let Ok(event) = serde_json::from_slice::<Value>(&line) {
                // Full payloads are already durable in the store; index them here by seq.
                debug_log(
                    "tui_event",
                    json!({"seq":event["seq"],"kind":event["kind"],"error":event["data"]["error"],"tool_error":event["data"]["output"]["result"]["error"]}),
                );
                cells.extend(self.view.event(&event));
            }
        }
        if n == 0 {
            let mut turn = self.turn.take().expect("turn is active");
            let mut stderr = String::new();
            if let Some(mut err) = turn.child.stderr.take() {
                let _ = err.read_to_string(&mut stderr);
            }
            let status = turn.child.wait()?;
            debug_log(
                "tui_turn_end",
                json!({"code":status.code(),"seconds":turn.began.elapsed().as_secs(),"stderr":stderr,"stop_event":self.view.stopped}),
            );
            if !status.success() && !self.view.stopped {
                let last = stderr.lines().last().unwrap_or("runtime exited");
                let message = serde_json::from_str::<Value>(last)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| last.to_owned());
                cells.push(Cell::new(Kind::Error, format!("{message} — check endpoint, model and the key environment variable.")));
            }
        }
        for cell in cells {
            self.push(cell);
        }
        if self.turn.is_none() && self.autotrim && !self.view.failed {
            match self.trim("1") {
                Ok(cell) if cell.kind == Kind::Tool => self.push(cell),
                Ok(_) => {}
                Err(error) => self.push(Cell::new(Kind::Error, format!("Autotrim skipped: {error:#}"))),
            }
        }
        if self.turn.is_none()
            && let Some(next) = self.queue.pop_front()
        {
            self.submit(next)?;
        }
        Ok(())
    }
}

pub fn run(words: Vec<String>) -> Result<()> {
    if words.iter().any(|w| w == "--help") {
        print!("{HELP}");
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "chat requires a terminal; use run/resume for JSONL automation"
    );
    let mut options = BTreeMap::new();
    let mut shell = false;
    let mut iter = words.into_iter();
    while let Some(key) = iter.next() {
        if key == "--enable-shell" {
            ensure!(!shell, "duplicate --enable-shell");
            shell = true;
            continue;
        }
        ensure!(
            [
                "--workspace", "--task", "--session", "--endpoint", "--model", "--key-env",
                "--turns", "--tools", "--tokens", "--seconds", "--policy", "--context-bytes",
                "--lean-bin"
            ]
            .contains(&key.as_str()),
            "unknown chat option {key}; use chat --help"
        );
        let value = iter.next().context("option requires a value; use chat --help")?;
        ensure!(!value.starts_with("--"), "option requires a value");
        ensure!(options.insert(key, value).is_none(), "duplicate option");
    }
    let workspace = options.remove("--workspace").context("required --workspace DIR")?;
    let session = options.remove("--session");
    let initial = options.remove("--task");
    ensure!(
        session.is_none() || options.keys().all(|k| k == "--lean-bin"),
        "resumed chat preserves provider and budgets; use resume to explicitly change total ceilings"
    );
    // Local debug collection for this UI and every runtime child it starts.
    // Headroom so reasoning plus a full file fits in one response; not left to shell aliases.
    if std::env::var_os("SETUN_OUTPUT_TOKENS").is_none() {
        unsafe { std::env::set_var("SETUN_OUTPUT_TOKENS", "32768") };
    }
    if std::env::var_os("SETUN_DEBUG_LOG").is_none() {
        // Outside the workspace: invisible to file tools and not part of the managed
        // store, so whole-store wipe validation and erasure semantics are unaffected.
        let dir = std::path::Path::new(&std::env::var("HOME").unwrap_or_else(|_| ".".into()))
            .join(".setun")
            .join("logs");
        if std::fs::create_dir_all(&dir).is_ok() {
            // Single-threaded here: no other thread reads the environment yet.
            unsafe { std::env::set_var("SETUN_DEBUG_LOG", dir.join("debug.jsonl")) };
        }
    }
    debug_log(
        "tui_start",
        json!({"version":env!("CARGO_PKG_VERSION"),"workspace":workspace,"session":session,"options":options,"shell":shell,"size":size()}),
    );
    let token_limit = options.get("--tokens").and_then(|t| t.parse().ok()).unwrap_or(100_000);
    let mut app = App {
        workspace,
        shell,
        view: View { session, ..View::default() },
        turn: None,
        out: vec![],
        buf: vec![],
        cur: 0,
        sel: 0,
        past: vec![],
        past_at: 0,
        queue: VecDeque::new(),
        up: 0,
        tick: 0,
        armed: false,
        autotrim: false,
        token_limit,
        options,
    };
    // Session header.
    let dir = std::fs::canonicalize(&app.workspace)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| app.workspace.clone());
    let dir = match std::env::var("HOME") {
        Ok(home) if dir.starts_with(&home) => format!("~{}", &dir[home.len()..]),
        _ => dir,
    };
    let mut model = app.options.get("--model").cloned().unwrap_or_else(|| "gpt-4.1-mini".into());
    let mut policy = app.options.get("--policy").cloned().unwrap_or_else(|| "recoverable-frames".into());
    if app.view.session.is_some() {
        let state = app.inspect().context("cannot inspect session; check workspace and session ID")?;
        model = state["config"]["model"].as_str().unwrap_or("?").into();
        policy = state["config"]["policy"].as_str().unwrap_or("?").replace('_', "-");
    }
    let rows = [
        format!(">_ Setun (v{})", env!("CARGO_PKG_VERSION")),
        String::new(),
        format!("model:     {}", safe_text(&model)),
        format!("directory: {}", safe_text(&dir)),
        format!("harness:   {policy} + WASM scratch"),
    ];
    let inner = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0).min(app.width() - 4);
    app.out.push(format!("\x1b[2m╭{}╮\x1b[0m", "─".repeat(inner + 2)));
    for row in rows {
        let text: String = row.chars().take(inner).collect();
        app.out.push(format!("\x1b[2m│\x1b[0m {text:<inner$} \x1b[2m│\x1b[0m"));
    }
    app.out.push(format!("\x1b[2m╰{}╯\x1b[0m", "─".repeat(inner + 2)));
    if shell {
        app.push(Cell::new(Kind::Error, "Shell enabled — UNSANDBOXED host filesystem and network access."));
    }
    if let Some(id) = app.view.session.clone() {
        app.push(Cell::new(Kind::Info, format!("Resumed session `{id}`. Send a message or /resume.")));
    } else {
        app.push(Cell::new(Kind::Info, "Describe a task to start, or type **/** for commands: /status, /frames, /wasm."));
    }

    let raw = Raw::enter()?;
    if let Some(task) = initial {
        app.submit(task)?;
    }
    let (mut pending, mut paste) = (vec![], None);
    let mut last_size = size();
    let mut dirty = true;
    loop {
        if dirty || size() != last_size {
            last_size = size();
            app.draw()?;
        }
        dirty = false;
        let child = app.turn.as_ref().map(|t| t.out.as_raw_fd());
        // select() rather than poll(): macOS poll does not support every tty device.
        let ready = unsafe {
            let mut set: libc::fd_set = std::mem::zeroed();
            libc::FD_SET(0, &mut set);
            if let Some(fd) = child {
                libc::FD_SET(fd, &mut set);
            }
            let mut wait = libc::timeval {
                tv_sec: 0,
                tv_usec: if child.is_some() { 100_000 } else { 400_000 },
            };
            let n = libc::select(child.unwrap_or(0) + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut wait);
            (n > 0 && libc::FD_ISSET(0, &set), n > 0 && child.is_some_and(|fd| libc::FD_ISSET(fd, &set)))
        };
        if app.turn.is_some() {
            app.tick += 1;
            dirty = true;
        }
        if ready.1 {
            app.feed()?;
            dirty = true;
        }
        if ready.0 {
            let mut bytes = [0u8; 4096];
            let n = unsafe { libc::read(0, bytes.as_mut_ptr().cast(), bytes.len()) };
            if n <= 0 {
                break;
            }
            pending.extend_from_slice(&bytes[..n as usize]);
            let mut quit = false;
            for key in parse(&mut pending, &mut paste) {
                quit |= app.key(key)?;
            }
            if quit {
                break;
            }
            dirty = true;
        }
    }
    // Leave the session durable: stop any active turn at its cancellation boundary.
    if let Some(mut turn) = app.turn.take() {
        unsafe {
            libc::kill(turn.child.id() as i32, libc::SIGINT);
        }
        let _ = turn.child.wait();
    }
    if app.up > 0 {
        print!("\x1b[{}A", app.up);
    }
    print!("\r\x1b[J");
    drop(raw);
    if let Some(id) = &app.view.session {
        println!("\nTo continue this session, run \x1b[36msetun chat --workspace {} --session {id}\x1b[0m", app.workspace);
    }
    println!("Goodbye.");
    Ok(())
}
