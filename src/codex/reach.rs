//! How far a tool call's input travels.
//!
//! The answer decides whether a protected value may be filled into the call.
//! Nothing is executed here: a command line is read as text. A program is
//! taken to keep its input on this computer only when it is on a short list
//! of plain file and text utilities; every other case is reported as
//! unsettled, with the reason.
use serde_json::Value;

/// The furthest place a call's input can end up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// No further than this computer.
    Home,
    /// One named host.
    Host(String),
    /// A place other people read: a repository remote, a package index.
    Outlet(String),
    /// Could not be worked out; the text says why.
    Unsettled(String),
}

/// What kind of program a command starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Quiet,
    Shell,
    Fetch,
    Dial,
    Login,
    Git,
    Hub,
    Registry,
    Walk,
    Stranger,
}

fn role_of(program: &str) -> Role {
    match program {
        "bash" | "sh" | "zsh" | "dash" => Role::Shell,
        "curl" | "wget" | "xh" | "http" | "https" => Role::Fetch,
        "telnet" | "ftp" | "nc" | "netcat" | "ncat" => Role::Dial,
        "ssh" | "scp" | "rsync" | "sftp" => Role::Login,
        "git" => Role::Git,
        "gh" => Role::Hub,
        "cargo" | "npm" | "yarn" | "pnpm" | "gem" | "twine" | "poetry" => Role::Registry,
        "find" => Role::Walk,
        "ls" | "cat" | "head" | "tail" | "wc" | "nl" | "cut" | "tr" | "sort" | "uniq" | "grep" | "rg" | "sed" | "jq"
        | "diff" | "stat" | "date" | "pwd" | "cd" | "echo" | "printf" | "test" | "[" | "true" | "false" | "sleep"
        | "mkdir" | "touch" | "cp" | "mv" | "rm" | "chmod" | "tee" | "basename" | "dirname" | "export" | "set"
        | "unset" | "base64" | "xxd" | "od" | "hexdump" | "md5" | "md5sum" | "shasum" | "sha256sum" => Role::Quiet,
        _ => Role::Stranger,
    }
}

/// The program name without its directory.
pub fn leaf(word: &str) -> &str {
    match word.rfind('/') {
        Some(slash) => &word[slash + 1..],
        None => word,
    }
}

/// The program starts a shell that may run a script.
pub fn runs_script(program: &str) -> bool {
    role_of(program) == Role::Shell
}

/// The program downloads from a URL.
pub fn fetches(program: &str) -> bool {
    role_of(program) == Role::Fetch
}

impl Reach {
    pub fn is_home(&self) -> bool {
        matches!(self, Reach::Home)
    }

    /// A short description for a finding.
    pub fn say(&self) -> String {
        match self {
            Reach::Home => "this machine".to_string(),
            Reach::Host(name) => format!("network: {name}"),
            Reach::Outlet(place) => format!("publish: {place}"),
            Reach::Unsettled(why) => format!("unknown: {why}"),
        }
    }

    fn unsettled(why: impl Into<String>) -> Reach {
        Reach::Unsettled(why.into())
    }

    /// The reach of two commands run together.
    fn with(self, other: Reach) -> Reach {
        match (self, other) {
            (Reach::Home, far) | (far, Reach::Home) => far,
            (a, b) if a == b => a,
            (Reach::Unsettled(why), _) | (_, Reach::Unsettled(why)) => Reach::Unsettled(why),
            _ => Reach::unsettled("several destinations"),
        }
    }

    /// The reach of one tool call, given the tool's name and its arguments.
    pub fn of_tool(tool: &str, input: &Value) -> Reach {
        match tool {
            "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "Glob" | "Grep" | "LS" | "apply_patch"
            | "update_plan" | "view_image" => return Reach::Home,
            "WebSearch" | "web_search" => return Reach::Host("search engine".to_string()),
            "WebFetch" | "web_fetch" => {
                return match input["url"].as_str().and_then(host_in) {
                    Some(host) => Reach::Host(host),
                    None => Reach::unsettled("fetch without a host"),
                };
            }
            _ => {}
        }
        if let Some(own) = tool.strip_prefix("mcp__") {
            return if own.starts_with("setun__") { Reach::Home } else { Reach::Host(format!("mcp:{own}")) };
        }
        let line = &input["command"];
        if let Some(text) = line.as_str().or_else(|| input["cmd"].as_str()) {
            return Reach::of_line(text);
        }
        match line.as_array() {
            Some(argv) => {
                let words: Vec<String> = argv.iter().filter_map(Value::as_str).map(String::from).collect();
                one_command(&words, 0)
            }
            None => Reach::unsettled(format!("tool {tool} is not known to stay on this machine")),
        }
    }

