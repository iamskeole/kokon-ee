# Task-056 — 12-02 follow-up: the PUP doors' VRAM, measured and trimmed; the in-script drain gates retired

**Status: DONE** (ml repo `1996f4f` + `7ee50dd`; no service-code change — this is
engine/gateway level on apollo. The one open item, the PUP TTL, is the owner's call —
see Open.)

## Context

Task-054's incident ran the card at its worst corner: turbo DiT 13.8 GB + the PUP-I2I
door + the session vLLM 23.7 GB (deferred while busy) — the point where stock sd-cpp's
buffer manager failed. The owner's question: what levers at the gateway/matrix level
reduce VRAM pressure for multi-model image jobs **without** hurting E2E times — and
which in-script guards were just redundant.

## Work (all on apollo's ml repo)

### 1. Full quant/footprint audit of every image + PUP door (disk + boot scripts)

| Door | Weights | mmproj | Ctx | At-rest (measured 12-02) |
|---|---|---|---|---|
| qwen turbo DiT | Q8_0 7.29 GB | 1.11 | — | ~13.8 GB (TE Q4 4.79 + VAE + mmproj + DiT) |
| qwen full DiT | Q8_0 7.29 GB | 1.11 | — | ~13.8 GB |
| H3 DiT | Q4_K_M 12.13 GB | — (INT8 ConvRot TE 4.88 in-engine) | — | ~20 GB (+VAE 1.11) |
| klein DiT | Q8_0 5.87 GB | 0.88 | — | ~9 GB |
| qwen PUP T2I | Q4_K_M 5.37 | — | 20480 | **6.09 → 5.68 GiB** |
| qwen PUP I2I | Q4_K_M 5.37 | 0.88 | 49152 | **8.14 → 7.43 GiB** |
| H3 PUP | Q4_K_M 15.78 | 0.88 | 65536 | ~19–21 GB (bare set) |
| klein PUP | Q4_K_M 5.37 | 0.88 | 20480 | ~7 GB |

The qwen pair's T2I and I2I PUPs are **two distinct fine-tunes** (sha-verified; the I2I
alone carries the vision encoder) — they cannot be one door; the 8–10 s t2i→i2i reload
is a fixed cost, and the matrix already co-resolves so at most one PUP is resident while
the DiT samples.

### 2. The in-script VRAM-drain gates retired (`1996f4f`)

All four (g4-e2b-cuda, g4-e4b-cuda, qwen3.5-9b, kokon-h3-image) removed. Proven
redundant from the daemon's source: `doSwap()` stops every eviction target
(SIGTERM → gracefulTimeout → SIGKILL process group, **blocked on process exit**) and
only then runs the new model's boot — a boot script never sees a draining card. The v2
"stable card" gates added a ~30 s tax on every co-tenant boot (their normal case) with
nothing left to protect against; the H3 v1 gate (wait 5 min, then refuse) was a latent
500 in exactly the co-residency case that killed its e2b predecessor on 11-26.

### 3. The PUP A/B window (`measure-pup-055`, 221 s) and the q8-KV change (`7ee50dd`)

Both qwen PUP doors booted as-is vs with `-np 1` + `--cache-type-k/v q8_0`, at-rest
nvidia-smi each way, plus a 2-prompt × 2-config T2I rewrite A/B through the gateway
(the bundle's own system prompt, the fine-tune's reference sampling row).

- **Measured at-rest:** t2i 6088 → 5680 MiB (−408); i2i 8142 → 7426 MiB (−716).
- **Quality gate passed:** 4/4 valid JSON (`rewritten_prompt` present), subjects
  preserved (lighthouse / rowboat / lake / mist all in the rewrites), 12–15 s either
  way. No cost.
- **The win is the KV quantization, not the slot count — correction to the record.**
  The pre-window estimate held that the build's auto `n_parallel` (=4) multiplied the
  KV pool 4× (~6.4 GB on i2i). It did not: the measured pools were already
  ~1-slot-worth of f16 KV (t2i pool 0.69 GB = 20480 × 32 KiB; i2i 1.86 GB =
  49152 × 32 KiB + SSM state). The qwen35 hybrid only **8 of 32 blocks carry
  full-attention KV** (~16 KiB/token q8 vs 32 f16 — the qwen3.5-9b door's description
  has the math; it runs the same row daily at 262k ctx, and the quantized V cache
  auto-enables flash-attn in this tree, which is the build's q8-KV requirement).
  `-np 1` stays anyway: it documents the single consumer (the service runs one PUP job
  at a time) and insures against a future build that pools per slot.
- **Net at the 12-02 failure corner** (turbo + PUP-I2I at sampling): 21.9 → 21.2 GB on
  the 24 GB card — a real reduction at the exact point that failed, on top of the
  watchdog (task-054) that now recycles such a hang in ~90 s instead of 82 minutes.
  The DiTs stay Q8 per the owner's standing quality rule (H3 Q4 unchanged — Q8 cannot
  fit).

## Decisions

- **D-056-1 — measured beats estimated; the pool was never the 6.4 GB monster.** The
  auto-parallel mystery resolved to "it wasn't inflating the pool at all"; the q8 KV
  quant is the whole measured win. Any future ctx increase on the PUP doors now costs
  half per token (and, with one slot, no per-slot multiplication).
- **D-056-2 — the daemon is the sole eviction authority; in-script drain gates are
  not allowed to come back.** If a post-kill VRAM-reclamation race ever bites, the
  fix belongs in `doSwap` (one place, all models), not in N boot scripts.
- **D-056-3 — the PUP TTL stays 600 s until the owner decides.** The 24 h retention
  option (his proposal) was re-priced with the corrected numbers: the qwen pair warm
  is 5.7 + 7.4 GiB (both — the qwen-t set co-resides them with turbo, so the 26.9 GB
  all-three corner exists with any retention longer than the mode-switch interval; it
  is watchdog-guarded, not eliminated). 600 s bounds that window to mode-switches
  within ten minutes of each other.

## Open (non-blocking)

- **The PUP TTL is the owner's call** (600 s today; 24 h = better retention, wider
  all-three corner). If changed, it lands in one gateway-config window (the full-reset
  ritual), batched with:
- **the H3 PUP's stale `context:` metadata** (yaml says 32768; the script has run
  `-c 65536` since 11-27 — the 11-24 note's survivor).
- **the turbo door's false-ready** (surfaced by the window: its `checkEndpoint`
  `/sdcpp/v1/capabilities` answered 1 s after boot start, before the 13.8 GB load; the
  window's belt-and-braces then killed a half-loaded engine, and the box recovered
  fine — but a real first job arriving in that gap depends on sd-cpp queueing it,
  which the 12-02 history shows it does). A candidate for the upstream issue note
  (task-054's open item) — the daemon could health on a deeper probe instead.
