# Setun core runtime

Setun is a working Unix Rust CLI agent runtime with durable frames, evidence recovery,
and an OpenAI-compatible chat-completions tool loop. It emits JSON events as execution
progresses. It is an independently implemented prototype, not a gnosh port or a claim
of compatibility. See [attribution](../ATTRIBUTION.md).

## Build and try it

Requirements: Rust 1.95+, system SQLite development library (`libsqlite3`, available
through the macOS SDK; `libsqlite3-dev` on Debian/Ubuntu). Python 3 is required only
for scripted fixtures and integration tests. Supported targets: macOS and Linux.

```sh
cargo build --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
mkdir -p target/demo
cargo run -- run --workspace target/demo --task fixture-root \
  --endpoint fixture://scripted --model deterministic-fixture --tokens 1000000
python3 fixtures/reproduce.py
```

`fixture://scripted` is an explicitly selected **deterministic test fixture**, not a
model. It exchanges HTTP-framed JSON over subprocess pipes, allowing offline testing
without permission to bind a network port. The fixture writes a finding in a child,
returns evidence handles and an unresolved question, then recovers the archived child.
It uses exactly the same runtime, persistence, projection, and tool executor as HTTP
model runs. Its decisions and answers are scripted. Never treat its output as model
quality evidence.

This implementation was built using cached crates. Final host verification passed all
14 integration tests, including the localhost TCP provider test, plus strict Clippy
and formatting checks. The build-agent sandbox denied TCP binding, so that test is
ignored by default; enable it explicitly when running on the host:

```sh
cargo test --test runtime tcp_http_provider_path -- --ignored
# Or start a standalone TCP fixture and use the endpoint it prints:
python3 fixtures/provider.py --port 8765
# In another terminal:
./target/debug/setun run --workspace target/demo --task fixture-root \
  --endpoint http://127.0.0.1:8765/v1/chat/completions \
  --model deterministic-fixture --tokens 1000000
```

### Real provider

Use a provider's full chat-completions endpoint and a model that supports function
tool calls. Configure the named environment variable using your normal secret manager;
do not put its value into a task or command argument.

```sh
./target/debug/setun run --workspace /absolute/path/to/workspace \
  --endpoint https://your-provider.example/v1/chat/completions \
  --model your-tool-capable-model --key-env MY_PROVIDER_API_KEY \
  --task 'Read the project files and write a short findings.txt.' \
  --turns 32 --tools 64 --tokens 100000 --seconds 300
```

The network path uses `ureq` with TLS verification, no redirects, a 120-second request
timeout, a 2 MiB response limit, and no implicit retries. The key is read only by the
network provider and is never included in persisted configuration, prompts, or error
messages. Error bodies are suppressed. Use HTTPS for remote providers. A provider can
still process/bill a request after local cancellation. This environment did **not**
validate a live model or remote TLS end-to-end. The real HTTP path passed a localhost
TCP integration test with a deterministic scripted provider; this verifies transport
and tool orchestration, not model quality or compatibility with every provider.

The CLI streams **runtime JSONL events**, not model token deltas. Provider requests use
`stream: false`, `max_tokens: 1024`, `messages`, and function `tools`. Compatibility is
limited to that chat-completions subset; model-specific parameters and SSE are absent.

### Continue, fork, inspect

Copy the session ID from `session_started`. Every event sequence is a logical
checkpoint. Budget ceilings are cumulative and persisted; resume can raise them.

```sh
./target/debug/setun resume --workspace target/demo --session SESSION_ID \
  --instruction 'Continue from saved findings.' --turns 64 --tokens 200000
./target/debug/setun inspect --workspace target/demo --session SESSION_ID --events
./target/debug/setun inspect --workspace target/demo --session SESSION_ID --frame FRAME_ID
./target/debug/setun inspect --workspace target/demo --artifact SHA256_HANDLE
./target/debug/setun resume --workspace target/demo --session SESSION_ID --fork EVENT_SEQ \
  --instruction 'Explore another approach.'
./target/debug/setun doctor --workspace target/demo
```

