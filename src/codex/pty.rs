//! Runs the Codex TUI behind a pseudo-terminal so that Setun's own slash
//! commands work. Codex rejects slash commands it does not know, so `/tree` and
//! `/trim ...` are rewritten at Enter into `:tree` / `:trim ...`, which the
//! `UserPromptSubmit` hook answers without a model call. Everything else passes
//! through byte for byte.

use anyhow::{Result, bail};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static RESIZED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);

extern "C" fn on_resize(_: libc::c_int) {
    RESIZED.store(true, Ordering::Relaxed);
}
extern "C" fn on_stop(_: libc::c_int) {
    STOPPING.store(true, Ordering::Relaxed);
}

pub fn interactive() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::isatty(1) == 1 }
}

/// What the user has typed since the last Enter, as far as it can be known.
#[derive(Default)]
pub struct Line {
    text: Vec<u8>,
    unknown: bool,
    escape: Escape,
}

/// Position inside a terminal escape sequence. Terminal replies, focus changes
/// and mouse reports arrive on the same stream as keys and do not edit the line.
#[derive(Default)]
enum Escape {
    #[default]
    None,
    Start,
    Csi(Vec<u8>),
    Ss3,
    String(bool),
}

pub enum Step {
    Pass,
    /// Erase `erase` characters, then type `text` and submit.
    Rewrite { erase: usize, text: String },
}

impl Line {
    pub fn feed(&mut self, byte: u8) -> Step {
        match std::mem::take(&mut self.escape) {
            Escape::None => {}
            Escape::Start => {
                match byte {
                    b'[' => self.escape = Escape::Csi(Vec::new()),
                    b'O' => self.escape = Escape::Ss3,
                    b']' | b'P' | b'_' => self.escape = Escape::String(false),
                    _ => self.unknown = true,
                }
                return Step::Pass;
            }
            Escape::Csi(mut params) => {
                if (0x40..=0x7e).contains(&byte) {
                    let report = matches!(byte, b'R' | b'c' | b'I' | b'O' | b'y' | b't' | b'n')
                        || (matches!(byte, b'M' | b'm') && params.first() == Some(&b'<'))
                        || (byte == b'u' && params.first() == Some(&b'?'));
                    self.unknown |= !report;
                } else {
                    params.push(byte);
                    self.escape = Escape::Csi(params);
                }
                return Step::Pass;
            }
            Escape::Ss3 => {
                self.unknown = true;
                return Step::Pass;
            }
            Escape::String(saw_escape) => {
                if byte != 0x07 && !(saw_escape && byte == b'\\') {
                    self.escape = Escape::String(byte == 0x1b);
                }
                return Step::Pass;
            }
        }
        match byte {
            0x1b => self.escape = Escape::Start,
            b'\r' => {
                let typed = std::mem::take(&mut self.text);
                let known = !std::mem::take(&mut self.unknown);
                if let (true, Ok(text)) = (known, std::str::from_utf8(&typed)) {
                    let command = text.trim_end();
                    if matches!(command, "/tree" | "/clean" | "/trim" | "/guard" | "/release") || command.starts_with("/trim ") || command.starts_with("/release ") {
                        return Step::Rewrite { erase: text.chars().count(), text: format!(":{}", &command[1..]) };
                    }
                }
            }
            0x03 | 0x15 => {
                self.text.clear();
                self.unknown = false;
            }
            0x7f | 0x08 => {
                while let Some(last) = self.text.pop() {
                    if last & 0xC0 != 0x80 {
                        break;
                    }
                }
            }
            byte if byte < 0x20 => self.unknown = true,
            byte => self.text.push(byte),
        }
        Step::Pass
    }
}

fn write_all(fd: libc::c_int, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n > 0 {
            bytes = &bytes[n as usize..];
        } else if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    }
}

fn copy_size(master: libc::c_int) {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    unsafe {
        if libc::ioctl(0, libc::TIOCGWINSZ, &mut size) == 0 {
            libc::ioctl(master, libc::TIOCSWINSZ, &size);
        }
    }
}

