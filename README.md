<p align="center">
  <img src="docs/assets/setun-logo.png" alt="Setun" width="180">
</p>

<h1 align="center">Setun</h1>

<p align="center">
  <b>Keep what your coding agent sends to the model small and recoverable.</b>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#usage">Use</a> ·
  <a href="docs/codex-mode.md">Codex</a> ·
  <a href="docs/harnesses.md">Harnesses</a> ·
  <a href="docs/core-runtime.md">Design</a> ·
  <a href="report/setun-codex.pdf">Report</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="license: Apache-2.0">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey" alt="platform: macOS | Linux">
</p>

Setun is context management for coding agents. It keeps what the model is sent
small and recoverable: a lean prompt, previews in place of large tool outputs,
isolated frames for subtasks, and a store from which everything hidden can be
read back.

```sh
curl -fsSL https://raw.githubusercontent.com/Setun-AI/setun/main/install.sh | sh
```

The repository has two parts.

| Part | What it is | Where |
|---|---|---|
| **Core** | A Rust agent runtime with durable frames, evidence recovery, a content-addressed store and a chat-completions tool loop | `src/`, `crates/`, [docs/core-runtime.md](docs/core-runtime.md) |
| **Codex integration (`setun-codex`)** | A local daemon that puts the same context management under an unmodified Codex CLI | `src/codex/`, [docs/codex-mode.md](docs/codex-mode.md) |

Integrations for other harnesses will be added next to the Codex one.

## Results

On 20 programming exercises with DeepSeek V4.1 Flash, Codex running through
setun-codex solved every exercise with 27.4k input tokens per task, against 66.5k to
131.1k for Codex, Claude Code and OpenCode. The report gives the method, the
statistics, the model that explains the saving, and the configurations where
setun-codex does not win.

- [report/setun-codex.pdf](report/setun-codex.pdf): the report
- [report/setun-codex.tex](report/setun-codex.tex): its LaTeX source
- [report/benchmark-summary.md](report/benchmark-summary.md): all measured configurations

## Install

Requirements: git, Rust 1.95+ and the system SQLite library (`libsqlite3`; part
of the macOS SDK, `libsqlite3-dev` on Debian and Ubuntu). macOS and Linux.
The optional Lean work check, and the two tests that exercise it, need Lean
4.34.1 installed with elan or named by `SETUN_LEAN_BIN`; see
[docs/lean-gate.md](docs/lean-gate.md).

```sh
curl -fsSL https://raw.githubusercontent.com/Setun-AI/setun/main/install.sh | sh
```

[install.sh](install.sh) clones the repository, builds it and copies the binary
to `~/.local/bin` as `setun` and `setun-codex`. Set `SETUN_BIN_DIR` for another
directory and `SETUN_REF` for another branch or tag.

From a checkout:

```sh
cargo build --release --locked
cargo test --locked
cp target/release/setun ~/.local/bin/setun
cp target/release/setun ~/.local/bin/setun-codex   # the same binary; under this name it is `setun codex`
```

## Usage

Setun runs under an unmodified harness. It starts a daemon on the loopback
interface for the workspace and launches the harness with that daemon as its
model provider.

| Harness | Command | Default upstream | Guide |
|---|---|---|---|
| Codex | `setun-codex` | OpenAI, with Codex's own login | [Codex](#codex) |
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

| Option | `setun-codex` | `setun harness` |
|---|---|---|
| `--upstream URL` | default `openai`: the Responses API with Codex's own login | default OpenRouter; any chat-completions URL, or `anthropic` (the default for `claude`) |
| `--model NAME` | default: the model of the Codex profile; required with a chat-completions upstream | required, except for `claude` with its own login |
| `--key-env VAR` | default `OPENROUTER_API_KEY`; used for a chat-completions upstream | default `OPENROUTER_API_KEY` |

`--key-file PATH` reads the key from a file with a `VAR=value` line instead.
Under `setun harness` the harness itself is given a dummy key; the daemon
holds the real one.

### Codex

Set up once:

```sh
setun-codex install                 # writes a Codex profile; plain `codex` is unaffected
```

Run:

```sh
cd my-project
setun-codex                         # interactive Codex with Setun context management
setun-codex exec "fix the failing test"
setun-codex status | stop           # the workspace daemon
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
setun harness status | stop                                          # the workspace daemon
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
setun harness status | stop         # the workspace daemon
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
setun harness status | stop                     # the workspace daemon
```

Claude Code keeps its own configuration, login and model choice. Setun sets
`ANTHROPIC_BASE_URL` to the daemon for this run, and the daemon sends the
projected request to Anthropic with the credentials Claude Code itself
attached; they are passed on and never logged or stored. Tested with Claude
Code 2.1.

With a key of your own instead of the login:

```sh
export ANTHROPIC_API_KEY=...
setun harness claude --upstream anthropic --key-env ANTHROPIC_API_KEY --model <claude-model>
```

Claude Code also runs against any chat-completions upstream, and every other
harness can use Anthropic directly:

```sh
setun harness claude --upstream https://openrouter.ai/api/v1/chat/completions \
  --model deepseek/deepseek-v4.1-flash-1017
setun harness pi --upstream anthropic --key-env ANTHROPIC_API_KEY --model <claude-model>
```

Extended thinking is off under Setun, and images are not passed on; see
[docs/harnesses.md](docs/harnesses.md) for the limits.

### Core runtime

Setun's own agent runtime, without a harness:

```sh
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
