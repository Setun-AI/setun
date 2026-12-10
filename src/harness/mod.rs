//! Setun for harnesses other than Codex. Each runs unmodified, pointed at a
//! loopback daemon that serves it a model endpoint with Setun's projection,
//! masking and guard. The Codex integration (`setun codex`) is separate and
//! is not changed by anything here; this module only calls its public core.
pub mod adapters;
pub mod anthropic;
pub mod chat;
pub mod gemini;
pub mod server;

use crate::codex::Options;
use crate::codex::gateway::http;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DAEMON_FILE: &str = "harnessd.json";
pub const DEFAULT_UPSTREAM: &str = "https://openrouter.ai/api/v1/chat/completions";
pub const DEFAULT_KEY_ENV: &str = "OPENROUTER_API_KEY";

const HELP: &str = "Setun for coding harnesses other than Codex\n\n  setun harness list\n      The supported harnesses and how each is connected.\n  setun harness <name> [options] [-- harness arguments...]\n      Start the Setun daemon for this workspace and run the harness against it.\n      The harness's own configuration is not modified: Setun writes a private\n      configuration under <workspace>/.setun/harness/<name>/.\n  setun harness <name> --print [options]\n      Show the command, environment and files, without running anything.\n  setun harness status | stop [--workspace DIR]\n\nOptions:\n  --workspace DIR        default: the current directory\n  --upstream URL         chat-completions URL (default: OpenRouter), or `anthropic`\n                         for Anthropic's Messages API (the default for `claude`)\n  --model NAME           model sent upstream (required, except for `claude` with\n                         its own login, where each request keeps its model)\n  --key-env NAME         provider key variable (default OPENROUTER_API_KEY; with\n                         `--upstream anthropic` an Anthropic API key, and without\n                         it `claude` uses its own login)\n  --key-file PATH        file with `NAME=value` or `export NAME=value`\n  --bin PATH             the harness executable, if not on PATH\n  --context-bytes N      admission limit for one upstream request\n  --output-tokens N\n  --no-frames  --no-projection  --no-auto-trim  --no-mask\n  --no-auto-frames       let the model decide when to open a frame (default: the daemon\n                         opens a frame for every turn itself)\n  --frame-bytes N        size of a daemon-opened frame above which the model is asked to\n                         hand over to a fresh frame (default: half of --context-bytes)\n  --guard off|warn|enforce|strict   (default enforce)\n  --secret-env NAME      protect this variable's value (repeatable)\n\nThe guard checks each tool call in the model's answer before the harness sees\nit. Codex mode is separate: see `setun codex --help`.\n";

pub struct Parsed {
    pub workspace: PathBuf,
    pub options: Options,
    pub port: u16,
    pub key_file: Option<PathBuf>,
    pub bin: Option<String>,
    pub print: bool,
    pub rest: Vec<String>,
    upstream_set: bool,
    key_env_set: bool,
}

fn parse(args: &[String]) -> Result<Parsed> {
    let mut parsed = Parsed {
        workspace: std::env::current_dir()?,
        options: Options { upstream: DEFAULT_UPSTREAM.into(), key_env: DEFAULT_KEY_ENV.into(), ..Options::default() },
        port: 0,
        key_file: None,
        bin: None,
        print: false,
        rest: vec![],
        upstream_set: false,
        key_env_set: false,
    };
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut value = || -> Result<String> {
            i += 1;
            args.get(i).cloned().with_context(|| format!("{flag} requires a value"))
        };
        match flag {
            "--workspace" => parsed.workspace = PathBuf::from(value()?),
            "--upstream" => {
                parsed.options.upstream = value()?;
                parsed.upstream_set = true;
            }
            "--model" => parsed.options.model = Some(value()?),
            "--key-env" => {
                parsed.options.key_env = value()?;
                parsed.key_env_set = true;
            }
            "--key-file" => parsed.key_file = Some(PathBuf::from(value()?)),
            "--context-bytes" => parsed.options.context_bytes = value()?.parse().context("context-bytes must be an integer")?,
            "--output-tokens" => parsed.options.output_tokens = value()?.parse().context("output-tokens must be an integer")?,
            "--port" => parsed.port = value()?.parse().context("port must be 0..65535")?,
            "--bin" => parsed.bin = Some(value()?),
            "--no-frames" => parsed.options.frames = false,
            "--no-auto-frames" => parsed.options.auto_frames = false,
            "--frame-bytes" => parsed.options.frame_bytes = value()?.parse().context("frame-bytes must be an integer")?,
            "--no-auto-trim" => parsed.options.auto_trim = false,
            "--no-projection" => parsed.options.projection = false,
            "--no-mask" => parsed.options.mask = false,
            "--guard" => parsed.options.guard = value()?,
            "--secret-env" => parsed.options.secret_env.push(value()?),
            "--print" => parsed.print = true,
            "--" => {
                parsed.rest = args[i + 1..].to_vec();
                break;
            }
            _ => {
                parsed.rest = args[i..].to_vec();
                break;
            }
        }
        i += 1;
    }
    ensure!(
        ["off", "warn", "enforce", "strict"].contains(&parsed.options.guard.as_str()),
        "--guard must be off, warn, enforce or strict"
    );
    ensure!(
        !parsed.options.native(),
        "--upstream must be a chat-completions URL or `anthropic`"
    );
    Ok(parsed)
}