Resume appends a continuation, preserving the canonical record. Unstarted pending
calls are closed as cancelled if a new instruction supersedes them. Without a new
instruction, pending calls continue. Completed sessions remain inert unless an explicit
`--instruction` requests a continuation; root return and completion are one durable
checkpoint, preventing an extra model request after a crash at that boundary.
Fork creates a new session from an exact checkpoint with provenance. It **does not
rewind the filesystem**, undo shell effects, or isolate a copy of the workspace.
Archived child frames are inspected by ID; session continuation resumes the active
frame, not an independently reopened archived child.

## Persistent WASM scratch and work verification

Rhai (JS-like, **not JavaScript**) runs inside the committed WebAssembly interpreter
on real Wasmtime. There is no host-language evaluator or Gno compatibility layer.
Explicit `state` maps persist; ordinary local variables do not. No realms or swarms.

```sh
mkdir -p target/scratch-demo
./target/debug/setun wasm-run --workspace target/scratch-demo --name numbers \
  --code 'state.values = [1, 2, 3]; 0'
./target/debug/setun wasm-run --workspace target/scratch-demo --name numbers \
  --code 'let total = 0; for n in state.values { total += n; } total' \
  --verify-spec sum_list.v1 --lean-bin /trusted/path/to/lean
./target/debug/setun wasm-list --workspace target/scratch-demo
./target/debug/setun wasm-fork --workspace target/scratch-demo --name numbers --to branch
./target/debug/setun work-verify --workspace target/scratch-demo \
  --execution-handle EXECUTION_HASH --spec-id sum_list.v1 --lean-bin /trusted/path/to/lean
./target/debug/setun inspect --workspace target/scratch-demo --artifact VERIFICATION_HASH
```

Each CLI invocation may be a new process. The default CLI namespace is `cli`;
`--session ID` selects another namespace. Model tools are `wasm_run`, `wasm_list`,
`wasm_fork`, and `work_verify`, scoped to the active session and associated frame.
`wasm_run({code,name?,fuel?,reset?,verify_spec?})` defaults to `scratch`. Successful
calls return an immutable `execution_handle`; unverified calls say `verified:false`.
`name`, `fuel` and `verify_spec` also accept JSON `null` for their default/no-proof
semantics. Nullable option fields preserve initialization choices on Responses
providers that normalize all tool properties to required. Initialize with
`verify_spec:null` (or omit it); request `sum_list.v1` only on the later computation.
`reset:true` supplies an empty map but only replaces old state on accepted success.
Forks are independent JSON-state snapshots, not resumed Wasm heaps. Session
`resume --fork SEQ` restores scratch heads at that checkpoint; filesystem effects
are still not rolled back.

Optional `verify_spec:"sum_list.v1"` runs Lean **before committing** the machine
head and accepted execution receipt. It extracts natural numbers from actual
pre-execution `state.values` and the actual guest result; neither an expected
result nor a caller-supplied claim is accepted. The supported property is the exact
concrete sum, not a proof of arbitrary program semantics. Bounds: at most 128
values, each at most 1,000,000, and result at most 128,000,000. Initializing values
and computing in separate calls demonstrates the intended work path.

Lean 4.34.1 is required for verification. Select its trusted binary with host-only
`--lean-bin` (also on `run`/`resume`) or `SETUN_LEAN_BIN`. Without an override the
component uses the elan toolchain at
`~/.elan/toolchains/leanprover--lean4---v4.34.1/bin/lean` and fails closed if absent. Model tools
cannot select the checker path. Certificates contain checker/template/proof hashes,
no-axiom audit and execution/spec binding, and are stored as immutable artifacts.
`work_verify({execution_handle,spec_id})` resolves a registered execution from SQLite
itself; a generic forged artifact is not an execution. Unsupported specs, false
actual results, missing Lean or checker failure reject; requested verification,
guest errors and fuel traps leave the named machine unchanged. Retrospective
verification does not retroactively undo an earlier unverified call.

Host policy fixes 64 MiB memory and at most 100 million fuel per eval. Code/state
caps are 256/512 KiB, with exact 1 MiB input and 4 MiB output caps; oversized poststate
is rejected before commit so the next call remains usable. Model result/stdout
previews are bounded; full actual payloads remain in the execution artifact.
Compilation is cached per process but is outside execution fuel/memory limits.
Production selects a fixed trusted interpreter module; arbitrary model-supplied
Wasm modules are not exposed. There is no OS enforcement over unrestricted shell
or ordinary file writes and no verified-final-artifact promotion gate in this version.

