//! How each harness is pointed at the Setun daemon. An adapter only describes
//! a launch (arguments, environment, private configuration files); nothing in
//! the user's own configuration of the harness is read or written.
use anyhow::Result;
use serde_json::json;
use std::path::{Path, PathBuf};

pub struct Context<'a> {
    /// The daemon, `http://127.0.0.1:PORT`.
    pub url: &'a str,
    pub model: &'a str,
    /// Private directory for this harness: `<workspace>/.setun/harness/<name>`.
    pub home: &'a Path,
    pub workspace: &'a Path,
    /// Offer Setun's frame tools over MCP.
    pub frames: bool,
    /// The harness's own provider login is what the daemon sends upstream.
    pub login: bool,
}

#[derive(Default)]
pub struct Plan {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub files: Vec<(PathBuf, String)>,
    pub notes: Vec<String>,
}

pub struct Adapter {
    pub name: &'static str,
    pub program: &'static str,
    pub summary: &'static str,
    pub plan: fn(&Context) -> Result<Plan>,
}

fn env(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn opencode(c: &Context) -> Result<Plan> {
    let mut config = json!({"$schema":"https://opencode.ai/config.json","autoupdate":false,"share":"disabled",
        "model":format!("setun/{}", c.model),
        "provider":{"setun":{"npm":"@ai-sdk/openai-compatible","name":"Setun",
            "options":{"baseURL":format!("{}/v1", c.url),"apiKey":"setun"},"models":{c.model:{"name":c.model}}}}});
    if c.frames {
        config["mcp"] = json!({"setun":{"type":"remote","url":format!("{}/mcp", c.url),"enabled":true}});
    }
    let file = c.home.join("opencode.json");
    Ok(Plan {
        env: env(&[("OPENCODE_CONFIG", file.to_string_lossy().into_owned())]),
        files: vec![(file, serde_json::to_string_pretty(&config)?)],
        ..Plan::default()
    })
}

/// Kilo Code's CLI is an OpenCode fork with the same configuration format.
fn kilo(c: &Context) -> Result<Plan> {
    let mut config = json!({"$schema":"https://app.kilo.ai/config.json","model":format!("setun/{}", c.model),
        "provider":{"setun":{"npm":"@ai-sdk/openai-compatible","name":"Setun",
            "options":{"baseURL":format!("{}/v1", c.url),"apiKey":"setun"},
            "models":{c.model:{"name":c.model,"tool_call":true,"limit":{"context":128000,"output":16384}}}}}});
    if c.frames {
        config["mcp"] = json!({"setun":{"type":"remote","url":format!("{}/mcp", c.url),"enabled":true}});
    }
    let file = c.home.join("kilo.json");
    Ok(Plan {
        env: env(&[("KILO_CONFIG", file.to_string_lossy().into_owned())]),
        files: vec![(file, serde_json::to_string_pretty(&config)?)],
        ..Plan::default()
    })
}

fn copilot(c: &Context) -> Result<Plan> {
    let providers = json!({"providers":[{"name":"setun","type":"openai","baseUrl":format!("{}/v1", c.url),"apiKey":"setun"}],
        "models":[{"id":c.model,"provider":"setun","maxPromptTokens":128000,"maxOutputTokens":16384,
            "capabilities":{"supports":{"toolCalls":true,"vision":false}}}]});
    let file = c.home.join("providers.json");
    let mut plan = Plan {
        args: vec!["--model".into(), format!("setun/{}", c.model)],
        env: env(&[("COPILOT_PROVIDERS_CONFIG", file.to_string_lossy().into_owned())]),
        files: vec![(file, serde_json::to_string_pretty(&providers)?)],
        ..Plan::default()
    };
    if c.frames {
        let mcp = c.home.join("mcp.json");
        plan.args.push(format!("--additional-mcp-config=@{}", mcp.display()));
        plan.files.push((mcp, serde_json::to_string_pretty(&json!({"mcpServers":{"setun":{"type":"http","url":format!("{}/mcp", c.url),"tools":["*"]}}}))?));
    }
    Ok(plan)
}

/// Pi reads its whole agent directory from one variable, so Setun gives it a
/// private one: the user's own Pi settings and logins are not used here.
fn pi(c: &Context) -> Result<Plan> {
    let models = json!({"providers":{"setun":{"baseUrl":format!("{}/v1", c.url),"api":"openai-completions","apiKey":"setun",
        "models":[{"id":c.model,"contextWindow":128000,"maxTokens":16384}]}}});
    let mut plan = Plan {
        args: vec!["--model".into(), format!("setun/{}", c.model)],
        env: env(&[("PI_CODING_AGENT_DIR", c.home.to_string_lossy().into_owned())]),
        files: vec![(c.home.join("models.json"), serde_json::to_string_pretty(&models)?)],
        ..Plan::default()
    };
    if c.frames {
        // `direct` declares the tools to the model, where Setun can see their calls.
        plan.files.push((c.home.join("mcp.json"), serde_json::to_string_pretty(&json!({"mcpServers":{"setun":{"url":format!("{}/mcp", c.url),"exposure":"direct"}}}))?));
    }
    Ok(plan)
}

/// The Cursor command-line agent in its current, unified form (the `grok`
/// binary, which also provides `cursor-agent`). The older `cursor-agent` from
/// cursor.com has no custom-model option, and the desktop editor sends every
/// model request through the vendor's servers; neither can be connected.
fn cursor(c: &Context) -> Result<Plan> {
    let quoted = serde_json::to_string(c.model)?;
    let mut config = format!(
        "[models]\ndefault = {quoted}\n\n[model.{quoted}]\nmodel = {quoted}\nname = \"Setun\"\nbase_url = \"{}/v1\"\napi_key = \"setun\"\napi_backend = \"chat_completions\"\ncontext_window = 128000\n",
        c.url
    );
    if c.frames {
        config.push_str(&format!("\n[mcp_servers.setun]\nurl = \"{}/mcp\"\n", c.url));
    }
    Ok(Plan {
        args: vec!["-m".into(), c.model.to_string()],
        env: env(&[("GROK_HOME", c.home.to_string_lossy().into_owned())]),
        files: vec![(c.home.join("config.toml"), config)],
        ..Plan::default()
    })
}

/// Gemini CLI speaks only Google's API; the daemon serves that too.
fn gemini(c: &Context) -> Result<Plan> {
    let mut settings = json!({"security":{"auth":{"selectedType":"gemini-api-key"}}});
    if c.frames {
        settings["mcpServers"] = json!({"setun":{"httpUrl":format!("{}/mcp", c.url)}});
    }
    Ok(Plan {
        args: vec!["-m".into(), c.model.to_string()],
        env: env(&[
            ("GEMINI_CLI_HOME", c.home.to_string_lossy().into_owned()),
            ("GOOGLE_GEMINI_BASE_URL", c.url.to_string()),
            ("GEMINI_API_KEY", "setun".into()),
            ("GEMINI_CLI_TRUST_WORKSPACE", "true".into()),
        ]),
        files: vec![(c.home.join(".gemini").join("settings.json"), serde_json::to_string_pretty(&settings)?)],
        ..Plan::default()
    })
}

fn vibe(c: &Context) -> Result<Plan> {
    let model = serde_json::to_string(c.model)?;
    let mut config = format!(
        "active_model = {model}\nenable_telemetry = false\nenable_update_checks = false\n\n[[providers]]\nname = \"setun\"\napi_base = \"{}/v1\"\napi_key_env_var = \"\"\napi_style = \"openai\"\nbackend = \"generic\"\n\n[[models]]\nname = {model}\nprovider = \"setun\"\nalias = {model}\n",
        c.url
    );
    if c.frames {
        config.push_str(&format!("\n[[mcp_servers]]\nname = \"setun\"\ntransport = \"streamable-http\"\nurl = \"{}/mcp\"\n", c.url));
    }
    Ok(Plan {
        env: env(&[("VIBE_HOME", c.home.to_string_lossy().into_owned()), ("VIBE_CLI", "python".into())]),
        files: vec![(c.home.join("config.toml"), config)],
        ..Plan::default()
    })
}

/// OpenClaw takes its working directory from its configuration, and moves
/// files of its usual home when only part of its location is redirected, so
/// home, state directory and configuration path are always set together.
fn openclaw(c: &Context) -> Result<Plan> {
    let state = c.home.join(".openclaw");
    let file = state.join("openclaw.json");
    let mut config = json!({
        "agents":{"defaults":{"workspace":c.workspace,"skipBootstrap":true,"model":{"primary":format!("setun/{}", c.model)}}},
        "models":{"mode":"replace","providers":{"setun":{"baseUrl":format!("{}/v1", c.url),"apiKey":"setun","api":"openai-completions",
            "models":[{"id":c.model,"name":c.model,"reasoning":false,"input":["text"],
                "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":128000,"maxTokens":16384}]}}},
        "tools":{"profile":"coding"}});
    if c.frames {
        config["mcp"] = json!({"servers":{"setun":{"url":format!("{}/mcp", c.url),"transport":"streamable-http"}}});
    }
    Ok(Plan {
        env: env(&[
            ("OPENCLAW_HOME", c.home.to_string_lossy().into_owned()),
            ("OPENCLAW_STATE_DIR", state.to_string_lossy().into_owned()),
            ("OPENCLAW_CONFIG_PATH", file.to_string_lossy().into_owned()),
        ]),
        files: vec![(file, serde_json::to_string_pretty(&config)?)],
        ..Plan::default()
    })
}

fn hermes(c: &Context) -> Result<Plan> {
    let model = serde_json::to_string(c.model)?;
    let mut config = format!(
        "model:\n  default: {model}\n  provider: \"setun\"\n  context_length: 128000\nproviders:\n  setun:\n    base_url: \"{}/v1\"\n    api_key: \"setun\"\n    api_mode: chat_completions\n",
        c.url
    );
    // Hermes does not run commands in the directory it is started from unless told to.
    config.push_str(&format!("terminal:\n  backend: local\n  cwd: {}\n", serde_json::to_string(&c.workspace.to_string_lossy())?));
    if c.frames {
        config.push_str(&format!("mcp_servers:\n  setun:\n    url: \"{}/mcp\"\n    skip_preflight: true\n", c.url));
    }
    Ok(Plan {
        env: env(&[("HERMES_HOME", c.home.to_string_lossy().into_owned()), ("TERMINAL_CWD", c.workspace.to_string_lossy().into_owned())]),
        files: vec![(c.home.join("config.yaml"), config)],
        notes: vec!["Hermes may use other provider keys found in the environment for auxiliary calls; those do not pass through Setun".into()],
        ..Plan::default()
    })
}

/// Claude Code speaks Anthropic's Messages API, which the daemon serves. Its
/// own configuration and login stay in use: only the API address changes, and
/// Setun's MCP server and the permission to call it are added for this run.
fn claude(c: &Context) -> Result<Plan> {
    let mut plan = Plan { env: env(&[("ANTHROPIC_BASE_URL", c.url.to_string())]), ..Plan::default() };
    if !c.login {
        // The daemon holds the provider key; this placeholder only stands in for a login.
        plan.env.push(("ANTHROPIC_AUTH_TOKEN".into(), "setun".into()));
    }
    if !c.model.is_empty() {
        plan.env.push(("ANTHROPIC_MODEL".into(), c.model.to_string()));
    }
    if c.frames {
        // Declared directly, so the daemon sees the frame tools in every request.
        plan.env.push(("ENABLE_TOOL_SEARCH".into(), "false".into()));
        let mcp = c.home.join("mcp.json");
        let settings = c.home.join("settings.json");
        // `--mcp-config` takes several values; `--settings` after it ends the list.
        plan.args = vec!["--mcp-config".into(), mcp.to_string_lossy().into_owned(), "--settings".into(), settings.to_string_lossy().into_owned()];
        plan.files.push((mcp, serde_json::to_string_pretty(&json!({"mcpServers":{"setun":{"type":"http","url":format!("{}/mcp", c.url)}}}))?));
        plan.files.push((settings, serde_json::to_string_pretty(&json!({"permissions":{"allow":["mcp__setun"]}}))?));
    }
    Ok(plan)
}

pub const ALL: &[Adapter] = &[
    Adapter { name: "claude", program: "claude", summary: "Claude Code: ANTHROPIC_BASE_URL (Setun serves the Messages API); with no --upstream, its own Anthropic login", plan: claude },
    Adapter { name: "gemini", program: "gemini", summary: "Gemini CLI: private GEMINI_CLI_HOME, GOOGLE_GEMINI_BASE_URL (Setun serves the Gemini API)", plan: gemini },
    Adapter { name: "vibe", program: "vibe", summary: "Mistral Vibe: private VIBE_HOME with a generic OpenAI-style provider", plan: vibe },
    Adapter { name: "openclaw", program: "openclaw", summary: "OpenClaw: private home, state directory and openclaw.json", plan: openclaw },
    Adapter { name: "hermes", program: "hermes", summary: "Hermes Agent: private HERMES_HOME with a custom chat-completions provider", plan: hermes },
    Adapter { name: "opencode", program: "opencode", summary: "OpenCode: private OPENCODE_CONFIG (OpenAI-compatible provider, Setun MCP tools)", plan: opencode },
    Adapter { name: "kilo", program: "kilo", summary: "Kilo Code CLI: private KILO_CONFIG (OpenAI-compatible provider, Setun MCP tools)", plan: kilo },
    Adapter { name: "copilot", program: "copilot", summary: "GitHub Copilot CLI: private providers.json (BYOK) and --additional-mcp-config", plan: copilot },
    Adapter { name: "pi", program: "pi", summary: "Pi: private agent directory with models.json and mcp.json", plan: pi },
    Adapter { name: "cursor", program: "grok", summary: "Cursor CLI (unified `grok` binary): private GROK_HOME with a custom model in config.toml", plan: cursor },
];

pub const UNSUPPORTED: &[(&str, &str)] = &[
    ("codex", "has its own, deeper integration: use `setun codex`"),
    ("cursor editor", "the desktop editor sends model requests through the vendor's servers, so a local daemon cannot serve it"),
];

pub fn find(name: &str) -> Option<&'static Adapter> {
    ALL.iter().find(|a| a.name == name)
}