fn to_args(options: &Options) -> Vec<String> {
    let mut args = vec![
        "--upstream".to_string(),
        options.upstream.clone(),
        "--key-env".into(),
        options.key_env.clone(),
        "--context-bytes".into(),
        options.context_bytes.to_string(),
        "--output-tokens".into(),
        options.output_tokens.to_string(),
        "--guard".into(),
        options.guard.clone(),
    ];
    if let Some(model) = &options.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if options.frame_bytes > 0 {
        args.extend(["--frame-bytes".into(), options.frame_bytes.to_string()]);
    }
    for (off, flag) in [(!options.frames, "--no-frames"), (!options.auto_frames, "--no-auto-frames"), (!options.auto_trim, "--no-auto-trim"), (!options.projection, "--no-projection"), (!options.mask, "--no-mask")] {
        if off {
            args.push(flag.into());
        }
    }
    for name in &options.secret_env {
        args.extend(["--secret-env".into(), name.clone()]);
    }
    args
}

/// The provider key: the environment first, then a `NAME=value` file. The
/// value stays in the daemon process and is never logged or persisted.
fn api_key(key_env: &str, key_file: Option<&Path>) -> Option<String> {
    if key_env == anthropic::LOGIN {
        return None;
    }
    if let Ok(key) = std::env::var(key_env)
        && !key.is_empty()
    {
        return Some(key);
    }
    let text = std::fs::read_to_string(key_file?).ok()?;
    text.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let value = line.strip_prefix(key_env)?.trim_start().strip_prefix('=')?.trim().trim_matches(['"', '\'']);
        (!value.is_empty()).then(|| value.to_string())
    })
}

fn daemon_file(workspace: &Path) -> PathBuf {
    workspace.join(".setun").join(DAEMON_FILE)
}

fn running(workspace: &Path) -> Option<Value> {
    let record: Value = serde_json::from_str(&std::fs::read_to_string(daemon_file(workspace)).ok()?).ok()?;
    let url = record["url"].as_str()?;
    let health = http("GET", &format!("{url}/health"), None, Duration::from_secs(2)).ok()?;
    let health: Value = serde_json::from_slice(&health).ok()?;
    (health["ok"] == true && health["pid"] == record["pid"]).then_some(record)
}

