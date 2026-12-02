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
- **D-056-3 — the PUP TTL is the owner's call (12-02 decision → task-057: 24 h on
  the qwen pair).** Correction to the draft record: the "26.9 GB all-three corner"
  never existed — I had read the set's `(p | pt | pi)` as a co-residency union. It is
  a *branch*: every set state holds at most one PUP, and `Solve` (matrix/program.go)
  only considers states that contain the requested model, so a t2i request
  structurally evicts the i2i PUP — no state contains both, it is not a cost
  preference. The 12-02 journal shows it live: 14:09 i2i → 14:19 t2i → 14:22 i2i,
  one door resident at a time; "one door per qwen state" is the yaml's own comment.
  So 24 h per qwen PUP is exactly the owner's rule "24 h for what must coexist in a
  specific workflow / pipeline, not across" — the across-state is unreachable by
  construction, the worst co-residency stays DiT + one PUP (19.5–21.2 GB), and a
  workflow switch costs the same single PUP boot as today. H3/klein PUPs stay at
  600 (their workflows are dance-only: the H3 PE and DiT never co-reside, 19 + 21
  > 24).
- **D-056-4 (12-02, correction after the owner's question): FA was never *off* on
  these doors.** This build (b12498) defaults `-fa` to **AUTO**, which compiles to
  `flash_attn = true` + `auto_fa` (backend-decided) — i.e. every PUP door (f16
  included) already ran the FA kernel on CUDA (`llama-context.cpp:322-323`). The q8
  change altered only the KV *dtype*; the only code interaction is a lock, not a
  switch: a quantized V cache **requires** FA (AUTO → force ENABLED with an info
  line; explicit `-fa off` + quantized V = hard error, `llama-context.cpp:4544-4553`).
  So the 055 A/B is a *clean single-variable* test (KV quantization under an
  identical FA kernel) — which strengthens, not weakens, its quality-clean result.
  Any speed estimate must attribute everything to the halved KV bytes per token;
  there is no kernel-change contribution.

## Open (non-blocking)

- **task-057 (todo/)** — the 24 h qwen-PUP TTL (the owner's 12-02 decision) + the
  H3 PUP's stale `context:` metadata (32768 → 65536; the script has run `-c 65536`
  since 11-27), in one gateway-config window.
- **the turbo door's false-ready** (surfaced by this window: its `checkEndpoint`
  `/sdcpp/v1/capabilities` answers 200 ~1 s after boot start, before the 13.8 GB
  load — the daemon's health gate is status-only (`process_command.go`: 200 =
  ready; the body is parsed only for progress); the PUP doors' `/health` is
  load-gated, which is why they were clean here). Consequences are small: a real
  generation request arriving mid-load is queued by sd-cpp (the 12-02 job itself
  ran out of a mid-load request), and a 200 during load makes the service's
  liveness probe conservative (no false recycle); the wart is operational
  (`/running` says "ready" 30–60 s early on a cold turbo — this window's
  `wait_ready` was fooled once, and its belt-and-braces killed a half-loaded
  engine; the box recovered fine). The right fix is sd-cpp's — the capabilities
  endpoint should be 503 until the model is loaded (llama.cpp's `/health`
  semantics) — and it rides the pending upstream note (task-054).
