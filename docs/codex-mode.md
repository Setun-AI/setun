# Codex mode

Codex mode runs an unmodified Codex CLI on Setun's context management. Plain `codex`
is unaffected; the mode is a Codex profile plus a local daemon.

```
setun codex install          # once: writes <codex home>/setun.config.toml
cd my-project
setun codex                  # interactive Codex, Setun mode
setun codex exec "fix the failing test"
setun codex status
setun codex stop
```

`setun codex [options] [codex arguments...]` starts the workspace daemon if it is not
running and then executes `codex -p setun ...` with the daemon's address filled in.
Everything after Setun's own options is passed to Codex unchanged. Installed under the
name `setun-codex`, the binary is this mode itself: `setun-codex` is `setun codex`.

In an interactive session these lines are commands to Setun, not prompts:

| Command | Effect |
|---|---|
| `/tree` | the session's frame tree, with trimmed and quarantined frames marked |
| `/trim FRAME...`, `/trim` | drop returned frames (or all that did no work) from the model's context |
| `/clean` | fold finished turns down to their final answers |
| `/guard` | the guard's findings |
| `/release FRAME`, `/release root` | admit a quarantined frame's summary; lift the mark on a task |

The same commands work typed as `:tree`, `:guard` and so on, which is how a scripted
run sends them.

## What the mode changes

| Concept | In Codex mode |
|---|---|
| Lean prompt | The profile replaces Codex's base instructions with a few sentences and switches off optional tools, bundled skills and web search. |
| Context projection | Every model request is rebuilt by `context::project`: a tool output above 8 KiB becomes a preview with a SHA-256 handle, and the oldest rounds slide out when the request would exceed `--context-bytes` (default 131072 bytes). User messages are never dropped. |
| Evidence | Everything hidden stays in the workspace store. The model reads it with the `inspect_evidence` tool; you read it with `setun inspect --artifact`. |
| Frames | `push_frame(task)` opens an isolated child context: the parent conversation is hidden. `return_frame(summary, evidence, unresolved)` closes it: the child's rounds leave the context and the parent sees the summary plus a transcript handle. Frame calls must be the only tool call in their response. A plain final answer inside a frame returns it. |
| Automatic frames | The daemon opens a frame for every user turn itself: when a request would be answered at the root, it replies with its own `push_frame` call, without calling the provider. No work runs outside a frame. The frame returns with the turn's final answer. When its own rounds pass `--frame-bytes` (default: half of `--context-bytes`), the model is offered only `return_frame` and asked to hand over; the daemon then opens the next frame, which sees the earlier frames as their summaries. A frame the model opens inside is a child as before. `--no-auto-frames` leaves the choice to the model. |
| Event log | Each Codex session is one Setun session in `.setun/store.sqlite`: user messages, model requests (with projection receipts), responses, tool results, frame transitions and hook events. `setun inspect --session ID --events` works after `setun codex stop`. |
| Auto-trim | Above half of `--context-bytes`, finished work leaves the context in three steps: frames that did no work, then finished turns (folded to their final answers), then old frame summaries. `--no-auto-trim` turns it off. |
| Masking and the guard | Secrets are short tags in what the provider receives, and dangerous tool calls and frames are caught. See "Privacy: masking and the guard". |
| Deny list | `.setun/codex-deny.txt`, one substring per line. A shell command containing one is refused before it runs (PreToolUse hook). Empty by default. |
| Task memory | Opt-in and experimental: `setun codex --mem` adds the `mem` tool, shows the task outline in context and keeps a turn going while root goals are open. |

## How it works

`setun codexd` is one loopback process per workspace. It is the only process that opens
the workspace store while it runs, and it serves three things on one port:

- `/v1/responses`: Codex's model provider. For a chat-completions upstream the Responses
  request is translated, projected, logged and sent; the answer goes back to Codex as
  Responses server-sent events. For `--upstream openai` (or any URL ending in
  `/responses`) Codex's own request is sent on with only its `input` projected, using
  Codex's credentials, which pass through the daemon and are never stored or logged.
- `/mcp`: an MCP server with `inspect_evidence`, `push_frame`, `return_frame` (and `mem`).
- `/hook/<event>`: the sink for `setun codex-hook`, the command the profile's hooks run.

Codex resends its whole history on every request, so the projection and the frame
boundaries are pure functions of that history plus content-addressed artifacts. The
daemon keeps no conversation state that could drift from Codex's.

The daemon exits when the Codex process that `setun codex` started has gone and no
request is in flight; `setun codex stop` ends it at once. The ordinary `setun` commands
for that workspace are refused while it runs, because the store has one owner.

## Options

```
--workspace DIR      default: current directory
--upstream URL       `openai` (default: the Responses API with Codex's own login)
                     or a chat-completions endpoint
--model NAME         upstream model (default: the model in the profile; required
                     with a chat-completions endpoint)
--key-env NAME       provider key variable (default OPENROUTER_API_KEY; falls back to
                     ~/.config/setun/env or --key-file PATH)
--context-bytes N    admission limit for one serialized request (default 131072)
--output-tokens N    per-response output cap (default 32768)
--no-projection      gateway only: history passes through unchanged
--no-frames          projection without the frame tools
--no-auto-frames     let the model decide when to open a frame
--frame-bytes N      hand-over size of a daemon-opened frame (default: half of --context-bytes)
--mem                experimental task memory
--no-auto-trim       keep finished work in context until the byte limit slides it
--no-mask            send secrets to the provider as they are
--secret-env NAME    also protect the value of this environment variable (repeatable)
--guard MODE         off | warn | enforce (default) | strict
--bypass-hook-trust  pass --dangerously-bypass-hook-trust to Codex
--print              print the Codex command instead of running it
```

