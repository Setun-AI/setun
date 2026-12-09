# Bounded context projection

## Interface

`project(&ProjectionInput) -> Result<Projection, ProjectionError>` is a deterministic, synchronous pure function. It has no I/O, storage, VM, model, provider or memory-protocol dependency. Full transcripts, exact provider requests and immutable tool bodies remain the trusted host store's source of truth.

### Host input DTOs (`src/context.rs`)

- `ProjectionInput`: `current_task`, exact `current_user` JSON message, applicable `constraints`, compact `task_outline` JSON, chronological `completed`, `completed_catalog`, relevant `facts`, explicitly selected `retrieved` pages, chronological `rounds`, and `config`.
- `Constraint { tier: TrustTier, text }`: `System` is host system policy; `User` is an applicable user instruction, including constraints validated during child work. `Data` is rejected in this instruction channel. The host must authenticate trust and applicability; never deserialize model assertions directly as this trusted input.
- `Round { task_id, round_id, events, complete, archive, messages, tool_bodies }`: one indivisible host conversational group, with globally increasing unique round IDs and disjoint increasing inclusive event ranges. At most 128 rounds per input (including noncurrent rounds). Each archive must be a host-registered immutable full transcript or slice covering the supplied event range. An unfinished current round (`complete: false`) cannot slide. A pending tool call **without all its results** is not a provider-ready round: wait for the host to finish it; projection rejects it, never emits invalid tool wire. Only current-task round bodies enter the view; old child bodies are omitted even without budget pressure.
- `ToolBodyRef { message_index, page }`: trusted mapping from an exact round-local tool-result message index to the registered immutable body/page. Required whenever its UTF-8 body exceeds `tool_preview_bytes`. The host must persist/register the full original body first and provide the matching handle. The projector never hashes omitted text or invents an artifact.
- `PageRef { handle, events: Option<EventRange> }`: opaque registered immutable handle, optionally a bounded event selector. Handles must be nonempty and at most 1024 UTF-8 bytes. Structural validation is **not** authentication: ownership, branch/session access, immutability, actual content bindings and retrieval permissions remain host responsibilities.
- `CompletedTaskRef { task_id, result, evidence }`: compact result, not child transcript. Evidence references are not a proof of correctness. `completed_catalog` is required if any completed entries are omitted; the receipt records a count rather than enumerating thousands of omitted task IDs.
- `DataItem { value, source }`: facts/retrieved pages are structurally data-only, rendered inside a JSON-escaped assistant data envelope, never system/developer messages. The host supplies only selected relevant pages; there is no automatic history loading, search or summarizer. Escaping/role separation prevents structural role promotion, not all semantic prompt injection.

`current_user` must have role `user` and a content field; it is cloned exactly, including attachment/multimodal fields. Treat it as the current task's initiating/protected prompt, excluded from the supplied rounds. Do not also supply it as a history round. All applicable constraints and the prompt remain unchanged or the call fails explicitly. Task outline is compact protected metadata: an oversized outline may itself cause capacity failure rather than silent truncation. System/developer messages are forbidden in round replay; those policies belong in trusted constraints.

### Output DTOs

- `Projection { messages, receipt }`: actual Chat Completions JSON messages. Original replay messages retain their field shapes; large tool **content strings only** are replaced by JSON strings containing `preview`, `source`, `original_utf8_bytes` and `untrusted_data`. Assistant tool-call IDs/functions and tool-result IDs remain intact.
- `ProjectionReceipt`: estimator mode, exact serialized message-array bytes, configured context bytes/reserve, retained and omitted `RoundRef { round_id, page }` inclusive event ranges, visible data/evidence page references and omitted counts for completed/fact/retrieval windows. Omitted includes noncurrent child rounds as well as slid current rounds; only slid current rounds generate the pressure notice. The receipt is host audit data, not appended wholesale to the provider request. Its round-ID arrays are bounded by 128; completed-task history is represented by bounded selected IDs plus a catalog/count.
- `ProjectionError`: `InvalidInput(String)`, `InvalidToolWire(round_id)`, `MissingToolBodyRef(round_id)`, or `Capacity { required_bytes, available_bytes }`. There is no fallback to an unbounded history on error. The original input/host store retains references on error; this function never destroys archived data. These pure Rust DTOs are not provider tool schemas.

## Budget and selection

`ContextConfig` has separate `capacity_bytes` and `response_reserve_bytes`. Available request message bytes are `capacity_bytes.saturating_sub(response_reserve_bytes)`. This does not read or modify existing cumulative `Limits.tokens`/usage charges. Invalidly small settings produce explicit capacity errors, including when the protected prompt alone cannot fit.

The estimator is `serialized_utf8_bytes`: exact `serde_json::to_vec(messages).len()` for the projected message array, not exact model tokens. Counting every serialized UTF-8 byte (including JSON escaping) is a conservative content-token bound **only for ordinary tokenizers whose text tokens each consume at least one input byte**, not a universal tokenizer theorem. The integrator must separately budget provider-specific chat framing, tool schemas, envelope fields and output token reserve, and convert the model's advertised token window conservatively or perform actual provider-tokenizer admission. There is no tokenizer dependency.

Selection is deterministic:

1. Preserve trusted applicable constraints and exact current prompt; check protected overflow first.
2. Keep compact task outline and the newest configured completed/fact/retrieval windows. Each requested window is hard-clamped to 32; zero is allowed.
3. Validate tool-call/result pairing within every current-task round before cutting. Parallel calls require one matching result each, in any order, with no intervening non-result message. Missing, duplicated, orphaned or malformed function/result wire is an explicit error.
4. Replace oversized tool strings with character-boundary-safe UTF-8 previews and supplied real handles.
5. When the actual serialized candidate exceeds the byte window, retire selected completed results first, then facts, then retrieved data; counts/catalog make omissions visible. These optional items are removed whole, never text-truncated.
6. Slide oldest complete current-task rounds, never individual messages or the unfinished round. Insert an explicit `context_slid` assistant notice with the number of removed complete rounds and real archive-handle event ranges. Adjacent ranges on the same artifact are coalesced without merging gaps. Recompute the complete candidate size including the notice; if even protected data/unfinished work/notice cannot fit, return `Capacity`.

No whole-session LLM summary, chain, vector database, hash fabrication, VM simulation, storage mutation or model invocation occurs. A finite window can still require decomposition or explicit checkpointing. Input scanning and temporary body cloning are proportional to the host-supplied working input; bounded output is not a claim of bounded entire-host residency. The host should page old round metadata out of its working input before it exceeds 128 rounds, retain its archive catalog, and supply compact result/fact pages rather than the full historical tree. The 1000-task test deliberately accepts 1000 compact references to demonstrate bounded output, not to recommend loading them from disk on every turn.

## Tests

```sh
cargo test --release --test context_projection --locked
```

The tests cover: child-pop marker removal/result+evidence retention; child-discovered user constraint; complete parallel tool grouping and malformed/orphan rejection; non-ASCII large-read preview and missing-handle rejection; explicit current-prompt overflow; recent-round sliding with current unfinished work and archived ranges; targeted retrieval; bounded serialized output over 1000 completed tasks/facts and hard 32-item cap; provenance/range bounds; optional-result retirement; receipt fidelity; protected-overflow precedence. One test projects and re-serializes a sliding fixture 100 times including input JSON round trips and compares exact JSON and SHA256.