fn run_daemon(args: &[String]) -> Result<()> {
    let parsed = parse(args)?;
    ensure!(parsed.rest.is_empty(), "unknown harnessd option {}", parsed.rest[0]);
    let key = api_key(&parsed.options.key_env, parsed.key_file.as_deref());
    if key.is_none() && anthropic::native(&parsed.options.upstream).is_some() {
        eprintln!("harnessd: no provider key; the client's own Anthropic credentials are forwarded upstream");
    } else if key.is_none() {
        eprintln!("harnessd: no provider key in ${} or the key file; upstream requests are sent without Authorization", parsed.options.key_env);
    }
    let server = server::Server::bind(&parsed.workspace, parsed.options.clone(), parsed.port, key)?;
    let record = json!({"pid":std::process::id(),"port":server.port,"url":server.url(),"workspace":server.workspace,"options":parsed.options.public(),"started_ms":crate::control::unix_ms()});
    let file = daemon_file(&server.workspace);
    crate::store::write_state_file(&file, record.to_string().as_bytes())?;
    println!("{record}");
    crate::control::install_signals();
    {
        let shutdown = server.shutdown.clone();
        std::thread::spawn(move || {
            let control = crate::control::Control::new(u64::MAX);
            loop {
                if control.reason() == Some("cancelled") {
                    shutdown.store(true, std::sync::atomic::Ordering::Relaxed);
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
    let result = server.serve();
    let _ = std::fs::remove_file(&file);
    result
}

fn ensure_daemon(parsed: &Parsed) -> Result<Value> {
    let workspace = parsed.workspace.canonicalize().context("workspace must already exist")?;
    if let Some(record) = running(&workspace) {
        let live: Options = serde_json::from_value(record["options"].clone())?;
        ensure!(live == parsed.options, "a Setun harness daemon with different options is already serving this workspace; run `setun harness stop` first");
        return Ok(record);
    }
    ensure!(
        !workspace.join(".setun/codexd.json").exists(),
        "a Setun Codex daemon is serving this workspace; stop it first (`setun codex stop`)"
    );
    let directory = crate::store::state_directory(&workspace)?;
    let _ = std::fs::remove_file(daemon_file(&workspace));
    let log = crate::store::open_state_file(
        &directory.join("harnessd.log"),
        std::fs::OpenOptions::new().create(true).append(true),
    )?;
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.arg("harnessd").arg("--workspace").arg(&workspace).args(to_args(&parsed.options));
    if let Some(file) = &parsed.key_file {
        command.arg("--key-file").arg(file);
    }
    use std::os::unix::process::CommandExt;
    command.stdin(std::process::Stdio::null()).stdout(log.try_clone()?).stderr(log).process_group(0);
    let mut child = command.spawn().context("cannot start setun harnessd")?;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(record) = running(&workspace) {
            return Ok(record);
        }
        if let Some(status) = child.try_wait()? {
            bail!("setun harnessd exited ({status}); see {}", directory.join("harnessd.log").display());
        }
    }
    bail!("setun harnessd did not become ready")
}

fn launch(name: &str, args: &[String]) -> Result<()> {
    let adapter = adapters::find(name).with_context(|| format!("unknown harness {name}; see `setun harness list`"))?;
    let mut parsed = parse(args)?;
    // Claude Code is logged in to Anthropic already: unless told otherwise,
    // that is the upstream, and its own credentials are what is sent there.
    if adapter.name == "claude" && !parsed.upstream_set {
        parsed.options.upstream = "anthropic".into();
    }
    if anthropic::native(&parsed.options.upstream).is_some() && !parsed.key_env_set {
        parsed.options.key_env = anthropic::LOGIN.into();
    }
    let login = anthropic::native(&parsed.options.upstream).is_some() && parsed.options.key_env == anthropic::LOGIN;
    ensure!(!login || adapter.name == "claude", "--upstream anthropic needs --key-env NAME with an Anthropic API key; only Claude Code brings its own login");
    let model = match parsed.options.model.clone() {
        Some(model) => model,
        None if login => String::new(),
        None => bail!("--model NAME is required"),
    };
    let workspace = parsed.workspace.canonicalize().context("workspace must already exist")?;
    let home = workspace.join(".setun").join("harness").join(adapter.name);
    let (url, record) = if parsed.print {
        ("http://127.0.0.1:PORT".to_string(), Value::Null)
    } else {
        let record = ensure_daemon(&parsed)?;
        (record["url"].as_str().context("daemon url missing")?.to_string(), record)
    };
    let plan = (adapter.plan)(&adapters::Context { url: &url, model: &model, home: &home, workspace: &workspace, frames: parsed.options.frames && parsed.options.projection, login })?;
    let program = parsed.bin.clone().unwrap_or_else(|| adapter.program.to_string());
    if parsed.print {
        let files: Vec<Value> = plan.files.iter().map(|(path, text)| json!({"path":path,"content":text})).collect();
        let all: Vec<String> = plan.args.iter().chain(&parsed.rest).cloned().collect();
        println!("{}", serde_json::to_string_pretty(&json!({"program":program,"args":all,"env":plan.env,"files":files,"notes":plan.notes}))?);
        return Ok(());
    }
    for (path, text) in &plan.files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::store::write_state_file(path, text.as_bytes())?;
    }
    for note in &plan.notes {
        eprintln!("setun: {note}");
    }
    let mut command = std::process::Command::new(&program);
    command.args(&plan.args).args(&parsed.rest).current_dir(&workspace).env("SETUN_HARNESSD", &url);
    for (key, value) in &plan.env {
        command.env(key, value);
    }
    // exec keeps this PID, so the daemon can watch it and exit when the harness does.
    let attach = json!({"pid":std::process::id()}).to_string();
    http("POST", &format!("{url}/attach"), Some(attach.as_bytes()), Duration::from_secs(2)).context("cannot attach to the Setun daemon")?;
    let _ = record;
    use std::os::unix::process::CommandExt;
    Err(command.exec()).with_context(|| format!("cannot run {program}"))
}

/// Entry point for `setun harness` and `setun harnessd`.
pub fn cli(command: &str, args: &[String]) -> Result<()> {
    match (command, args.first().map(String::as_str)) {
        ("harnessd", _) => run_daemon(args),
        (_, None | Some("--help" | "help")) => {
            print!("{HELP}");
            Ok(())
        }
        (_, Some("list")) => {
            for adapter in adapters::ALL {
                println!("{:<10} {}", adapter.name, adapter.summary);
            }
            println!("\nNot supported:");
            for (name, why) in adapters::UNSUPPORTED {
                println!("{name:<10} {why}");
            }
            Ok(())
        }
        (_, Some(action @ ("status" | "stop"))) => {
            let parsed = parse(&args[1..])?;
            let workspace = parsed.workspace.canonicalize()?;
            match running(&workspace) {
                Some(record) if action == "stop" => {
                    let url = record["url"].as_str().context("daemon url missing")?;
                    http("POST", &format!("{url}/shutdown"), Some(b"{}"), Duration::from_secs(5))?;
                    println!("{}", json!({"stopped":record["pid"]}));
                }
                Some(record) => println!("{}", json!({"running":record})),
                None => println!("{}", json!({"running":null})),
            }
            Ok(())
        }
        (_, Some(name)) => launch(name, &args[1..]),
    }
}
