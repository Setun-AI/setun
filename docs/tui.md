# Terminal UI

`setun chat --workspace DIR [--task TEXT] [provider and budget options]`
`setun chat --workspace DIR --session ID`

A Codex-style inline terminal UI: raw-mode composer at the bottom, history cells
flowing into the terminal's native scrollback (no alternate screen), an animated
status line while a turn runs, and a `/` command popup. It is a pure view: every turn
is the public `run` / `resume --instruction` JSONL child process, so frames, WASM
scratch, persistence and cumulative budgets are the Setun runtime's, unchanged.
No new dependencies (termios through `libc`).

Keys: Enter send · Ctrl-J (or Shift/Alt-Enter) newline · Up/Down history ·
Ctrl-A/E/U/K/W editing · Tab completes a command · Esc or Ctrl-C interrupts the
running turn (durable cancellation boundary, not rollback) · Ctrl-C twice or Ctrl-D
on an empty prompt exits. Messages sent while a turn runs are queued.

Commands:

| Command | Effect |
| --- | --- |
| `/status` | session, model, policy, usage against ceilings, frame count |
| `/frames` | flat list of the session's recoverable frames |
| `/tree [TASK_ID]` | memory task tree (`wasm-mem`, via `mem show`) or the frame tree |
| `/push TASK_ID` | manually load a task frame into context (`mem push`) |
| `/pop RESULT` | manually close and clean up the current task frame (`mem pop`) |
| `/trim [KEEP]` | archive all but the newest KEEP (default 1) finished rounds of the active frame out of the context (`setun trim`) |
| `/autotrim` | toggle running that trim after every turn |
| `/logs` | path and tail of the local debug log |
| `/mem JSON` | any raw operator memory operation |
| `/wasm` | persistent WASM scratch machines of the session |
| `/resume` | continue without a new message |
| `/new` | next message opens a fresh session |
| `/quit` | exit |

`/push`, `/pop` and `/mem` use the operator `setun mem` CLI: they need a
`--policy wasm-mem` session that is not mid-turn or ambiguous.

Unlike the earlier line mode, tool cells show sanitised argument summaries and
clipped output (shell command and output, WASM script and result, frame task and
return summary). Control characters are stripped from all model and tool text.
Provider keys are never read or shown. Assistant text appears when the provider
response is committed; there is no token streaming.

## Local debug log

`setun chat` appends JSON lines to `~/.setun/logs/debug.jsonl` (owner-only, outside
the workspace and the managed store, so `wipe-managed-store` does not erase it;
override the path with `SETUN_DEBUG_LOG`, or set it for plain `run`/`resume` too).
Records: UI start, every submitted line, each turn's runtime argv, an index of
runtime events by `seq` with any error text, turn exit code and full stderr, manual
command calls and failures, provider latency/finish reason/usage per request, and
provider HTTP error status with the remote body (capped at 16 KiB). That body is
kept out of events and model context; it exists only in this log. Provider keys are
never logged. `/logs` shows the path and the latest records. Full request, response
and tool payloads remain in the store (`inspect --events`, `inspect --artifact`).

Tests: `cargo test --release --test tui --test tui_cli -- --test-threads=1`
(real PTY against the deterministic fixture provider; not model-quality evidence).