Details: [language/ABI](scratch-language.md), [trust and crash boundaries](scratch-design.md),
[host contract](wasm-frames.md).

## Opt-in WASM task memory and context folding

Use `--policy wasm-mem` to let the import-free guest's persistent task lifecycle
control context entry/return. `mem todo/next/push/think/fact/pop/show/recall` operate
over version-fenced canonical records, not a second native TODO tree. Current user
requests and updates retain user roles and chronology; completed work leaves the
working view behind bounded, scoped evidence pages. Ordinary long-running tasks
also archive complete old tool rounds without waiting for a task pop.

`--context-bytes` bounds serialized UTF-8 requests, not exact tokenizer tokens.
Clean stop boundaries release eligible task ownership without declaring completion;
checkpoint forks isolate memory and authorize evidence at the actual checkpoint,
not the latest shared branch. Files and shell effects are **not rolled back**.
Declared `sum_list.v1` completion requirements check task-bound actual execution
inputs/results with Lean, not arbitrary user-goal correctness. Other completed
results remain explicitly model claims with evidence references.

See [usage and limits](mem-context.md)
and [protocol/host trust](mem-protocol.md). The other policies remain available.

## Architecture and recovery

* `model.rs`: serializable configuration, budgets, frames, pending operations and state.
* `runtime.rs`: provider/tool loop, projections, continuations, frame transitions and
  recovery. Children have persistent parent IDs and a return call ID. Returns carry a
  bounded summary, evidence hashes, unresolved questions, frame ID and archive hash.
* `store.rs` / `db.rs`: SQLite append-only events and SHA256-addressed immutable blobs.
  Each event atomically stores its full recovery checkpoint. SQLite triggers reject
  updates/deletes. WAL and `synchronous=FULL` are enabled; an exclusive workspace
  process lock prevents competing executors. The small SQLite FFI wrapper uses quoted
  text and hex blobs, checks return codes, and owns the database lifetime.
* `provider.rs`: validated OpenAI-compatible response batches and tool schemas; HTTP
  and explicitly labelled fixture transports. Duplicate call IDs and malformed
  response envelopes are rejected before any tool executes. Bad individual tool
  arguments produce error results for the model.
* `workspace.rs`: canonical path preflight, descriptor-relative no-follow file
  operations, atomic replacement, bounded reads/writes, optional shell process group.
* `control.rs`: cancellation, deadlines and random identifiers. `main.rs`: strict CLI.

Canonical history is separate from the provider projection. Frame messages and events
are retained, including archived evidence. Before **each** HTTP request, Setun stores
the exact JSON body bytes as an artifact and commits their SHA256 in `provider_request`.
Authorization headers are excluded. Parsed provider responses are separate artifacts;
they are not claimed to preserve raw response whitespace or headers.

The `recoverable-frames` projection contains the active frame and compact child
returns. The `plain-loop` projection retains the chronological conversation across
frame boundaries, closing control calls and adding explicit child/parent transition
messages. Both policies execute the same tools and frame lifecycle. Neither deletes
canonical evidence. The baseline is a retained-history projection, not a different
implementation with fewer recovery guarantees.

A tool call is removed from the pending queue and committed as `tool_started` **before**
execution. Completion and its tool result are another atomic checkpoint. A crash
between them leaves `inflight`; recovery records `tool_ambiguous` and a tool result
explaining that effects may already have occurred. It never automatically replays that
call. Inspect actual effects before directing another attempt. Frame push/return
transitions are atomic. Final assistant responses carry a persisted pending-return
flag, so restart can finish the return without another model request. Interrupted
provider requests retain their budget reservation and are explicitly recorded on
recovery; their response and remote billing may be unknown.

Artifact creation can precede the event referencing it, leaving harmless unreferenced
blobs after a crash. There is no garbage collector. Full snapshots trade disk space
for straightforward recovery; long sessions can grow substantially. `doctor` verifies
SQLite integrity and every blob hash. This is not a cryptographically authenticated
log: a local database owner can bypass triggers or replace the database.