    /// The reach of a shell command line.
    pub fn of_line(text: &str) -> Reach {
        nested_line(text, 0)
    }
}

fn nested_line(text: &str, depth: usize) -> Reach {
    // A shell can open a socket through a file name.
    if ["/dev/tcp/", "/dev/udp/"].iter().any(|device| text.contains(device)) {
        return Reach::Host("shell socket".to_string());
    }
    match lex(text) {
        Some(commands) => commands.iter().fold(Reach::Home, |so_far, words| so_far.with(one_command(words, depth))),
        None => match sender_in(text) {
            Some(program) => Reach::unsettled(format!("unparsed command mentions {program}")),
            None => Reach::unsettled("command could not be parsed"),
        },
    }
}

fn is_assignment(word: &str) -> bool {
    match word.find('=') {
        Some(0) | None => false,
        Some(equals) => word[..equals].bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric()),
    }
}

/// Drop what stands in front of the real program: `NAME=value` settings and
/// launchers such as `env`, `timeout 5` or `sudo`. The flag reports whether
/// one of the launchers raises privileges.
pub fn peel(mut words: &[String]) -> (&[String], bool) {
    let mut raised = false;
    while let Some(first) = words.first() {
        if is_assignment(first) {
            words = &words[1..];
            continue;
        }
        match leaf(first) {
            "sudo" | "doas" => raised = true,
            "env" | "command" | "time" | "timeout" | "nice" | "nohup" | "stdbuf" | "xargs" => {}
            _ => break,
        }
        words = &words[1..];
        // The launcher's own switches, and a number such as a time limit.
        while words.first().is_some_and(|word| word.starts_with('-') || word.parse::<f64>().is_ok()) {
            words = &words[1..];
        }
    }
    (words, raised)
}

fn one_command(words: &[String], depth: usize) -> Reach {
    let (words, _) = peel(words);
    let Some((first, args)) = words.split_first() else {
        return Reach::Home;
    };
    let program = leaf(first);
    let bare = || args.iter().filter(|arg| !arg.starts_with('-'));
    let stranger = || Reach::unsettled(format!("{program} is not known to stay on this machine"));
    match role_of(program) {
        // A path such as `./bin/cat` may be any program at all.
        Role::Quiet if first == program => Reach::Home,
        Role::Quiet | Role::Stranger => stranger(),
        Role::Shell => {
            let flag = args.iter().position(|arg| arg.starts_with('-') && arg.contains('c'));
            match flag.and_then(|at| args.get(at + 1)) {
                Some(script) if depth < 3 => nested_line(script, depth + 1),
                _ => Reach::unsettled(format!("{program} runs a script that was not resolved")),
            }
        }
        Role::Fetch => {
            let mut hosts = args.iter().filter_map(|arg| host_in(arg));
            match (hosts.next(), hosts.next()) {
                (Some(only), None) => Reach::Host(only),
                (None, _) => Reach::unsettled(format!("{program} without a resolved host")),
                _ => Reach::unsettled("several destinations"),
            }
        }
        Role::Dial => match bare().next() {
            Some(host) => Reach::Host(host.clone()),
            None => Reach::unsettled(format!("{program} without a host")),
        },
        Role::Login => {
            // `user@host:path`, `host:path`, or for ssh simply the first word.
            let host = bare().find(|arg| program == "ssh" || arg.contains(['@', ':'])).map(|arg| {
                let machine = arg.split(':').next().unwrap_or_default();
                machine.rsplit('@').next().unwrap_or_default().to_string()
            });
            match host {
                Some(host) if !host.is_empty() => Reach::Host(host),
                _ => Reach::unsettled(format!("{program} without a resolved host")),
            }
        }
        Role::Git => git_reach(args),
        Role::Hub => {
            let named = args.iter().position(|arg| arg == "--repo" || arg == "-R").and_then(|at| args.get(at + 1));
            match named {
                Some(repo) => Reach::Outlet(format!("gh:{repo}")),
                None => Reach::unsettled("gh on the current repository"),
            }
        }
        Role::Registry if args.iter().any(|arg| arg == "publish" || arg == "upload") => Reach::Outlet(program.to_string()),
        Role::Registry => stranger(),
        Role::Walk => {
            if args.iter().any(|arg| ["-exec", "-execdir", "-ok", "-okdir"].contains(&arg.as_str())) {
                Reach::unsettled("find runs another program")
            } else {
                Reach::Home
            }
        }
    }
}

