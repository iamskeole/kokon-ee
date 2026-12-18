# Task-059 (DONE — landed 2026-12-17 23:27 UTC box time, closed by the owner) — the qwen PUP↔DiT eviction dance: make the qwen PUPs exclusive with the qwen DiTs (the H3 pattern)

## 12-17 23:27 UTC (box time) — the change lands, the task closes

The 059 edit went live in one config-swap window (`059-qwen-dance-1217` in the ml repo,
committed with the config and its facts file): `qwen-t`/`qwen-f` drop the
`(p | pt | pi)` PUP branch (the vision slot keeps `(e | e4)` — the OWUI
image-gen-via-chat doors), new bare `qwen-pt`/`qwen-pi` sets (the h3p shape), the qwen
PUP TTLs revert 24 h → 600 s (D-059-2), klein byte-identical. Reloaded 23:27:57,
`.last-good` re-seeded.

Proof as far as it ran: **P1** the i2i PUP booted alone (no DiT — the bare state);
**P2** the t2i PUP request resolved to `set=klein` (the recorded wart below); **P3**
turbo t2i → `set=qwen-t dsl="qt & (e | e4) & s & kv & em"
evict=[kokon-pup-qwen-image-2.1-t2i]` target `[… g4-e2b-cuda … turbo …]` — the PUP evicted, the small
vision door co-resident: the design works. P4/P5 never ran: the owner killed the job
(he had been waiting hours and wanted the change with no further windows) — his call,
and the change stood: his own 23:36 UTC retry ran on the new sets and completed ("it
didnt crash anymore"). The session model was never down for good (the daemon's
on-demand boot covered every gap); all the window's processes are dead.

