# Task memory: operator and model boundaries

Memory executes in the import-free WASM guest. The host supplies branch-local catalog rows and completeness/count attestations fenced by the memory head. SQLite publishes changed canonical records, event State, execution receipt and cursor/frame together. Dependency and wait fields default to empty and are omitted when empty. Historical receipts retain their original module hashes; replay requires those exact old module bytes, not the current embedded guest.

## Task operations

`setun mem --workspace DIR --session ID --operation JSON` executes the same guest reducer without a provider request or tool recovery. It refuses sessions with pending/inflight tools or ambiguous blocked ownership. Use an existing wasm-mem session ID; a normal `run --policy wasm-mem` creates one.

- `todo {title, children, parent_id}` adds a plan or a child under an explicit parent/current cursor; it does not enter it. IDs remain stable under edits.
- `note {task_id,text,evidence}` appends a task-linked finding, recoverable via recall.
- `update {task_id,title,reason}` renames an unfinished non-active task. The original title and reason remain in immutable history; this is not erasure.
- `reparent {task_id,parent_id,reason}` moves a complete non-active subtree without changing descendant IDs/parents. Rejects missing/cross-branch ancestors, cycles, terminal new parents, other owners and any active descendant. Current cursor/active ancestry is never moved.
- `drop {task_id,reason}` cancels unfinished non-active subtree members; done results stay done. Records `dropped`, not successful completion; reasons remain auditable. Active members reject the whole edit. Done/dropped tasks can be reopened (parent first), which clears the current result and increments the episode; old results remain historical evidence.
- `wait {task_id,reason}` parks a task in `waiting`. The own active cursor can park: one validated lifecycle return archives its episode, releases its owner and leaves it unfinished. No active ancestor/foreign task can be parked. This is an event/reason wait, **not a clock alarm**; even a date string needs explicit `resolve {task_id,reason}` after observing the event.
- `block {task_id,dependencies,reason}` records 1..32 distinct branch-local prerequisites. Rejects missing/cross-branch IDs, self/cycles and dependency paths of depth32. A prerequisite only satisfies the edge in `done`; dropped/parked/pending questions do not satisfy it. `next` skips ineligible tasks; explicit push also validates current dependencies. Completing/answering a prerequisite wakes dependent tasks without completing their actual work. Reopening a prerequisite makes dependent selection ineligible again.
- `ask {parent_id,question}` creates a distinct `question` task record. It is never selected as runnable work. Pending questions hold parent completion, not unrelated ready siblings. `setun mem-answer --workspace DIR --session ID --task-id ID --answer TEXT` is the explicit operator path: answers become done question records plus an audited note, not evidence that unrelated work was performed. Model mem cannot call answer, set approved rules, or wipe.

Calls that enter/return/park (`next`, `push`, `pop`, `wait`, `block`) must be the only model tool call in the response. Native host code coordinates I/O and lifecycle effects, not a second task-transition FSM.

Bounds: 128 guest task/reference rows, 32 ancestor/dependency depth, 64 blocked wake-catalog rows. Oversized closures/edits fail visibly and atomically rather than trusting incomplete catalog data. Full task records are paged with show/recall; root projection includes a bounded parked/question view. Dependency eligibility SQL is a host catalog-selection attestation and is rechecked in the guest. Dependencies on tree ancestors/descendants may create a plan that needs explicit editing; no general workflow/deadlock solver is claimed.

## Workspace user rules

```
setun rule-list --workspace DIR
setun rule-set --workspace DIR --name format --text 'Run formatter before committing.' --expected-revision 0
setun rule-delete --workspace DIR --name format --expected-revision 1
```

Rules are local to this workspace `.setun` store, not shared automatically across Git worktrees. `0` means no prior rule revision; every update/revocation is compare-and-swap and returns exact old/new content and the new revision. Revisions are append-only audit history; deleting disables injection, not historical erasure. List contains current enabled rules in approval order. Rules are loaded afresh for each provider request in **all policies**, including new runs, resumes and forks. They are emitted once as chronological scoped user instructions, below system policy, never copied into nested frames and never sourced from facts or guest metadata. Text cap8192 bytes/rule, aggregate16384 bytes and128 enabled rules; oversize changes roll back visibly and projection admission can still reject a too-small context rather than silently dropping approved instructions.

The model has no authoritative `rule` tool; it may describe/propose a rule as ordinary untrusted data, but only explicit operator invocation approves exact bytes. **This is not a security sandbox against a model granted arbitrary shell access under the same OS user.** That model can invoke the CLI or edit the store. Genuine adversarial authorization needs a separate OS/controller boundary. No role/approval/source-user claim in model JSON grants authority.

## Erasure: explicit whole-managed-store wipe, not selective forgetting

```
setun wipe-managed-store --workspace DIR
# Read the full-scope preview and per-table row counts first.
setun wipe-managed-store --workspace DIR --confirm ALL-MANAGED-DATA
```

The execution intentionally deletes **all** managed data in the workspace: every session/transcript/event snapshot and protected user input, all rules and revisions, all memory branches/forks/tasks/facts and historical versions, normalized catalogs, invocations, episode/evidence chains, checkpoint heads, scratch state/versions/named forks, trusted executions/proof receipts and all artifacts including orphans. All old session resume, checkpoint fork and artifact/execution handles become inaccessible; remaining state is a freshly initialized empty store. No hashes or proof receipts are forged/relabelled. This broad collateral is required because opaque artifacts and historical complete State snapshots duplicate text. There is no targeted `forget` or selective historical rewrite in this release.

Maintenance obtains the same exclusive workspace lock and keeps its inode stable throughout. It refuses unknown managed-directory files, unknown content tables, symlinks, nonregular and hard-linked files. No provider/recovery runs on this CLI route. Before deleting anything it durably writes a **content-free** `wipe-pending` marker, checks WAL checkpoint(TRUNCATE) busy/log/checkpointed results and explicit SQLite close, then removes the complete owned database and sidecars, creates/verifies a fresh empty SQLite database and integrity_check, fsyncs files/directory, verifies sidecars absent/empty and only then clears the marker. Replacing the whole database removes its old free pages; no old managed backup is retained. Stages are not a single atomic physical cleanup transaction. If interrupted/failed, ordinary Store::open refuses the pending marker; rerun the same explicitly confirmed wipe to complete cleanup. Busy external readers cause failure, not success.

**Boundary:** no guarantee for physical SSD/APFS remnants/snapshots, external backups or user copies, workspace source/output files and shell side effects, stdout/stderr/benchmark captures outside `.setun`, bridge logs, remote provider data, encoded/semantic derivations retained outside managed ownership, or other processes already holding memory copies. This is managed-file erasure via complete replacement/unlink, not secure physical overwriting or remote deletion.

## Integrated terminal dialogue

`setun chat --workspace DIR` wraps the real run/resume JSONL CLI in canonical terminal line mode. See [tui.md](tui.md) for `/status`, same-session follow-ups, Ctrl-C cancellation and Ctrl-D exit. It is not a full-screen editor or token-level provider streamer. `run` and `resume` remain JSONL. `drive` is synchronous; continuations happen between completed/cancelled child boundaries through resume, never by interleaving a second Store writer while provider/tool execution is live. The ambiguous-side-effect recovery guards remain authoritative.
