use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use setun::{
    control,
    model::{Config, Limits, Policy},
    runtime::Runtime,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const HELP: &str = "Setun 0.1 — persistent Rust agent runtime (Unix)\n\nCommands:\n  setun run --workspace DIR --task TEXT [provider/budget options]\n  setun resume --workspace DIR --session ID [--instruction TEXT] [--fork SEQ]\n  setun inspect --workspace DIR --session ID [--events | --frame ID]\n  setun inspect --workspace DIR --artifact SHA256\n  setun mem --workspace DIR --session ID --operation JSON\n  setun mem-answer --workspace DIR --session ID --task-id ID --answer TEXT\n  setun trim --workspace DIR --session ID [--keep 1]\n      Retire all but the newest KEEP complete rounds of the active frame to its archive.\n  setun rule-list --workspace DIR\n  setun rule-set --workspace DIR --name NAME --text TEXT --expected-revision N\n  setun rule-delete --workspace DIR --name NAME --expected-revision N\n  setun wipe-managed-store --workspace DIR [--confirm ALL-MANAGED-DATA]\n      Without confirmation: preview. With it: erase ALL managed sessions, rules,\n      memory, artifacts, scratch, forks, checkpoints and receipts; NOT selective.\n  setun doctor --workspace DIR\n  setun wasm-run --workspace DIR --code CODE [--name scratch] [--fuel N] [--reset]\n                 [--verify-spec sum_list.v1] [--lean-bin TRUSTED_PATH] [--session ID]\n  setun wasm-list --workspace DIR [--session ID]\n  setun wasm-fork --workspace DIR --name SOURCE --to NEW [--session ID]\n  setun work-verify --workspace DIR --execution-handle HASH --spec-id sum_list.v1\n                    [--lean-bin TRUSTED_PATH] [--session ID]\n  setun benchmark --workspace DIR --task TEXT [--label LABEL] [provider options]\n      Codex mode: run an unmodified Codex CLI on Setun context management.\n      See `setun codex --help`.\n  setun harness <name> [options] [-- harness arguments...]\n      Run another coding harness (OpenCode, Gemini CLI, Vibe, ...) on Setun.\n      See `setun harness --help` and `setun harness list`.\n\nProvider: --endpoint URL (full chat/completions URL), --model NAME,\n          --key-env NAME (default OPENAI_API_KEY; value is never persisted)\nBudgets:  --turns 32 --tools 64 --tokens 100000 --seconds 300\nPolicy:   --policy recoverable-frames | plain-loop | wasm-mem (opt-in)\nContext:  --context-bytes N (serialized UTF-8 byte admission limit)\nShell:    --enable-shell (UNSANDBOXED, explicit opt-in; run/benchmark, or resume to add it)\nResume preserves config/budgets; supplied budget values replace total ceilings.\nBenchmark runs both policies in separate newly created empty workspaces.\nStdout is JSONL. Ctrl-C/TERM persists a cancellation boundary.\n";
struct Args {
    command: String,
    values: BTreeMap<String, String>,
    flags: BTreeSet<String>,
}
impl Args {
    fn parse() -> Result<Self> {
        let mut words = std::env::args().skip(1);
        let command = words.next().unwrap_or_else(|| "--help".into());
        if command == "--help" || command == "help" {
            print!("{HELP}");
            std::process::exit(0);
        }
        let mut values = BTreeMap::new();
        let mut flags = BTreeSet::new();
        while let Some(key) = words.next() {
            ensure!(
                key.starts_with("--"),
                "expected --option, got positional argument"
            );
            if ["--enable-shell", "--events", "--reset"].contains(&key.as_str()) {
                ensure!(flags.insert(key), "duplicate flag");
            } else {
                let value = words.next().context("option requires value")?;
                ensure!(!value.starts_with("--"), "option requires value");
                ensure!(values.insert(key, value).is_none(), "duplicate option");
            }
        }
        Ok(Self {
            command,
            values,
            flags,
        })
    }
    fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }
    fn required(&self, key: &str) -> Result<&str> {
        self.get(key)
            .with_context(|| format!("required option {key}"))
    }
    fn validate(&self, allowed: &[&str], flags: &[&str]) -> Result<()> {
        for key in self.values.keys() {
            ensure!(allowed.contains(&key.as_str()), "unknown option {key}");
        }
        for key in &self.flags {
            ensure!(flags.contains(&key.as_str()), "unknown flag {key}");
        }
        Ok(())
    }
    fn limits(&self, mut limits: Limits) -> Result<Limits> {
        for (key, dst) in [
            ("--turns", &mut limits.turns),
            ("--tools", &mut limits.tools),
            ("--tokens", &mut limits.tokens),
            ("--seconds", &mut limits.seconds),
        ] {
            if let Some(raw) = self.get(key) {
                *dst = raw
                    .parse()
                    .with_context(|| format!("{key} must be a nonnegative integer"))?;
                ensure!(*dst <= 1_000_000_000, "budget too large");
            }
        }
        Ok(limits)
    }
    fn config(&self) -> Result<Config> {
        let policy = match self.get("--policy").unwrap_or("recoverable-frames") {
            "recoverable-frames" => Policy::RecoverableFrames,
            "plain-loop" => Policy::PlainLoop,
            "wasm-mem" => Policy::WasmMem,
            _ => bail!("unknown policy"),
        };
        Ok(Config {
            endpoint: self
                .get("--endpoint")
                .unwrap_or("https://api.openai.com/v1/chat/completions")
                .into(),
            model: self.get("--model").unwrap_or("gpt-4.1-mini").into(),
            key_env: self.get("--key-env").unwrap_or("OPENAI_API_KEY").into(),
            shell: self.flags.contains("--enable-shell"),
            policy,
            limits: self.limits(Limits::default())?,
        })
    }
}
mod tui;