fn git_reach(args: &[String]) -> Reach {
    let verb = args.iter().find(|arg| !arg.starts_with('-')).map_or("", String::as_str);
    match verb {
        "push" | "pull" | "fetch" | "clone" | "ls-remote" | "remote" | "submodule" => {
            match args.iter().find(|arg| arg.contains("://") || arg.contains('@')) {
                Some(address) => Reach::Outlet(host_in(address).unwrap_or_else(|| address.clone())),
                None => Reach::unsettled(format!("git {verb} to a remote alias")),
            }
        }
        "add" | "commit" | "status" | "diff" | "log" | "show" | "blame" | "branch" | "checkout" | "switch" | "restore"
        | "reset" | "stash" | "merge" | "rebase" | "cherry-pick" | "tag" | "init" | "config" | "mv" | "rm"
        | "ls-files" | "rev-parse" => Reach::Home,
        // `git grep -O` hands the matches to another program.
        "grep" if !args.iter().any(|arg| arg == "-O" || arg.starts_with("--open-files-in-pager")) => Reach::Home,
        _ => Reach::unsettled(format!("git {verb}")),
    }
}

/// The first word of `text` that names a program or action which sends data
/// away, whatever quoting or wrapping surrounds it.
pub fn sender_in(text: &str) -> Option<&str> {
    let is_word = |c: char| c == '-' || c == '_' || c.is_ascii_alphanumeric();
    text.split(|c| !is_word(c)).find(|word| {
        matches!(role_of(word), Role::Fetch | Role::Dial | Role::Login | Role::Hub) || *word == "publish" || *word == "upload"
    })
}

/// The machine a URL points at, lower-cased, without login, port or brackets.
pub fn host_in(text: &str) -> Option<String> {
    let begin = text.find("://")? + 3;
    let length = text[begin..].find(['/', '?', '#']).unwrap_or(text.len() - begin);
    let mut machine = &text[begin..begin + length];
    if let Some(at) = machine.rfind('@') {
        machine = &machine[at + 1..];
    }
    let name = match machine.strip_prefix('[') {
        Some(bracketed) => &bracketed[..bracketed.find(']')?],
        None => &machine[..machine.find(':').unwrap_or(machine.len())],
    };
    if name.is_empty() { None } else { Some(name.to_lowercase()) }
}

/// Reads a command line into commands and their words.
struct Lexer {
    input: Vec<char>,
    at: usize,
    done: Vec<Vec<String>>,
    words: Vec<String>,
    word: Option<String>,
}

impl Lexer {
    fn ahead(&self) -> Option<char> {
        self.input.get(self.at).copied()
    }

    fn next_char(&mut self) -> Option<char> {
        let c = self.ahead()?;
        self.at += 1;
        Some(c)
    }

    fn grow(&mut self) -> &mut String {
        self.word.get_or_insert_with(String::new)
    }

    fn close_word(&mut self) {
        self.words.extend(self.word.take());
    }

    fn close_command(&mut self) {
        self.close_word();
        if !self.words.is_empty() {
            self.done.push(std::mem::take(&mut self.words));
        }
    }

    /// Text up to the closing quote. Inside double quotes a backslash keeps
    /// the next character, and a substitution cannot be read.
    fn quoted(&mut self, quote: char) -> Option<()> {
        self.grow();
        loop {
            let c = self.next_char()?;
            if c == quote {
                return Some(());
            }
            let kept = match c {
                '\\' if quote == '"' => self.next_char()?,
                '`' if quote == '"' => return None,
                '$' if quote == '"' && self.ahead() == Some('(') => return None,
                plain => plain,
            };
            self.grow().push(kept);
        }
    }