**Recorded wart (no action, owner's call):** `qwen-pt`/`qwen-pi` are declared *after*
`klein` in the sets block. The matrix cost counts evictions, not boots, so a PUP
request while something is resident ties with the klein state and the first-declared
set (klein) wins — P2's journal line is exactly that. Practical effect: a qwen job
whose PUP call lands while a qwen DiT is still warm (within its 600 s TTL) can co-boot
klein beside the PUP before the DiT request evicts it again — a wasted 1–2 min of
boot per such job, never extra VRAM during sampling (the DiT request always lands in
`qwen-t`/`qwen-f`, which carry no PUP). The one-line fix would be to declare
`qwen-pt`/`qwen-pi` before `klein`.

**Still owed (optional follow-up, not re-opened):** first move 0 — turbo-Q8 at-rest
and the 2K peaks on the current build. P3's at-rest sample never ran (the job died
mid-poll; the turbo door was evicted by the session model's own 23:31 boot). The
full-door 4MP corner is measured (12-17 window: 23,399 MiB freeze on the *old*
co-residency) and is what this change removes.

## 12-17 evidence (trigger #1 fired: a pressure-mode hang in a qwen job)

The Dec-17 quality job (full door, 2048², 40 steps, i2i PUP co-resident) re-ran on the new
b2e5f28b build with the GET_ROWS buffer bug fixed: sampling started clean, then **the card
pinned at 23,399/24,564 MiB (95.3%) with zero progress for 16 minutes** — no driver kill,
no error, no output (the 11-30 silent-ceiling class); the 600 s TTL freed the card at
22:09:59. That is first move 0's danger shape measured for the **full** door on the current
build: PUP 7.4 GB + DiT 9.2 GB + VAE + 4MP activations ≈ 23.4 GB at the wall — the 2K-era
corner math in "Why it exists" was right, and 4MP pushes it over. 1MP-class shapes stay
comfortable (Dec-17 10:35 1MP PUP+DiT run completed; the balanced preset is that class and
remains the owner's working shape until this lands). First move 0 still owes the
**turbo-Q8 at-rest** measurement; first moves 1–3 (the staged set edit, the in-window
proof, the TTL revert) are unchanged. The 12-17 window's yield-check false positive (a
bare `pgrep -f vllm` matching a transient process while the daemon's own on-demand vLLM
revival was in flight) cost the first run — the 059 window must not repeat a bare
`pgrep -f` yield check against a model that is in the config.

---

*(original task text below)*

## Task-059 (PARKED — trigger-based) — the qwen PUP↔DiT eviction dance: make the qwen PUPs exclusive with the qwen DiTs (the H3 pattern)

**Created:** 2026-12-02, late night — the owner, after the post-q8/057/058 VRAM table,
chose to **see how the new setup behaves first** before deciding. **Do not start this
task unless the trigger below is real.** Nothing here is deployed.

## Why it exists (the pressure corner)

The 12-02 hang (task-054) fired in a **co-resident** state: turbo DiT at 2K sampling
with the i2i PUP resident ≈ 22 GB on the 24.5 GB card. The sd-cpp buffer bug is a
pressure-mode failure, so that job shape sits in the regime where it fired even with
headroom to spare. The q8 KV (056/058) trimmed ~0.7 GB off the PUPs, but the qwen
doors' at-rest *weights* are untouched — and the picture got worse in one respect:
the turbo door went Q8 on 11-28 (`9e38931`), so the imgpeak-039 turbo row (at-rest
10,434 MiB / 2K peak 14,134) is the **Q4-era** door. Current turbo at-rest ≈ 14 GB
(DiT 7.64 + TE 5.8 + VAE + framework), which puts **both** qwen doors' 2K-edit + PUP
shape at or above the 24,564 MiB ceiling (full: 13.7 + 7.4 at-rest + 2K-class
activations; turbo: ≈14 + 7.4 + activations). **No current-build (0915ceba)
measurement exists for either qwen DiT** — first move 0.

## The design (H3-style exclusion, qwen only; klein untouched)

The matrix has **no explicit membership lists**: a model is in a set because its
*variable* appears in a set expression. Sets have **subset semantics** (selecting a
set says those models are *allowed* to coexist; it does not start all of them); an OR
branch picks **one alternative per state**; the solver considers states containing
the requested model and takes the **lowest cost** for running models not in the mask
(i.e. it prefers keeping what is running) — `llama-swap/internal/matrix/doc.go`.

The H3 doors already prove the shape live: `h3: "h3 & s & kv"` /
`h3p: "ph & s & kv"` — separate bare sets, no cross-membership → a PUP request
evicts a resident DiT, a DiT request evicts a resident PUP, and the service is
already written for it (the yaml comment: "PE caption first, then the DiT").

The change (owner's scope: both qwen DiTs; klein stays co-resident):

```
qwen-t: "qt & (p | pt | pi | e | e4) & s & kv"  →  "qt & (e | e4) & s & kv"
qwen-f: "qf & (p | pt | pi | e | e4) & s & kv"  →  "qf & (e | e4) & s & kv"
new  qwen-pt: "pt & s & kv"    # qwen t2i PUP — the h3p shape
new  qwen-pi: "pi & s & kv"    # qwen i2i PUP
```

- A qwen job becomes: PUP request → bare state (the PE) → DiT request → PUP evicted,
  DiT loads → sampling without 5.7–7.4 GB of PUP resident.
- Klein's set keeps `(p | pt | pi | e | e4)` → the klein↔PUP co-residency (a designed
  feature: flavor switches reload only the engine) survives, and while klein is
  running a `pt`/`pi` request still lands in the klein state (keeping `k` running is
  cheaper than the bare state).
- e2b/e4b stay in the qwen DiT states (042-coex proved those co-residencies
  harmless: peaks 18–19 GB).
- **The 24 h qwen PUP TTLs (057) become moot once this lands** — a PUP never
  survives its job (its on-card life is the PE window) — so they revert to 600 s in
  the same edit (the owner's retention rule: 24 h is for what coexists in one
  workflow; the qwen PUPs no longer coexist with anything). The DiT 600 s TTLs keep
  their janitor role either way.
- **Latency cost (measured, not estimated):** the DiT load is no longer hidden under
  the PE, and a job that reuses a PUP after its TTL pays one PUP reload. Both loads
  are seconds on a warm page cache (12-02 journal: a 9B PUP boots in 7 s; task-041:
  the 12 GB H3 DiT loaded and did 6 steps in 19 s). Budget ≈ 10–30 s per job,
  against 3–8 GB of headroom per job — the owner's call, recorded in the trigger.

## The TE (the encoding half — the owner's question, answered)

Each qwen DiT door carries its **text encoder inside the image model**:
**Qwen3-VL-8B-Instruct** (`--llm` Q4_K_M, 4.7 GB + `--llm_vision` mmproj-F16,
1.1 GB ≈ 5.8 GB) — all on the GPU: the scripts pin `--backend/--params-backend
cuda0` and carry no offload. (The H3 door's `--offload-to-cpu` is a different
thing: a boolean weight-*residency* flag — weights in RAM, streamed into VRAM
when needed — and it is **dormant** on this box: `--eager-load` + `--max-vram 24`
with the daemon-drained card puts the whole 18.3 GB on the card at boot, and the
measured peaks prove the TE is resident and computed on the GPU (1 MP peak
18.2 GB ≈ the full weights sum, which only works with the TE on the card; 16 MP
22.3–22.6 GB = weights + ~4 GB of activations; the 19 s 1024² 6-step run has no
CPU-encoding gap). The 11-26 `--backend te=cuda0` pin was the actual fix — without
it the whole H3 model ran on CPU.) It encodes the PUP's caption into
conditioning during sampling and vision-encodes references for i2i — the
*prompting* is the PUP's job; this is the encoding half. It is **not** a separate
door and cannot be evicted separately: it loads and unloads with the DiT, and it is
~40 % of the door's at-rest. A further lever — **moving the qwen TE's compute
to the CPU** (`--backend te=cpu`, the deprecated `--clip-on-cpu` pattern) — was
offered and **rejected by the owner (D-059-3)**: the qwen doors are heavier on
compute and it would increase generation time. (The H3 door's `--offload-to-cpu`
is a different thing and is **not** that: a boolean weight-*residency* flag,
dormant on this box — `--eager-load` + `--max-vram 24` on the daemon-drained
card keeps the whole ~18.3 GB on the card, the measured peaks prove the TE is
resident, and `--backend te=cuda0` pins its compute to the GPU. The owner had it
removed from the H3 boot script on 2026-12-03 to stop this exact rediscovery —
window `h3-te-offload-removal`.)

## What the planner already does (the 1 MP references — the owner's screenshot)

task-052's `ReferenceDetail::Auto` (the `#[default]`) resolves **per job**: Full only
when the branch's fit probe shows it costs the render nothing, else Standard (1 MP)
— the UI's "(1 MP now)" label is that resolution (the owner's 01:48 screenshot, a
2496×3360 edit, is exactly this firing). An explicit **Full** is a pass-through (no
probe) — the owner's escape hatch, and the one reference shape that pushes the
2K-edit corner furthest; even then the *sequence* stays inside the token budget
(the canvas pays, the references fit) — so the residual risk is in the at-rest
weights + PUP — this task is the lever for that (the TE **compute** offload, the
other candidate, was rejected by the owner — D-059-3).

