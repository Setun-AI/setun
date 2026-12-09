# Persistent scratch integration

The opt-in integrated task/context lifecycle is documented in [memory usage](mem-context.md).
Scratch remains explicit JSON
state; task branches do not snapshot OS files or prove arbitrary task correctness.

Independently implemented Gno-inspired named scratch machines, not a realm framework.
Rhai runs inside an import-free guest WebAssembly module under real Wasmtime;
no host Rhai evaluator. Explicit `state` maps are the sole persisted script memory.

## Trust and persistence boundaries

- Workspace process lock serializes local writers. SQLite FULL/WAL owns immutable
  content-addressed artifacts and append-only events.
- A machine is keyed by session and name, associated with the creating/last frame.
  CLI defaults to a stable `cli` session. Fork makes an independent snapshot.
  Each session event atomically snapshots machine head references; session
  `resume --fork SEQ` restores that checkpoint's scratch heads, not live heads.
- Guest errors, traps and exhausted fuel never change a machine head.
- Successful output is checked, canonicalized and committed with its receipt and
  machine head in one SQLite transaction. A crash before COMMIT has no mutation;
  after COMMIT the receipt/head is durable even if tool completion was interrupted.
  Recovery must not blindly replay an ambiguous invocation.
- Execution artifacts contain actual source, canonical guest request/response,
  pre/post states, module identity and hashes. Only receipt handles registered by
  the trusted executor qualify for verification: arbitrary artifact insertion is
  not an execution.
- `work_verify({execution_handle,spec_id})` resolves that immutable execution;
  model-supplied actual results/claims are prohibited. `sum_list` extracts
  pre-execution `state.values` and actual guest result. Lean checks that concrete
  I/O property, not arbitrary program semantics or the absence of side effects.
- Lean location is trusted host configuration (`--lean-bin`), never a model tool
  argument. Missing Lean, unsupported specs and false statements fail closed.
- Runtime cancellation/deadlines are checked between scratch operations. Fixed
  module compilation and the bounded synchronous Lean call are not preempted by
  cancellation; guest fuel and the checker's own CPU/wall limits remain enforced.
- Accepted certificates bind execution handle and spec and are stored immutably.
  Unrestricted shell remains unrestricted; there is no OS enforcement.

## Acceptance tracer

`tests/scratch_cli.rs` starts with the absent command path (RED), then initializes
values, computes from a separate process, forks, mutates only the branch, attempts
a failing mutation, and verifies original and branch after independent restarts.
Further vertical tests cover immutable-execution verification and model tool flow
once the component contracts land.
