# Setun for other harnesses

`setun codex` is the integration for Codex and is described in
[codex-mode.md](codex-mode.md). `setun harness` connects other coding
harnesses. They run unmodified: Setun starts a daemon on the loopback
interface, and the harness is launched with a private configuration that names
that daemon as its model provider.

```
setun harness list
setun harness <name> --model MODEL [options] [-- harness arguments...]
setun harness <name> --model MODEL --print      # show the launch, run nothing
setun harness status
setun harness stop
```

Example:

```
export OPENROUTER_API_KEY=...
setun harness opencode --model deepseek/deepseek-v4.1-flash-1017 -- run "fix the failing test"
```

## What the harness gets

- **Projection.** The request sent to the provider is rebuilt from the
  conversation on every call, with the same rules as in Codex mode: long tool
  output is previewed, finished work is trimmed, frames hide a parent's
  history from a child task.
- **Masking.** Values listed in `.setun/secrets`, named with `--secret-env`,
  or matching a known key format are swapped for short tags before the
  request leaves the machine, and restored in the answer.
- **Guard.** Each tool call in the model's answer is checked before the
  harness receives it. A blocked call is not passed on: the model is told why
  and asked again. After three blocked attempts the harness receives the
  reason as text.
- **Frame tools.** `push_frame`, `return_frame` and `inspect_evidence` are
  offered over MCP at `/mcp` where the harness supports HTTP MCP servers.
- **Automatic frames.** Where the harness offers the frame tools, the daemon
  opens a frame for every user turn itself: its first reply in a turn is its
  own `push_frame` call, made without calling the provider. A frame that grows
  past `--frame-bytes` (default: half of `--context-bytes`) is asked to hand
  over, and the daemon opens the next one, which sees the earlier frames as
  their summaries. `--no-auto-frames` leaves the choice to the model.

The upstream is any chat-completions endpoint (`--upstream URL`, default
OpenRouter), or `--upstream anthropic` for Anthropic's Messages API. The
provider key is read by the daemon from `--key-env` or `--key-file`; the
harness itself is given a dummy key.

## Claude Code and Anthropic

`setun harness claude` needs no key and no `--model`. Claude Code is started
with its own configuration and login, and with `ANTHROPIC_BASE_URL` naming the
daemon. For each request the daemon projects the conversation, sends it to
`api.anthropic.com` with the credentials and headers Claude Code attached, and
returns the answer as a Messages event stream. Those credentials are held only
for the call: they are not logged and not stored. The system prompt and the
tool definitions go upstream as Claude Code wrote them, cache markers
included, unless masking had to change them.

`--upstream anthropic --key-env NAME` uses an Anthropic API key held by the
daemon instead, for Claude Code or any other harness. `--upstream URL` with a
chat-completions endpoint runs Claude Code on any other model; `--model` is
then required.

Whether a subscription login may be used through a local gateway is a matter
of Anthropic's terms for your plan; check them before relying on this.

## Supported harnesses

| Name | Harness | How it is connected | Tested |
|---|---|---|---|
| `claude` | Claude Code 2.1 | `ANTHROPIC_BASE_URL`; the daemon serves the Messages API; `--mcp-config` and `--settings` for the frame tools | real session, with its own login |
| `opencode` | OpenCode | `OPENCODE_CONFIG` with an OpenAI-compatible provider | real session |
| `gemini` | Gemini CLI | `GEMINI_CLI_HOME`, `GOOGLE_GEMINI_BASE_URL`; the daemon serves the Gemini API | real session |
| `vibe` | Mistral Vibe | `VIBE_HOME` with a generic OpenAI-style provider | real session |
| `openclaw` | OpenClaw | private home, state directory and `openclaw.json` | real session |
| `hermes` | Hermes Agent | `HERMES_HOME` with a custom provider | real session |
| `kilo` | Kilo Code CLI 7.8 | `KILO_CONFIG` (same format as OpenCode) | real session, in a container |
| `copilot` | GitHub Copilot CLI 1.0 | `COPILOT_PROVIDERS_CONFIG` (BYOK) and `--additional-mcp-config` | real session, in a container |
| `pi` | Pi 1.8 | `PI_CODING_AGENT_DIR` with `models.json` and `mcp.json` | real session, in a container |
| `cursor` | Cursor CLI (unified `grok` 2.0) | `GROK_HOME` with a custom model in `config.toml` | real session, in a container |

A "real session" is one small task (fix a one-line bug, run a check) completed
by the harness with every model call recorded by the Setun daemon. `--print`
shows exactly what would be written and run.

Every configuration file is written under
`<workspace>/.setun/harness/<name>/`. The harness's own configuration is not
read or changed; Claude Code reads its own as usual.

## Limits

- Claude Code: extended thinking is not requested, because the thinking blocks
  of earlier turns do not survive projection and the API requires them.
  Images and documents in the conversation are replaced by a marker. Notes
  Claude Code inserts between turns (environment, MCP server instructions)
  are attached to the message before them. Its side requests, such as titles,
  pass through the daemon as conversations of their own. A rate-limit answer
  from Anthropic is returned at once and not retried.
- The Cursor desktop editor cannot be connected: it sends model requests
  through the vendor's servers, which cannot reach a loopback daemon. The
  older `cursor-agent` installed from cursor.com has no custom-model option
  either; the `cursor` adapter needs the unified `grok` binary.
- The guard acts on the model's answer. A harness that runs something the
  model did not ask for through a tool call is outside it.
- Tool names differ between harnesses. A shell tool is recognised by its
  `command` argument; tools the guard does not know are treated as possibly
  leaving the machine, so they keep tags instead of real values.
- A harness that sends no session header is keyed by the first user message
  of the conversation. Two conversations that start with the same message in
  the same workspace share one Setun session.
- With a private home directory (Pi, Vibe, Hermes, OpenClaw, Gemini CLI; not
  Claude Code, which keeps its own) the
  harness does not see the user's own settings, logins or extensions.
- Hermes may use other provider keys it finds in the environment for
  auxiliary calls; those calls do not pass through Setun.
- One Setun daemon serves a workspace at a time: stop `setun codex` before
  starting `setun harness` there, and the reverse.
- Responses are delivered to the harness in one piece when the provider has
  finished, not token by token.