### Budgets and cancellation

Turns and tool attempts are counted before execution, including failures. Token budget
uses conservative **request UTF-8 bytes plus 1024 reserved output tokens per request**,
not a tokenizer-specific estimate. Provider-reported total usage is a separate counter.
This is an admission budget, not an enforceable provider billing ceiling. A provider
that ignores `max_tokens` can exceed its reservation. The runtime limits response
bytes regardless. Shell output caps are 64 KiB per stream; file content is capped at
64 KiB; model evidence inspection is capped at 256 KiB; frame count is capped at 128.

Time covers active invocation duration across normal resumes. Following an unclean
exit, elapsed time is conservatively charged through restart, including downtime
since the last running checkpoint. Increase `--seconds` on resume when appropriate.
Wall-clock changes can affect that crash-time estimate. Ctrl-C/SIGTERM are polled
between operations and during provider/shell waits; stop state is persisted. Tiny
synchronous filesystem/database operations are not preempted. SIGKILL/power loss is
handled on the next resume. Cancellation cannot undo an already completed side effect.

## Threat model

File tools require an explicit workspace, reject absolute paths, `..`, `.git` and
`.setun`, canonicalize paths, and walk directory descriptors using `O_NOFOLLOW`.
All symlinks in accessed paths are refused (a stricter rule than allowing internal
symlinks); writes atomically replace a file using a temporary sibling and fsync.
Existing parents are required. Reads accept regular UTF-8 files only. This protects
against model-selected traversal and symlink escapes, not hostile concurrent host
processes moving directory trees, pre-existing hardlinks, mount changes, or a compromised
OS. Keep the workspace and runtime database under trusted local control. Files inside
the workspace are eligible for model disclosure; do not put secrets there.

Shell is off by default. `--enable-shell` prints an honest **NO OS SANDBOX** warning.
It starts `/bin/sh` in the workspace, clears inherited environment variables, supplies
a minimal PATH, caps output, and kills its process group at a 10-second timeout or
cancellation. This is **not filesystem or network confinement**. Shell programs can
read/write anywhere permitted to the host account, use the network, or detach from
the process group. SIGKILL of Setun can leave child processes running; recovery reports
uncertainty rather than claiming they were stopped. Use shell only with trusted tasks
and host-level isolation supplied separately. Shell authorization persists on resume.

Provider content and recovered evidence are untrusted; prompt injection is not solved.
The runtime does not execute tool output as instructions on its own, but a model can
choose further tools based on that output. No network allowlist or OS sandbox is provided.

## Benchmark and reproducible evidence

```sh
./target/debug/setun benchmark --workspace target/demo --task fixture-root \
  --endpoint fixture://scripted --model deterministic-fixture --tokens 1000000 \
  --label DETERMINISTIC-PIPE-HTTP-FIXTURE
python3 fixtures/reproduce.py
```

Benchmark creates two new empty subdirectories under the workspace and uses the same
provider configuration, task, budgets and runtime for each policy. It reports status,
turn/tool counts, charged/reported tokens, cumulative prompt bytes and elapsed time.
It does not copy project files, grade answers, repeat trials, randomize order, or infer
wins. For a real workload, arrange inputs explicitly; a task referring to files from
the parent workspace will not see them. Results depend on provider behavior.

Reproduction regenerates
JSONL for run, child inspection, exact prompt inspection, doctor, continuation, fork
and both benchmark policies. IDs, paths, hashes and timings vary between runs.
**There is no real-model performance or quality claim.**

## Deliberate omissions

No Wasmtime computation tool, swarm, Lean integration, UI, cache scheduling, MCP,
provider streaming, distributed execution, workspace snapshot/rollback, automatic
retry of side effects, database migrations, or hostile multi-user filesystem defense.
The runtime uses `ureq`, system SQLite FFI, and a small strict CLI parser. It is
synchronous with bounded network-worker waits. Network cancellation can leave its
worker alive for the request timeout (up to 120 seconds) in a long-lived library host.
This is a substantial executable vertical slice, not a production hardening claim.
