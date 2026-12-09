# WASM-backed context memory (opt-in)

Select `--policy wasm-mem` on `setun run`. Existing `recoverable-frames` and
`plain-loop` policies are unchanged. This is single-writer workspace memory, not a
swarm scheduler, semantic search service or arbitrary Wasm continuation engine.

```sh
setun run --workspace /absolute/workspace --policy wasm-mem \
  --endpoint fixture://scripted --model deterministic-fixture \
  --task fixture-mem-root --tokens 1000000 --turns 24 --context-bytes 131072
```

The fixture is scripted, not evidence of model reasoning quality. Real-model
comparisons and rollout decisions are separate experiments; this feature remains
opt-in. See the [wire contract](mem-protocol.md).

## One task tree, one lifecycle

`mem` accepts `{operation:{op:...},required_work:null}`. `todo` creates an open plan
and optional immediate children without entering. `next` enters the first eligible
immediate child; `push` enters a known eligible ID. Enter containers before their
children. The actual bounded child outline and global child counts are visible,
so continuing a plan does not require guessing IDs or recreating it.

`think` stores a finding on the active task. `fact` explicitly stores a workspace
fact. `show` and `recall` page canonical records; recall is deterministic lexical
matching, not embeddings. `pop` completes the current owned task only if it has no
open/active children and its declared work requirement is satisfied. It archives
its episode and returns a bounded result/evidence references to its actual parent.
Call entry/return alone. A normal final answer attempts the same guards; rejection
becomes persisted feedback rather than silently accepting incomplete work.
`push_frame`/`return_frame` cannot bypass this lifecycle under this policy.

The fixed import-free WASM guest reduces bounded canonical pages; SQLite selects
and attests complete child counts and ordered candidates at a fenced branch head.
Task/fact writes, host frame/cursor, invocation outcome, raw guest input/output,
module, receipts and episode archives publish in one SQLite transaction. Retrying
a committed host command ID returns its outcome; changed arguments are rejected.
The host database, module selection and completeness attestations are trusted.

## Context is a recoverable view

Provider requests contain system policy, actual user messages in chronological
user-role order, bounded task/ancestor/child data, explicit facts and recent complete
tool rounds. Task titles, facts and tool outputs never acquire user/system authority.
The canonical user list is stored once; nested child frames do not recursively copy
ancestor messages. Completed child working bodies leave the parent view.

Large tool bodies are replaced by immutable evidence references. Ordinary file and
scratch rounds also retire while a *single* task remains active: the working cache
keeps a bounded recent round window and a backward archive chain, not all lifetime
messages. Full tool output and exact assistant/tool events remain durable. Archive
bytes and their ACL occurrence publish with their referencing checkpoint.

`inspect_evidence` retrieves bounded UTF-8 pages by authorized archive/task/hash
selector, `offset` and `limit`; page results include source hashes and next offsets.
Every page reference created for an actual provider projection is published and
scoped with that request event. Projection receipts record retained/omitted rounds,
page references and estimator/capacity metadata. Omission is explicit; no LLM
whole-session summarizer is used for normal return or sliding. This preserves
recoverability, **not** lossless reasoning or guaranteed retrieval quality.

`--context-bytes` is serialized UTF-8 admission with reserved response space, **not
an exact tokenizer or model context-token limit**. Cumulative `--tokens` charging
remains a separate historical byte-based quota. If protected user input and policy
cannot fit, capacity fails explicitly rather than silently truncating them.

## Restart, stop and checkpoint forks

Same-session recovery preserves the durable task cursor. Clean budget/normal
cancellation boundaries release eligible ancestor leases in the actual guest,
without marking tasks done or discarding the cursor. Same-session continuation can
reclaim an unchanged open ancestor chain. A new run sees open plans and workspace
facts and may enter them. If another run changed the branch, an old cursor fails
closed rather than stealing work. There is no automatic takeover of another active
session's tasks.

Private `mem_lease` input is a distinct host-selected ABI mode, not a public `MemOp`.
Rhai and model `mem` arguments cannot select it, supply owner aliases or inject
admin fields; strict deserialization rejects those fields. The guest validates the
entire lease ancestry, status and exact owner before proposing writes.

`resume --fork EVENT_SEQ` creates an isolated memory branch at that checkpoint's
exact version and scratch-machine heads. An audited host-only transaction remaps
only the checkpoint's active, source-owned cursor ancestry to the new session.
It never rewinds the original branch. Requirements/episodes are copied only through
the checkpoint memory version. Ordinary tool/projection evidence is fenced by its
native event occurrence, because several file rounds can share a memory version.
Fork provider round lookup follows only recorded source-session/checkpoint lineage.
Checkpoints without memory cannot silently adopt today's workspace memory.

A started external action without durable completion is **ambiguous**, never
blindly replayed. Such ownership remains blocked for inspection. No memory operation,
return, cancellation or branch fork rolls back shell effects or workspace files.
The workspace process lock serializes writers; no cross-worktree lease protocol is
claimed.

## Completion claims and concrete work evidence

Ordinary completed tasks have model-claimed results and linked evidence, not formal
proof of the user's goal. A creation-time requirement can be supplied on `todo`:

```json
{"operation":{"op":"todo","title":"compute this sum","children":[],"parent_id":null},"required_work":{"spec_id":"sum_list.v1","values":[1,2,3]}}
```

The requirement applies to the created container task, not automatically every
child, and is immutable. The currently supported concrete contract permits at most
128 natural-number values, each at most 1,000,000. To close it, `pop.evidence` must
include an actual registered WASM execution handle for that task/frame and session,
with those exact pre-execution input values. The host resolves the receipt and raw
output, then runs its pinned Lean checker before accepting completion. A generic
artifact or an unrelated task's valid sum cannot substitute. Forks receive distinct
session identities and cannot pass old-session execution handles as new work.

Reopening does not require a fresh-episode computation: an earlier execution in the
same task/session with the exact declared input can still satisfy this mathematical
policy. It is not an episode-freshness or arbitrary-work attestation.

The completion certificate proves the supported **concrete I/O relation**: the
actual guest result equals the sum of the bound pre-execution values. It does not
prove arbitrary program semantics, source equivalence, the whole task goal,
external facts or file-system safety. Raw module/input/output and semantic page
bindings are replay evidence, not a formal source-to-binary attestation.
