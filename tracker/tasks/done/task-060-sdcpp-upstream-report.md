# Task-060 (DONE 2026-12-17) — the sd-cpp upstream report: the 12-02 GET_ROWS buffer bug + the capabilities false-ready

## Outcome (2026-12-17, trigger #2 fired)

The 12-02-class failure recurred twice (20:43, 20:48 — the owner's quality job), still on
the 0915ceba pin. First moves 1–2 were superseded by upstream: **PR #2498 merged 12-03
(`b2e5f28b`)** is exactly the fix (first move 4's "propose the fix" — already proposed and
merged upstream, 11 commits past our pin). So instead of a standalone repro + issue, the
record is:

1. **A confirmation comment on #2498** (`#issuecomment-7823516130`): the failure list since
   12-01 (both behaviours — survivable Dec 01, fatal Dec 02/Dec 17), the exact pressure
   shape (full door Q8 + in-door TE, i2i PUP co-resident, 2048²/40 steps, 1 reference), and
   the consumer-side proof: rebuilt stock at b2e5f28b (same CMake options, stock submodules),
   the exact Dec-17 shape re-run — **zero [E], sampling started clean**.
2. **Issue #2633** — the second finding, the `capabilities` false-ready, which the 12-17
   window re-confirmed **still present on b2e5f28b** (200 ~1 s after process start, 15 s
   before the first sampling on a warm cache; H3's `--eager-load` gates it, the qwen doors
   do not). Proposes an explicit load-state field in the body.

The 12-17 verification also separated the two failure classes cleanly: with the buffer bug
gone, the same shape freezes at 23,399/24,564 MiB (95.3%) with zero progress — the VRAM
corner is task-059's, not this one's. The watchdog (D-060-1) stays: the freeze class is a
loaded-but-hung door, which is exactly what it recycles.

---

*(original task text below)*

## Task-060 (PARKED — trigger-based) — the sd-cpp upstream report: the 12-02 GET_ROWS buffer bug + the capabilities false-ready

**Status**: parked. The 12-02 incident (task-054) is contained on our side —
the hung-engine watchdog recycles a loaded-but-hung door through the gateway
in seconds instead of the 82-minute TTL wait. What does not exist yet is the
**upstream record**: the stock stable-diffusion.cpp engine logged its own
failure and kept serving a dead job, and one door's health endpoint lies
about readiness. This task is the issue (and, if a fix is identifiable, the
PR) to `leejet/stable-diffusion.cpp` — so the watchdog can one day be
retired, and the box config can be handed over without a "don't run this
shape on a full card" footgun note.

## The bug (Dec 01 + Dec 02, apollo, build 0915ceba — the current build)

The error `[E] model manager has no compatible buffer for tensor
'text_encoders.llm.model.embed_tokens.weight' used by GET_ROWS ---
model_manager.cpp:1701` (the **in-door** Qwen3-VL-8B TE's embedding
weights — the encoding half, not the DiT) has two observed behaviours, both
on the turbo door (Q8_0 DiT 7.64 GB + TE ≈ 5.8 GB; the Dec 02 job added the
i2i PUP door — ≈ 22 GB on the 24 GB card):

- **Survivable (Dec 01 13:46):** a `/v1/images/edits` job logs the [E]
  once; sampling then completes (13.68 s), the request returns 200 in
  18.9 s wall, the door unloads normally — the model manager's recovery
  path can succeed;
- **Fatal (Dec 02 14:23, the user's job):** the [E] fires 14:10:17 (the
  job still progressing), then three times at 14:23:35 (×2) and 14:23:41 —
  after which the job never progresses again. The engine process stays up
  the whole time: `/sdcpp/v1/capabilities` keeps answering 200 (the
  service's polls at 14:26:56 / 14:41:51 / 15:08:16 all succeed against a
  dead job) until the 600 s idle TTL unloads it at 15:08:16 — 82 minutes
  after the user's 14:26 failure; no OOM-kill, no exit, no further engine
  output;
- the only diagnostic in either case is the [E] in the engine's own stdout
  (daemon journal, `logToStdout: both`). The 600 s TTL is the fallback
  that eventually frees the card; the task-054 service-side watchdog does
  it in seconds (a capabilities probe + a gateway unload of a
  loaded-but-silent door) and the user sees "The inference server was
  loaded but stopped answering; it was restarted. Try again."

The upstream question the issue should ask: which buffer-selection path
fails at model_manager.cpp:1701 under full-card pressure, what recovery
made Dec 01 complete, and why can it fail in turn (Dec 02).

## Second finding, same door class: the capabilities false-ready

`kokon-qwen-image-2.1-turbo`'s `checkEndpoint: /sdcpp/v1/capabilities`
answers **200 ~1 s after process start — before the ~14 GB model load
completes** (found in task-055/056; a window both hit it — the daemon
declared the door ready, the window's action then killed a half-loaded
engine; the box recovered clean). The daemon's health check is status-only
(200 = ready; the body is parsed only for progress), so it cannot see the
load. H3 and klein share the endpoint path; H3's `--eager-load` appears to
gate it (its health passed only after load — 041), turbo's does not
(observed). The PUP doors use llama-server `/health`, which is load-gated —
clean.

Daemon-side options (either is its own PR, to llama-swap or sd-cpp): a
deeper readiness probe (a 64² one-step generation, or a load-state field in
the capabilities body).

## First moves

1. Read the snapshot (ml repo `backends/_evidence/sdcpp-getrows/` — the
   lines are preserved; the journal still reaches back to Oct 27) and pull
   the request *shape* details (the job bodies are not in the gateway
   journal) from the task-054 file / the service's job records.
2. Both observed instances already ran on 0915ceba (the engine moved on
   11-30) — the bug is confirmed on the current build. The remaining repro
   step is re-running the exact 12-02 shape (turbo Q8, 2K multi-ref i2i,
   i2i PUP co-resident — the pressure corner) to confirm it fires on
   demand rather than as a one-off. (If it does not fire on demand, the
   issue says: observed twice on 0915ceba under the 12-02 pressure shape,
   not reproduced on demand, mechanism unconfirmed.)
3. Draft the issue for `leejet/stable-diffusion.cpp`: build, the exact [E]
   line, the job shape, "engine stays up, job hangs, no OOM", our watchdog
   workaround on the consumer side; the false-ready as a second section (or
   a separate issue).
4. If the buffer-selection path for an already-resident tensor is
   identifiable from the source, propose the fix as a PR; otherwise the
   issue stands as the record.

## Triggers

- The owner says "file it".
- A 12-02-class failure (GET_ROWS / buffer / mid-generation hang) happens
  again — the evidence is fresh and the repro shape is known.
- We plan to relax or remove the task-054 watchdog (it stays until upstream
  is fixed or confirmed fixed).

## Blockers

- The journal lines are snapshotted in the ml repo (above); the 11-26-era
  lines are also still in the journal (retention back to Oct 27) but would
  not be if this triggers much later — the snapshot + this file is then
  the record.
- A deliberate pressure repro (first move 2) is a window on the shared card
  — dispatch only when the box is quiet, and the 059 observation period
  means the owner's own jobs are the first signal anyway.

## Decisions

- D-060-1: the watchdog (task-054) remains the operational mitigation; this
  task is the upstream record, not a replacement. No pressure-mode failure
  since the watchdog deployed (12-02/03) — the 055–058 windows and the
  h3-te-offload-removal window all ran clean; the 059 observation period is
  the de facto watch.
