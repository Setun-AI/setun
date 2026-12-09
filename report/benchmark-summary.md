# Where setun-codex is ahead of other harnesses

Written 2026-12-09. Harnesses compared: setun-codex (Setun inside Codex), codex,
claude-code, opencode. Tasks: 20 exercises from the polyglot benchmark
(8 Python, 6 Go, 6 Rust), one run per exercise, model and harness.

## Summary

setun-codex was clearly ahead on one thing only: input tokens. It was never
clearly ahead on pass rate or speed.

With a model that works well under it, setun-codex does the same work for roughly
40% of the input tokens of the next-best harness. The saving comes mostly from
the lean prompt and smaller tool set: these exercises are too short for frames
or auto-trim to matter.

## OpenRouter run (200 runs, no provider errors)

Models: DeepSeek V4.1 Flash, MiniMax M3.1 Flash.
`setun-codex-plain` is setun-codex with masking and the guard off.

### Both models

| Harness | Passed | Median time | Mean input tokens | Mean output tokens | Peak request tokens | Timeouts |
|---|---:|---:|---:|---:|---:|---:|
| setun-codex (masking + guard) | 39/40 | 43 s | 138,586 | 20,748 | 35,899 | 4 |
| setun-codex-plain | 38/40 | 48 s | 93,020 | 19,001 | 29,786 | 5 |
| codex | 39/40 | 29 s | 168,088 | 9,213 | 141,551 | 0 |
| claude-code | 40/40 | 30 s | 137,159 | 12,252 | 27,744 | 2 |
| opencode | 38/40 | 30 s | 151,905 | 7,392 | 54,337 | 0 |

### DeepSeek V4.1 Flash only

| Harness | Passed | Median time | Mean input tokens | Mean output tokens | Peak request tokens |
|---|---:|---:|---:|---:|---:|
| setun-codex (masking + guard) | 20/20 | 19 s | 27,411 | 3,049 | 15,662 |
| setun-codex-plain | 20/20 | 25 s | 28,588 | 3,659 | 17,451 |
| codex | 20/20 | 21 s | 68,799 | 4,394 | 33,694 |
| claude-code | 20/20 | 30 s | 131,140 | 5,380 | 27,744 |
| opencode | 20/20 | 14 s | 66,540 | 2,296 | 24,626 |

### How often setun-codex had the lowest input

Compared with codex, claude-code and opencode on the same exercise.

| Model | Lowest input of all harnesses | At most half of the best other harness |
|---|---:|---:|
| DeepSeek V4.1 Flash | 19 of 20 exercises | 13 of 20 |
| MiniMax M3.1 Flash | 7 of 20 | 1 of 20 |

### Mean input tokens by slice (DeepSeek V4.1 Flash)

| Slice | setun-codex | codex | claude-code | opencode |
|---|---:|---:|---:|---:|
| Python | 29,726 | 75,223 | 125,783 | 61,214 |
| Go | 23,159 | 59,414 | 96,869 | 69,917 |
| Rust | 28,578 | 69,620 | 172,554 | 70,265 |
| Shorter half of the exercises | 14,278 | 40,121 | 135,477 | 62,336 |
| Longer half | 40,545 | 97,478 | 126,803 | 70,744 |

## Nebius run (60 paired cells, earlier build)

Models: Kimi K3.1 Pro, GLM 5.4, DeepSeek V4 Pro.

| Harness | Passed | Mean input tokens | Median time |
|---|---:|---:|---:|
| setun-codex | 60/60 | 57,060 | 49 s |
| codex | 60/60 | 65,757 | 42 s |
| claude-code | 59/60 | 77,515 | 31 s |
| opencode | 59/60 | 96,499 | 46 s |

setun-codex against codex by model: Kimi 52.9k vs 81.9k, GLM 58.8k vs 69.2k,
DeepSeek V4 Pro 64.1k vs 43.9k (setun-codex lost here).

## Where setun-codex was not ahead

- **Pass rate:** level with the others everywhere. The exercises are too easy
  to separate harnesses.
- **Speed:** fastest harness on only 5 of 20 exercises on DeepSeek V4.1
  Flash, and on none on MiniMax.
- **MiniMax M3.1 Flash:** worse than the other harnesses on tokens, time and
  timeouts. All 9 setun-codex timeouts and all 3 of its failures are on this model.
  Under setun-codex 6–7% of MiniMax calls produced 8,000 or more output tokens,
  against 1 of 214 under plain codex. Cause not confirmed; the leading guess
  is that setun-codex does not forward Codex's reasoning-effort setting to
  chat-completions upstreams.
- **DeepSeek V4 Pro on Nebius:** more input tokens than codex.
- **Peak request size:** lowest on DeepSeek V4.1 Flash (15.7k against
  24.6–33.7k), but claude-code had the lowest peak over both OpenRouter models.

## Masking and the guard

In the OpenRouter run they never fired: no tag was issued and no call
was denied in any setun-codex run. On DeepSeek V4.1 Flash the variant with them on
used 27.4k input tokens against 28.6k with them off, a difference that is
noise between single runs. Their real cost appears only when a call is
denied or a secret is masked, and neither happened here.

## Not measured

- Long sessions, where frames and auto-trim would matter.
- Run-to-run variance (one run per cell).
- The Mistral run was cut short by an exhausted budget (89 of 160 runs hit)
  and gives no usable comparison.
- `openai/gpt-6-luna` was dropped: under setun-codex on a non-OpenAI upstream Codex
  offered it no tools.

## Data

- OpenRouter: `data/openrouter` (`results.jsonl`, `provider.jsonl`)
- Nebius: `data/nebius`
- The incomplete Mistral run is not included.