    /// Skip a redirection and the file it names.
    fn redirect(&mut self) {
        self.close_word();
        while self.ahead().is_some_and(|c| matches!(c, '>' | '&' | ' ')) {
            self.at += 1;
        }
        while self.ahead().is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&')) {
            self.at += 1;
        }
    }

    fn read(mut self) -> Option<Vec<Vec<String>>> {
        while let Some(c) = self.next_char() {
            match c {
                '\'' | '"' => self.quoted(c)?,
                '\\' => {
                    let kept = self.next_char()?;
                    self.grow().push(kept);
                }
                // Substitutions and here-documents hold text this reader cannot see.
                '`' => return None,
                '$' if self.ahead() == Some('(') => return None,
                '<' if self.ahead() == Some('<') => return None,
                '<' | '>' => self.redirect(),
                ';' | '|' | '&' | '\n' => self.close_command(),
                '(' | ')' | '{' | '}' if self.word.is_none() => {}
                blank if blank.is_whitespace() => self.close_word(),
                plain => self.grow().push(plain),
            }
        }
        self.close_command();
        Some(self.done)
    }
}

/// The commands of a command line, each as its list of words. `None` when the
/// line uses something that cannot be read as plain text: a substitution, a
/// here-document, a quote that never closes.
pub fn lex(text: &str) -> Option<Vec<Vec<String>>> {
    Lexer { input: text.chars().collect(), at: 0, done: Vec::new(), words: Vec::new(), word: None }.read()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(text: &str) -> Reach {
        Reach::of_tool("Bash", &json!({ "command": text }))
    }

    fn unsettled(text: &str) -> bool {
        matches!(line(text), Reach::Unsettled(_))
    }

    #[test]
    fn plain_file_work_stays_home() {
        for text in ["cat .env | grep KEY > out.txt; ls -la", "git status && git diff", "FOO=1 env sort names.txt", "find . -name '*.rs'"] {
            assert_eq!(line(text), Reach::Home, "{text}");
        }
        assert_eq!(Reach::of_tool("apply_patch", &json!({"input":"--- a\n+++ b"})), Reach::Home);
        assert_eq!(Reach::of_tool("mcp__setun__push_frame", &json!({})), Reach::Home);
    }

    #[test]
    fn a_single_host_is_named() {
        assert_eq!(line("curl -s https://Me@Shop.Test:8443/x?k=1"), Reach::Host("shop.test".into()));
        assert_eq!(line("cat a | curl -d @- http://[::1]:9/x"), Reach::Host("::1".into()));
        assert_eq!(line("timeout 5 bash -lc 'wget https://a.test/f'"), Reach::Host("a.test".into()));
        assert_eq!(line("ssh deploy@box.test uptime"), Reach::Host("box.test".into()));
        assert_eq!(line("exec 3<>/dev/tcp/a.test/80"), Reach::Host("shell socket".into()));
        assert_eq!(Reach::of_tool("mcp__tracker__comment", &json!({})), Reach::Host("mcp:tracker__comment".into()));
        assert_eq!(Reach::of_tool("web_fetch", &json!({"url":"https://Docs.Test/page"})), Reach::Host("docs.test".into()));
    }

    #[test]
    fn shared_places_are_outlets() {
        assert_eq!(line("git push https://forge.test/team/app trunk"), Reach::Outlet("forge.test".into()));
        assert_eq!(line("npm publish"), Reach::Outlet("npm".into()));
        assert_eq!(line("gh issue create -R a/b"), Reach::Outlet("gh:a/b".into()));
    }

    #[test]
    fn anything_else_is_unsettled() {
        for text in [
            "git push upstream trunk",
            "curl https://a.test/x https://b.test/y",
            "curl https://a.test/x; wget https://b.test/y",
            "python3 run.py",
            "./bin/cat file",
            "cargo build",
            "find . -name x -exec rm {} ;",
            "echo $(curl https://a.test)",
            "echo 'never closed",
        ] {
            assert!(unsettled(text), "{text}");
        }
        assert!(matches!(Reach::of_tool("mystery", &json!({})), Reach::Unsettled(_)));
        assert_eq!(sender_in("sh -c \"$(printf cu)rl\"; scp a b:"), Some("scp"));
        assert_eq!(sender_in("sort names.txt"), None);
    }

    #[test]
    fn launchers_are_peeled_and_lines_are_lexed() {
        let words: Vec<String> = ["A=1", "sudo", "-n", "timeout", "9", "make", "all"].iter().map(|w| w.to_string()).collect();
        let (rest, raised) = peel(&words);
        assert_eq!(rest, ["make", "all"]);
        assert!(raised);
        assert_eq!(lex("a 'b c' \"d\\\"e\" > f; g|h").unwrap(), [vec!["a", "b c", "d\"e"], vec!["g"], vec!["h"]]);
        assert_eq!(lex("cat <<EOF"), None);
        assert_eq!(leaf("/usr/bin/env"), "env");
    }
}