## Trigger (when this stops being parked)

The owner's observation of the post-q8/057/058 setup decides. It enters `todo/`
when any of:

1. a pressure-mode failure in a qwen job (the 12-02 buffer bug, an OOM, a hang) at a
   2K-class shape, or
2. first move 0's re-measurement confirms turbo-Q8 or full 2K-edit + PUP at/above
   the 24,564 MiB ceiling, or
3. the owner simply says do it.

## First moves

0. **Re-measure the current-build qwen doors** (imgpeak-039 style, one window, vLLM
   evicted): turbo (Q8) and full — at-rest, 2K t2i peak, and the danger shape (2K
   edit + refs + i2i PUP co-resident peak). Record in this file; the 11-25 turbo row
   is Q4-era and the full row predates the 52491bd→0915ceba engine move.
1. Stage `llama-swap.yaml.staged-059` **from the live file** (the basinkv session
   co-edits it — the 057 disclosure applies), validator (`config is valid: N model(s),
   0 peer(s)`), atomic swap, wait for `configuration reloaded`, re-seed `.last-good`.
2. In-window proof: `pt`/`pi` requests → journal target states with **no** qwen DiT;
   `qt`/`qf` requests → `evict=[the PUP]`; one real small t2i and one edit through
   each; one klein job whose PUP is still co-resident (unchanged behaviour); then
   unload, revive vLLM, marker last.
3. Commit the yaml in the ml repo (co-edit disclosure), close the task, update
   STATUS.

## blockers

- The basinkv session's next valid swap rewrites the same file — the 059 window
  stages from whatever is live at dispatch and discloses.
- The turbo-Q8 at-rest has never been measured (the 11-25 row is Q4-era); the
  danger-corner math is inferred until first move 0 lands.

## decisions

- D-059-1 (owner, 2026-12-02 late night): the dance — both qwen DiTs, klein
  unchanged — is **parked pending the observation period**; nothing is deployed now.
- D-059-2: if the dance lands, the qwen PUP TTLs revert 86400 → 600 in the same edit
  (moot under exclusion; the retention rule is co-residency-scoped).
- D-059-3 (owner, 2026-12-03): the qwen TE **compute** offload (`--backend te=cpu`)
  is **rejected** — the qwen doors are heavier on compute and a CPU TE would
  increase generation time; the TEs stay on the GPU. The dance (this task) is
  the only VRAM lever left for the qwen doors.
- D-059-4 (owner, 2026-12-17 late): the change lands with P1–P3 proven and P4/P5
  skipped (the owner killed the job — no more windows); accepted on his own retry
  completing on the new sets. The klein declaration-order wart and the first-move-0
  remainder stay as optional follow-ups, not re-opened.
