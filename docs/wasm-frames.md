# WASM scratch host and persistence

The opt-in integrated task/context lifecycle is documented in [memory usage](mem-context.md).
Scratch remains explicit JSON
state; task branches do not snapshot OS files or prove arbitrary task correctness.

The integrated path is the fixed Rhai guest's JSON ABI, documented in
[`crates/setun-wasm/API.md`](../crates/setun-wasm/API.md) and
[`crates/setun-guest/ABI.md`](../crates/setun-guest/ABI.md).

The native component uses real Wasmtime with zero imports/WASI. An engine and
compiled guest are retained per Setun Runtime. Each call gets a fresh store and
instance: at most 64 MiB memory, one memory/table, 65,536 table elements and
100,000,000 fuel. Requested fuel cannot exceed that host ceiling. Input/output
caps are 1 MiB/4 MiB. The guest exports `memory`, `alloc(i32)->i32`, and
`run(i32,i32)->i64`; the returned output pointer occupies the high 32 bits and byte
length the low 32 bits.

Persistence is **explicit JSON state**, not resumed Wasm heaps, hidden globals,
tables, stack frames, or arbitrary-module VM snapshots. The root runtime supplies
`{script,state}`, checks `{ok,state,result,stdout}`, and commits only successful,
within-bound state. Named forks share immutable state artifacts until independent
new evaluations append versions. Restart reconstructs state from SQLite. Session
checkpoint forks restore the machine heads captured at that event.

The ancillary integer `step(i32)->i32` API captures memory bytes but is **not a
resumable arbitrary-module snapshot implementation** and is not used by scratch.
No claims of mutable-global capture, hidden-global rejection, or memory-image
restart are made. Arc-backed snapshots are not OS copy-on-write.

Host receipts bind exact module/input/raw-output bytes and consumed fuel. Module
source size is capped at 8 MiB. Compilation/JIT CPU time and native compiler memory
are outside guest execution fuel and linear-memory limits; this is not a bounded
compiler sandbox for arbitrary hostile modules. Production scratch selects the
fixed trusted interpreter and never exposes model-selected modules.

Root receipts additionally retain source, canonical prestate/input/output/poststate and
hashes, session/frame/name, previous execution and reset policy. These evidence
bindings are not correctness proofs. Optional Lean checking covers only the
supported concrete I/O property; see [scratch design](scratch-design.md).
