<p align="center">
  <img src="docs/assets/setun-logo.png" alt="Setun" width="180">
</p>

<h1 align="center">Setun</h1>

<p align="center">
  <b>Give your model less to read and more room to work.</b>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#usage">Supported harnesses</a> ·
  <a href="#self-hosted-models">Self-hosted models</a> ·
  <a href="docs/core-runtime.md">Design</a> ·
  <a href="#results">Benchmarks</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="license: Apache-2.0">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey" alt="platform: macOS | Linux">
</p>

Setun keeps your coding agent's context lean. It runs locally between your coding
harness and the model, sends previews of large tool outputs, and keeps the full
output available on demand. Frames give subtasks their own context and carry
findings forward as summaries.

Use it with Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, OpenCode, Pi, and
other [supported harnesses](#usage). Connect to a
hosted provider or your own OpenAI-compatible model server.

## Quickstart

You’ll need macOS or Linux, Git, Rust 1.95+, and the system SQLite development
library (`libsqlite3`, included in the macOS SDK or available as `libsqlite3-dev`
on Debian and Ubuntu).

```sh
curl -fsSL https://raw.githubusercontent.com/Setun-AI/setun/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

Install your harness as usual, then choose an example below and run it from
your project directory. Run `setun harness list` to see the available adapters.

### Claude Code quickstart

Sign in to Claude Code, then run:

```sh
setun harness claude
```

### OpenCode quickstart

Set `OPENROUTER_API_KEY` to your OpenRouter key, then run:

```sh
setun harness opencode --model deepseek/deepseek-v4.1-flash-1017
```

### Codex quickstart

Sign in with `codex login`, then run:

```sh
setun codex install
setun codex exec "Summarize this repository in three bullets without editing files."
```

The run prints `provider: setun` and returns a repository summary. Run
`setun codex tree` in the same project to see the recorded session.
`setun codex` opens an interactive session, where `/tree` shows the frame tree
and `/clean` folds finished turns into summaries. Automatic frames are on by
default. Experimental task memory is available with `setun codex --mem`.

Setun stores session history and captured tool output in `.setun/` with
owner-only access. In a Git project it adds a local exclude rule when needed.
Git continues to track any files that were already added to its index.
See the [Codex guide](docs/codex-mode.md) for hook trust and storage details.

## Self-hosted models

**Fit more of the task into the context you serve.** Smaller context windows
fill quickly with file reads, build logs, and completed work. Setun gives each
subtask a focused context and keeps its findings and evidence available when
the next task needs them.

Pass `--upstream` and `--model` to point your harness at an OpenAI-compatible
chat-completions endpoint with tool calling enabled. Set `LOCAL_MODEL_API_KEY`
if your server requires authentication. For example, with OpenCode:

```sh
setun harness opencode --upstream http://127.0.0.1:8000/v1/chat/completions \
  --model your-served-model --key-env LOCAL_MODEL_API_KEY
```

Use `--context-bytes` to set the serialized request budget. See
[Codex options](docs/codex-mode.md#options) and [other harnesses](docs/harnesses.md)
for provider and model configuration.

## Results

With DeepSeek V4.1 Flash on OpenRouter, Codex through Setun used **27.4k input
tokens per task**, versus **68.8k** for plain Codex. Both passed all 20 programming
exercises. The lean prompt and smaller tool set account for most of the savings
on these short tasks. The report covers the method and results across models.

- [report/codex-benchmark.pdf](report/codex-benchmark.pdf): the report
- [report/codex-benchmark.tex](report/codex-benchmark.tex): its LaTeX source
- [report/benchmark-summary.md](report/benchmark-summary.md): all measured configurations

## Install

See the [quickstart](#quickstart) for build prerequisites and the installer.
The optional Lean work check, and the two tests that exercise it, need Lean
4.34.1 installed with elan or named by `SETUN_LEAN_BIN`; see
[docs/lean-gate.md](docs/lean-gate.md).

[install.sh](install.sh) clones and builds the repository, then installs
`setun` in `~/.local/bin`. Set `SETUN_BIN_DIR` for another directory and
`SETUN_REF` for another branch or tag.

From a checkout:

```sh
cargo build --release --locked
cargo test --locked
mkdir -p ~/.local/bin
cp target/release/setun ~/.local/bin/setun
```

## Usage

Setun runs under an unmodified harness. It starts a daemon on the loopback
interface for the workspace and launches the harness with that daemon as its
model provider.

| Harness | Command | Default upstream | Guide |
|---|---|---|---|
| Codex | `setun codex` | OpenAI, with Codex's own login | [Codex](#codex) |
| Claude Code | `setun harness claude` | Anthropic, with Claude Code's own login | [Claude Code](#claude-code) |
| Pi | `setun harness pi --model MODEL` | OpenRouter | [Pi](#pi) |
| OpenCode, Gemini CLI, Mistral Vibe, OpenClaw, Hermes, Kilo Code, GitHub Copilot CLI, Cursor CLI | `setun harness <name> --model MODEL` | OpenRouter | [Other harnesses](#other-harnesses) |
| None | `setun run` | set with `--endpoint` | [Core runtime](#core-runtime) |

### What Setun adds

The same five features apply under every harness. Each has a switch.

| Feature | What it does | Switch |
|---|---|---|
| **Projection** | Large tool outputs become previews; the model reads the full text on demand. | `--no-projection` |
| **Frames** | All work runs in frames. The daemon opens one for every turn itself, and when a frame grows past its size limit the model hands over a summary and the daemon opens the next. The model can open child frames for subtasks. Under `setun harness` this needs a harness that supports HTTP MCP servers. | `--no-auto-frames`, `--no-frames` |
| **Auto-trim** | Finished work leaves the context before the limit is near. | `--no-auto-trim` |
| **Masking** | Secrets are swapped for short tags before the provider sees them and put back for local tools. | `--no-mask` |
| **Guard** | Destructive commands and calls that would send a secret off the machine are denied. | `--guard off\|warn\|enforce\|strict` |

### Models and providers

The upstream is chosen with the same three options everywhere.

| Option | `setun codex` | `setun harness` |
|---|---|---|
| `--upstream URL` | default `openai`: the Responses API with Codex's own login | default OpenRouter; any chat-completions URL, or `anthropic` (the default for `claude`) |
| `--model NAME` | default: the model of the Codex profile; required with a chat-completions upstream | required, except for `claude` with its own login |
| `--key-env VAR` | default `OPENROUTER_API_KEY`; used for a chat-completions upstream | default `OPENROUTER_API_KEY` |

`--key-file PATH` reads the key from a file with a `VAR=value` line instead.
Under `setun harness` the harness itself is given a dummy key; the daemon
holds the real one.

### Codex

After the [quickstart](#codex-quickstart), use these commands from your project
to check or stop the workspace daemon.

```sh
setun codex status
setun codex stop
```

In a session:

| Command | Effect |
|---|---|
| `/tree` | show the frame tree |
| `/trim`, `/clean` | drop finished work from the context |
| `/guard` | list what the guard found |

Details, options and limits: [docs/codex-mode.md](docs/codex-mode.md).

### Pi

Set up once: put the `pi` executable on `PATH` (or pass `--bin PATH`) and
export a provider key.

```sh
export OPENROUTER_API_KEY=...
```

Run:

```sh
cd my-project
setun harness pi --model deepseek/deepseek-v4.1-flash-1017           # interactive Pi
setun harness pi --model deepseek/deepseek-v4.1-flash-1017 --print   # show the launch, run nothing
setun harness status
setun harness stop
```

Arguments after `--` are passed to Pi unchanged.

Setun starts Pi with a private agent directory, `.setun/harness/pi/` in the
workspace. It holds a `models.json` that names the Setun daemon as the provider
and an `mcp.json` that offers the frame tools. Your own Pi settings, logins and
extensions are not read or changed, and are not visible in this session.
Tested with Pi 1.8.

### Other harnesses

Set up once: put the harness executable on `PATH` (or pass `--bin PATH`) and
export a provider key, as for Pi.

Run:

```sh
setun harness list                  # the supported harnesses and how each is connected
setun harness opencode --model deepseek/deepseek-v4.1-flash-1017 -- run "fix the failing test"
setun harness status
setun harness stop
```

The harness's own configuration is not changed: Setun writes a private one
under `.setun/harness/<name>/`. See [docs/harnesses.md](docs/harnesses.md) for
how each harness is connected, which have been run for real, and the limits.

### Claude Code

Set up once: log in to Claude Code as usual. Nothing else is needed.

Run:

```sh
cd my-project
setun harness claude                            # interactive Claude Code, with its own login
setun harness claude -- -p "fix the failing test"
setun harness status
setun harness stop
```

Claude Code keeps its own configuration, login and model choice. Setun sets
`ANTHROPIC_BASE_URL` to the daemon for this run, and the daemon sends the
projected request to Anthropic with the credentials Claude Code itself
attached; they are passed on and never logged or stored. Tested with Claude
Code 2.1.

With a key of your own instead of the login:

```sh
export ANTHROPIC_API_KEY=...
setun harness claude --upstream anthropic --key-env ANTHROPIC_API_KEY --model your-claude-model
```

Claude Code also runs against any chat-completions upstream, and every other
harness can use Anthropic directly:

```sh
setun harness claude --upstream https://openrouter.ai/api/v1/chat/completions \
  --model deepseek/deepseek-v4.1-flash-1017
setun harness pi --upstream anthropic --key-env ANTHROPIC_API_KEY --model your-claude-model
```

Extended thinking is off under Setun, and images are not passed on; see
[docs/harnesses.md](docs/harnesses.md) for the limits.

### Core runtime

Setun's own agent runtime, without a harness:

```sh
mkdir -p target/demo
cargo run -- run --workspace target/demo --task fixture-root \
  --endpoint fixture://scripted --model deterministic-fixture --tokens 1000000
```

See [docs/core-runtime.md](docs/core-runtime.md) for the runtime, its
architecture, recovery and threat model.

## License

Apache-2.0. See [LICENSE](LICENSE), [NOTICE](NOTICE), [ATTRIBUTION.md](ATTRIBUTION.md) and
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

---

<p align="right">
  <sub>Setun was created for the ETH Zurich course <em>Building Agentic AI Systems for Industry Transformation</em>.</sub>
</p>