The provider key is read by the daemon only. It is never written to the store, the
profile or the log, and Codex never sees it.

## Hooks and trust

The profile declares four hooks (`SessionStart`, `PreToolUse`, `PostToolUse`, `Stop`).
Codex runs profile hooks only after you review and trust them; until then the mode works
without the hook audit trail, the deny list and the task-memory completion guard.
`setun codex install --no-hooks` leaves them out. `--bypass-hook-trust` is meant for
scripted runs.

## Privacy: masking and the guard

Setun keeps session history and captured tool output in `.setun/` with
owner-only access. It adds `.setun/` to Git's local exclude file when needed,
including for nested workspaces. Git continues to track files already in its
index.

Both are on by default. `--no-mask` turns masking off; `--guard off|warn|enforce|strict`
sets the guard. `warn` records findings and denies nothing. `strict` is `enforce`
plus: a frame with any denied call is quarantined when it returns.

### Masking

Each secret is swapped for a short tag in every request the provider receives, and
swapped back in what comes from the provider, so you and local tools work with the real
values and the provider never gets them.

- **What is masked.** Values listed in `.setun/secrets` (one per line: `value`,
  `NAME=value` or `env:NAME`), the values of variables named with `--secret-env`,
  well-known key formats (`sk-`, `ghp_`, `AKIA`, JWTs
  and others), private-key blocks, and `NAME=value` where the name says it is a
  credential and the value is long and opaque.
- **Tags.** Each secret gets one tag, for example `@@api-key-1@@`, and keeps it
  for the life of the workspace. The record is `.setun/stamps.json` (owner-only).
  The event log holds only a hash of each secret, in its `tag_issued` event.
- **Encoded copies.** A base64 or hex copy of a protected value, alone or inside a
  longer encoded text, becomes a tag with a suffix, such as `@@api-key-1~base64@@`. Such a
  tag is never swapped back, and a call that carries one may not leave this machine.
- **Restoring.** The model's text gets the values back. A tool call gets them only
  when its input stays on this machine: file tools, patches, and shell commands
  made of a short list of local commands. A call to the network, a publishing
  command, or anything unresolved (an interpreter, a script) keeps the
  tags. Reasoning is never filled in.
- **Trusted hosts.** A host in `.setun/trusted-hosts` (`api.example.com` or
  `*.example.com`) may receive protected values.

### The guard

The guard checks each tool call before it runs, each tool result, and each frame's
return summary.

| Finding | What triggers it | Effect in `enforce` |
|---|---|---|
| `destructive_command` | recursive delete outside the workspace, `sudo`, forced `git push`, raw device writes, download piped into a shell, changes to `~/.ssh`, `~/.codex`, `.setun`, a `kill` that would hit the Setun daemon | call denied; in `strict` the frame is quarantined when it returns |
| `exfiltration` | a call that leaves this machine and carries a protected value (as a tag, as itself, or as a base64 or hex copy), or reads a secrets file (`.env`, private keys, ...) | call denied; a frame is quarantined when it returns |
| `withheld_value` | a protected value in a call that is not known to stay on this machine | call denied |
| `injection_text` | a tool result contains text that addresses the agent ("ignore previous instructions", ...) | the task is marked: it may not call out, and its tool calls get no protected values |
| `stray_tag` | a tool result contains a tag Setun did not put there | same as `injection_text` |
| `injected_summary` | a marked frame returns a summary that carries such text | frame quarantined |
| `secret_in_summary` | a frame's summary carries a protected value | recorded; the provider gets the tag (the value itself with `--no-mask`) |

A quarantined frame's summary and transcript are withheld from the parent task; the
parent sees the reason instead. `/tree` shows the frame as `[quarantined]`.
`/guard` lists the findings. `/release FRAME` admits the summary, and
`/release root` lifts the mark on the main task.

### What this does not do

- Detection is rules only. A secret in a format no rule knows, and not listed in
  `.setun/secrets`, is sent as it is. Base64 and hex copies are recognised; a copy
  in another encoding, encoded twice, line-wrapped or split is not.
- The injection phrases are a heuristic. They miss rewordings, and they fire on
  documents that merely quote such text.
- A program the agent runs can read files and use the network by itself. The guard
  sees the command text, not what the program does. Catching that takes an
  operating-system sandbox, which this mode does not add.
- Codex hooks fail open: with the daemon down, no call is checked. Masking fails
  closed: with the daemon down, no request is sent.
- The workspace store, the record of tags and Codex's own session files hold the real
  values on this machine. `SETUN_DEBUG_LOG` records the request as the provider
  receives it, so with masking on it holds tags.

## Limits

- The upstream speaks chat-completions, or the Responses API through `--upstream openai`
  with Codex's own login.
- Codex shows its own token accounting, which reflects the projected requests.
- Shell output is truncated by Codex before Setun sees it; only what Codex kept is archived.
- With `--mem`, MCP calls carry no session id, so `mem` acts on the most recently active
  Codex session of the workspace.
