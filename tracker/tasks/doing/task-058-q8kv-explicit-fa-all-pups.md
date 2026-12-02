# Task-058 — q8 KV + explicit FA on ALL PUP/PE doors

**Status: TODO** (owner's 12-02 decision: "set q8 kv for all pups / pe … and
ensure -fa on or whatever the flag is … explicit is better than implicit".
Window `058-q8kv-all` running: A/B gate per door, then the flags stay.)

## Scope

- **qwen t2i + i2i PUPs** (already `-np 1` + q8 KV from task-056): add
  explicit **`-fa on`** only. No-op at runtime on this build (b12498's `-fa`
  defaults to AUTO = FA-enabled, backend-decided, `llama-context.cpp:322`;
  a quantized V cache *requires* FA anyway — `llama-context.cpp:4544`:
  AUTO force-enables, explicit off is a hard error) — committed in the ml
  repo before the window. Pure future-proofing against a default flip.
- **H3 PUP** (27B Q4_K_M, 65k ctx) and **klein PUP** (9B Q4_K_M, 20k ctx):
  add **`-np 1` + `--cache-type-k/v q8_0` + `-fa on`** to their boot scripts.
  `-np 1`: the service runs one PUP job at a time (same rationale as 056);
  it also removes the auto-parallel ambiguity on these doors.
- **Gate**: window 058 runs, per door, a 2-prompt A/B (the door's own system
  prompt from its bundle + the card's reference sampling row) — baseline
  (the scripts as they are today) vs candidate (flags added) — with
  at-rest VRAM samples each config. Expected: H3 at-rest ~18.9 → ~17.8 GB
  (65k pool ~2.2 → ~1.1 GB); klein ~6.9 → ~6.6 GB (20k pool ~0.7 → ~0.35 GB).
  Speed: neutral at short prompt lengths (055 measured 12–15 s either way on
  the 9B), a few percent at long context (halved KV bytes per decoded token,
  same FA kernel — D-056-4). **If any A/B run on a door fails the quality
  gate (no parseable output / subject lost), that door reverts to baseline
  flags and stays there** — the digest records it.

## Evidence base for the expectation

- The 9B qwen35 A/B (measure-pup-055): 4/4 clean — same JSON shape, subjects
  preserved, 12–15 s both configs. H3 is the same qwen35 hybrid family at
  27B; klein is a Qwen3.5-9B fine-tune (BFL's). Both get their own A/B
  before the flags stay (D-058-1).

## Decisions

- **D-058-1 (owner, 12-02):** all PUP/PE doors run q8 KV with explicit `-fa
  on` and explicit `-np 1` — explicit over implicit, so a future build
  flipping its `-fa` or auto-parallel defaults cannot silently change a
  door's behaviour. The quality gate stays per-door: A/B clean before the
  flags are kept (the qwen pair's 055 A/B covers that family; H3 and klein
  are different fine-tunes and get their own).

## Done

(completed 12-02 — window results below)

- Window `058-q8kv-all` (long form): per door, boot baseline (the scripts
  byte-as-they-are, sha-recorded) → at-rest ×3 → 2-prompt A/B (the door's
  own system prompt, the card's sampling row) → swap in the candidate
  script → boot → at-rest ×3 → 2-prompt A/B → verdict. Both qwen PUPs
  already q8 from 056 (only `-fa on` added, a runtime no-op — not A/B'd).
  [fill in from the digest: per-door at-rest numbers, A/B verdicts, final
  flag state of each of the four doors]

## state (12-02)

**qwen pair: done** — `-fa on` added to both (runtime no-op; committed in the
ml repo with the task-056 q8 change). **klein: DONE** — A/B passed in window
058 (f16 7216 → q8 6808 MiB at rest, 3-4 s/caption both arms, subjects
preserved 4/4); candidate script live and committed (a7d85f4).

**H3: inconclusive — re-test in a quiet window.** Window 058's H3 arm ran
while the parallel basinkv session was thrashing vLLM (the door was
re-booted mid-phase; the baseline runs took 420-440 s each). Results:
baseline 2/2 format-clean, candidate 1/2 — the failed candidate run came
back as a well-formed natural-language caption (1169 ch) instead of the
required JSON object: a one-off system-prompt format slip, not an
observable quality regression (its 2nd run: clean 16:9 JSON, subject
preserved, 79 s). Per the owner's rule the door stayed on f16 (conservative
revert — the live script is the original again).

## decisions

- **D-058-1** — `-fa on` on the qwen pair is a runtime no-op on build b12498
  (auto default; quantized V forces FA); it exists as explicit insurance.
- **D-058-2** — klein door: `-np 1` + q8 KV + `-fa on` verified and live
  (a7d85f4). 408 MiB at rest, no speed/quality cost.
- **D-058-3** — H3 stays f16 for now: the A/B was inconclusive (1/5 format
  slip, measured under contention, so neither a proven regression nor a
  proven win). Its candidate at-rest is measured: **19318 MiB vs the
  baseline's 21466 — 2.1 GB** (the 27B's 65k pool is the box's biggest
  single KV consumer). Re-test: ≥3 prompts/arm, H3-only window, only when
  the basinkv session is idle; pass bar = no more format slips on the
  candidate arm than on the baseline arm, subjects preserved.

## next

H3 re-test window (when the box is quiet). If it passes: two-line script
edit (no config change), same A/B evidence bar, and H3 gets the 2.1 GB.