/// Runs `command` on a new pseudo-terminal and returns its exit code.
pub fn run(mut command: Command) -> Result<i32> {
    let (mut master, mut slave) = (0, 0);
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) } != 0 {
        bail!("cannot open a pseudo-terminal");
    }
    copy_size(master);
    unsafe {
        command.pre_exec(move || {
            libc::setsid();
            libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
            for fd in 0..3 {
                libc::dup2(slave, fd);
            }
            libc::close(slave);
            libc::close(master);
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let pid = child.id() as libc::pid_t;
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    unsafe {
        libc::close(slave);
        libc::tcgetattr(0, &mut saved);
        let mut raw = saved;
        libc::cfmakeraw(&mut raw);
        libc::tcsetattr(0, libc::TCSANOW, &raw);
        libc::signal(libc::SIGWINCH, on_resize as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_stop as *const () as libc::sighandler_t);
    }
    let mut line = Line::default();
    let mut buffer = [0u8; 16384];
    let mut stdin_open = true;
    loop {
        if RESIZED.swap(false, Ordering::Relaxed) {
            copy_size(master);
        }
        if STOPPING.swap(false, Ordering::Relaxed) {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        let mut fds = [
            libc::pollfd { fd: if stdin_open { 0 } else { -1 }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: master, events: libc::POLLIN, revents: 0 },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, 500) } < 0 {
            continue;
        }
        if fds[1].revents != 0 {
            let n = unsafe { libc::read(master, buffer.as_mut_ptr().cast(), buffer.len()) };
            if n <= 0 {
                break;
            }
            write_all(1, &buffer[..n as usize]);
        }
        if fds[0].revents & libc::POLLIN != 0 {
            let n = unsafe { libc::read(0, buffer.as_mut_ptr().cast(), buffer.len()) };
            if n <= 0 {
                stdin_open = false;
                unsafe { libc::kill(pid, libc::SIGHUP) };
                continue;
            }
            let mut start = 0;
            for index in 0..n as usize {
                if let Step::Rewrite { erase, text } = line.feed(buffer[index]) {
                    write_all(master, &buffer[start..index]);
                    start = index + 1;
                    // Paced like typing: Codex treats a burst ending in Enter as a paste.
                    write_all(master, &vec![0x7f; erase]);
                    std::thread::sleep(Duration::from_millis(60));
                    for byte in text.bytes() {
                        write_all(master, &[byte]);
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    std::thread::sleep(Duration::from_millis(150));
                    write_all(master, b"\r");
                }
            }
            write_all(master, &buffer[start..n as usize]);
        }
    }
    let status = child.wait();
    unsafe { libc::tcsetattr(0, libc::TCSANOW, &saved) };
    Ok(status.ok().and_then(|s| s.code()).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(input: &str) -> Option<(usize, String)> {
        let mut line = Line::default();
        let mut out = None;
        for byte in input.bytes() {
            if let Step::Rewrite { erase, text } = line.feed(byte) {
                out = Some((erase, text));
            }
        }
        out
    }

    #[test]
    fn rewrites_only_plainly_typed_setun_commands() {
        assert_eq!(typed("/tree\r"), Some((5, ":tree".into())));
        assert_eq!(typed("/trim empty\r"), Some((11, ":trim empty".into())));
        assert_eq!(typed("/trex\r"), None);
        assert_eq!(typed("/tred\x7fe\r"), Some((5, ":tree".into())));
        assert_eq!(typed("hello\r/tree\r"), Some((5, ":tree".into())));
        assert_eq!(typed("/status\r"), None);
        assert_eq!(typed("say /tree\r"), None);
        assert_eq!(typed("\x1b[200~/tree\x1b[201~\r"), None);
        assert_eq!(typed("\x1b[?0u\x1b[?62;c\x1b[1;1R\x1b]11;rgb:0/0/0\x1b\\\x1b[I/tr\x1b[<35;10;5Mee\r"), Some((5, ":tree".into())));
        assert_eq!(typed("/tre\x1b[De\r"), None);
        assert_eq!(typed("junk\x03/tree\r"), Some((5, ":tree".into())));
    }
}