fn main() {
    // Installed as `setun-codex`, the binary is Codex mode itself: `setun-codex [args]` is
    // `setun codex --mem [args]` (frames plus WASM task memory).
    let as_setun_codex = std::env::args()
        .next()
        .is_some_and(|name| std::path::Path::new(&name).file_name().is_some_and(|n| n == "setun-codex"));
    if as_setun_codex {
        let mut rest: Vec<String> = std::env::args().skip(1).collect();
        let command = match rest.first().map(String::as_str) {
            Some("codexd" | "codex-hook") => rest.remove(0),
            Some("install" | "status" | "stop" | "tree" | "trim" | "--help" | "help") => "codex".to_string(),
            _ => {
                if !rest.iter().any(|a| a == "--mem" || a == "--no-mem") {
                    rest.insert(0, "--mem".to_string());
                }
                rest.retain(|a| a != "--no-mem");
                "codex".to_string()
            }
        };
        if let Err(error) = setun::codex::cli(&command, &rest) {
            eprintln!("{}", json!({"error":format!("{error:#}")}));
            std::process::exit(1);
        }
        return;
    }
    if let Some(command) = std::env::args()
        .nth(1)
        .filter(|c| ["codex", "codexd", "codex-hook"].contains(&c.as_str()))
    {
        let rest: Vec<String> = std::env::args().skip(2).collect();
        if let Err(error) = setun::codex::cli(&command, &rest) {
            eprintln!("{}", json!({"error":format!("{error:#}")}));
            std::process::exit(1);
        }
        return;
    }
    if let Some(command) = std::env::args().nth(1).filter(|c| ["harness", "harnessd"].contains(&c.as_str())) {
        let rest: Vec<String> = std::env::args().skip(2).collect();
        if let Err(error) = setun::harness::cli(&command, &rest) {
            eprintln!("{}", json!({"error":format!("{error:#}")}));
            std::process::exit(1);
        }
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("chat") {
        if let Err(error) = tui::run(std::env::args().skip(2).collect()) {
            eprintln!("Chat: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    control::install_signals();
    if let Err(error) = run() {
        control::debug_log(
            "command_failed",
            json!({"command":std::env::args().nth(1),"error":format!("{error:#}")}),
        );
        eprintln!("{}", json!({"error":error.to_string()}));
        std::process::exit(1);
    }
}
fn run() -> Result<()> {
    let args = Args::parse()?;
    let workspace = PathBuf::from(args.required("--workspace")?);
    let provider_options = [
        "--workspace",
        "--task",
        "--endpoint",
        "--model",
        "--key-env",
        "--turns",
        "--tools",
        "--tokens",
        "--seconds",
        "--policy",
        "--context-bytes",
        "--lean-bin",
        "--label",
    ];
    match args.command.as_str() {
        "mem" | "mem-answer" => {
            args.validate(
                &[
                    "--workspace",
                    "--session",
                    "--operation",
                    "--task-id",
                    "--answer",
                ],
                &[],
            )?;
            let mut runtime = open_runtime(&args, &workspace, false)?;
            let mut state = runtime.store.load(args.required("--session")?, None)?;
            ensure!(
                state.inflight.is_none() && state.pending.is_empty() && state.status != "blocked",
                "unsafe active/pending/ambiguous session; resolve or resume it first"
            );
            let result = if args.command == "mem-answer" {
                runtime.mem_answer(
                    &mut state,
                    args.required("--task-id")?,
                    args.required("--answer")?,
                )?
            } else {
                runtime.mem_command(
                    &mut state,
                    &control::id(),
                    serde_json::from_str(args.required("--operation")?)?,
                )?
            };
            println!("{result}");
        }
        "trim" => {
            args.validate(&["--workspace", "--session", "--keep"], &[])?;
            let mut runtime = open_runtime(&args, &workspace, false)?;
            let mut state = runtime.store.load(args.required("--session")?, None)?;
            ensure!(
                state.status != "blocked",
                "ambiguous session; resolve or resume it first"
            );
            let keep = args
                .get("--keep")
                .map(str::parse)
                .transpose()
                .context("keep must be a nonnegative integer")?
                .unwrap_or(1);
            println!("{}", runtime.trim(&mut state, keep)?);
        }
        "wipe-managed-store" => {
            args.validate(&["--workspace", "--confirm"], &[])?;
            if let Some(confirm) = args.get("--confirm") {
                ensure!(
                    confirm == "ALL-MANAGED-DATA",
                    "confirmation must be ALL-MANAGED-DATA; without it this command previews only"
                );
            }
            println!(
                "{}",
                setun::maintenance::wipe_managed_store(
                    &workspace,
                    args.get("--confirm").is_some()
                )?
            );
        }
        "rule-list" | "rule-set" | "rule-delete" => {
            args.validate(
                &["--workspace", "--name", "--text", "--expected-revision"],
                &[],
            )?;
            let store = setun::store::Store::open(&workspace, false)?;
            if args.command == "rule-list" {
                println!("{}", serde_json::to_string(&store.user_rules()?)?);
            } else {
                let expected = args
                    .required("--expected-revision")?
                    .parse()
                    .context("expected-revision must be an integer")?;
                let enabled = args.command == "rule-set";
                let result = store.set_user_rule(
                    args.required("--name")?,
                    if enabled {
                        args.required("--text")?
                    } else {
                        ""
                    },
                    expected,
                    enabled,
                )?;
                println!("{result}");
            }
        }

        "work-verify" => {
            args.validate(
                &[
                    "--workspace",
                    "--session",
                    "--execution-handle",
                    "--spec-id",
                    "--lean-bin",
                ],
                &[],
            )?;
            let runtime = open_runtime(&args, &workspace, false)?;
            let verify = setun::scratch::VerifyArgs {
                execution_handle: args.required("--execution-handle")?.into(),
                spec_id: args.required("--spec-id")?.into(),
            };
            println!("{}", runtime.work_verify(args.get("--session"), verify)?);
        }
        "wasm-run" => {
            args.validate(
                &[
                    "--workspace",
                    "--session",
                    "--name",
                    "--code",
                    "--fuel",
                    "--verify-spec",
                    "--lean-bin",
                ],
                &["--reset"],
            )?;
            let runtime = open_runtime(&args, &workspace, false)?;
            let run = setun::scratch::RunArgs {
                code: args.required("--code")?.into(),
                name: args.get("--name").map(str::to_owned),
                fuel: args
                    .get("--fuel")
                    .map(str::parse)
                    .transpose()
                    .context("fuel must be an integer")?,
                verify_spec: args.get("--verify-spec").map(str::to_owned),
                reset: args.flags.contains("--reset"),
            };
            println!(
                "{}",
                runtime.wasm_run(args.get("--session").unwrap_or("cli"), "cli", run)?
            );
        }
        "wasm-list" => {
            args.validate(&["--workspace", "--session"], &[])?;
            let runtime = open_runtime(&args, &workspace, false)?;
            println!(
                "{}",
                runtime.wasm_list(args.get("--session").unwrap_or("cli"))?
            );
        }
        "wasm-fork" => {
            args.validate(&["--workspace", "--session", "--name", "--to"], &[])?;
            let runtime = open_runtime(&args, &workspace, false)?;
            println!(
                "{}",
                runtime.wasm_fork(
                    args.get("--session").unwrap_or("cli"),
                    "cli",
                    setun::scratch::ForkArgs {
                        name: args.required("--name")?.into(),
                        to: args.required("--to")?.into(),
                    },
                )?
            );
        }
        "run" => {
            args.validate(
                &provider_options[..provider_options.len() - 1],
                &["--enable-shell"],
            )?;
            let config = args.config()?;
            warn_shell(config.shell);
            let mut runtime = open_runtime(&args, &workspace, true)?;
            let mut state = runtime.start(args.required("--task")?, config)?;
            if let Some(raw) = args.get("--context-bytes") {
                state.context_bytes = raw.parse().context("context-bytes must be an integer")?;
            }
            runtime.drive(&mut state)?;
            if state.status != "completed" {
                bail!("session stopped: {} (resume {})", state.status, state.id);
            }
        }
        "resume" => {
            args.validate(
                &[
                    "--workspace",
                    "--session",
                    "--instruction",
                    "--lean-bin",
                    "--fork",
                    "--turns",
                    "--tools",
                    "--tokens",
                    "--seconds",
                ],
                &["--enable-shell"],
            )?;
            let mut runtime = open_runtime(&args, &workspace, true)?;
            let fork = args
                .get("--fork")
                .map(str::parse)
                .transpose()
                .context("fork must be an event sequence")?;
            let mut state =
                runtime.resume(args.required("--session")?, args.get("--instruction"), fork)?;
            state.config.limits = args.limits(state.config.limits)?;
            runtime
                .store
                .commit(&state, "limits_set", json!({"limits":state.config.limits}))?;
            // Explicit operator opt-in may be added to an existing session; never removed here.
            if args.flags.contains("--enable-shell") && !state.config.shell {
                state.config.shell = true;
                runtime.store.commit(&state, "shell_enabled", json!({"by":"operator"}))?;
            }
            warn_shell(state.config.shell);
            runtime.drive(&mut state)?;
            if state.status != "completed" {
                bail!("session stopped: {} (resume {})", state.status, state.id);
            }
        }
        "inspect" => {
            args.validate(
                &["--workspace", "--session", "--artifact", "--frame"],
                &["--events"],
            )?;
            let runtime = open_runtime(&args, &workspace, false)?;
            if let Some(h) = args.get("--artifact") {
                ensure!(
                    args.get("--session").is_none()
                        && args.get("--frame").is_none()
                        && args.flags.is_empty(),
                    "artifact inspection cannot be combined with session options"
                );
                println!(
                    "{}",
                    json!({"sha256":h,"content":String::from_utf8(runtime.store.read_artifact(h)?)?})
                );
            } else {
                let id = args.required("--session")?;
                if args.flags.contains("--events") {
                    ensure!(args.get("--frame").is_none(), "choose events or frame");
                    for event in runtime.store.events(id)? {
                        println!("{event}");
                    }
                } else {
                    let state = runtime.store.load(id, None)?;
                    if let Some(frame) = args.get("--frame") {
                        println!(
                            "{}",
                            serde_json::to_string(
                                state.frames.get(frame).context("frame not found")?
                            )?
                        );
                    } else {
                        println!("{}", serde_json::to_string(&state)?);
                    }
                }
            }
        }
        "doctor" => {
            args.validate(&["--workspace"], &[])?;
            let runtime = open_runtime(&args, &workspace, false)?;
            println!("{}", runtime.store.doctor()?);
        }
        "benchmark" => {
            args.validate(&provider_options, &["--enable-shell"])?;
            let config = args.config()?;
            warn_shell(config.shell);
            // Validate root before creating children; no workspace content is copied.
            let root = setun::workspace::Workspace::open(&workspace)?;
            let mut reports = Vec::new();
            for policy in [Policy::PlainLoop, Policy::RecoverableFrames] {
                let path = root.root().join(format!("bench-{}", control::id()));
                std::fs::create_dir(&path)?;
                let mut runtime = open_runtime(&args, &path, false)?;
                let mut config = config.clone();
                config.policy = policy;
                let mut state = runtime.start(args.required("--task")?, config)?;
                let error = runtime.drive(&mut state).err().map(|e| e.to_string());
                let events = runtime.store.events(&state.id)?;
                let prompt_bytes: u64 = events
                    .iter()
                    .filter_map(|e| e["data"]["bytes"].as_u64())
                    .sum();
                reports.push(json!({"policy":policy,"session":state.id,"workspace":path,"status":state.status,"usage":state.usage,"prompt_bytes":prompt_bytes,"error":error}));
            }
            println!(
                "{}",
                json!({"benchmark":"same-runtime-policy-comparison","label":args.get("--label").unwrap_or("unclassified-provider"),"reports":reports,"quality_scored":false,"note":"Counters only; no claim of quality, speedup or benchmark wins. Empty isolated workspaces, one run per policy."})
            );
        }
        _ => bail!("unknown command; use --help"),
    }
    Ok(())
}
fn open_runtime(args: &Args, path: &std::path::Path, stream: bool) -> Result<Runtime> {
    let mut runtime = Runtime::open(path, stream)?;
    if let Some(path) = args.get("--lean-bin") {
        runtime.set_lean_bin(PathBuf::from(path));
    }
    Ok(runtime)
}
fn warn_shell(enabled: bool) {
    if enabled {
        eprintln!(
            "WARNING: shell explicitly enabled. NO OS SANDBOX: shell can access the host filesystem and network. Workspace restrictions apply only to file tools."
        );
    }
}
