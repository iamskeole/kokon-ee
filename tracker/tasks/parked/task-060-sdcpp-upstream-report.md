# Task-060 (PARKED — trigger-based) — the sd-cpp upstream report: the 12-02 GET_ROWS buffer bug + the capabilities false-ready

**Status**: parked. The 12-02 incident (task-054) is contained on our side —
the hung-engine watchdog recycles a loaded-but-hung door through the gateway
in seconds instead of the 82-minute TTL wait. What does not exist yet is the
**upstream record**: the stock stable-diffusion.cpp engine logged its own
failure and kept serving a dead job, and one door's health endpoint lies
about readiness. This task is the issue (and, if a fix is identifiable, the
PR) to `leejet/stable-diffusion.cpp` — so the watchdog can one day be
retired, and the box config can be handed over without a "don't run this
shape on a full card" footgun note.

## The bug (2026-12-02, apollo, build 52491bd)

A multi-image i2i job on `kokon-qwen-image-2.1-turbo` (Q8_0 DiT 7.64 GB + the
in-door Qwen3-VL-8B TE ≈ 5.8 GB + the i2i PUP door co-resident — ≈ 22 GB on
the 24 GB card) hung mid-generation:

- the engine process stayed up — port alive, `/sdcpp/v1/capabilities`
  answering 200 — but the job produced nothing after ~8.5 s into graph
  setup; no OOM-kill, no exit, no further engine output;
- the only diagnostic is in the engine's own stdout (daemon journal,
  `logToStdout: both`):
  `[E] model manager has no compatible buffer for tensor
  'text_encoders.llm.model.embed_tokens.weight' used by GET_ROWS ---
  model_manager.cpp:1701`
  — a buffer selection/allocation failure for the text encoder's embedding
  tensor under full-card memory pressure. The engine logged it as an error
  line and kept serving a job it can no longer make progress on;
- the 600 s idle TTL unloaded the zombie 82 minutes after the user's failure
  (the TTL is the fallback that eventually frees the card; the task-054
  watchdog does it in seconds and the user sees "The inference server was
  loaded but stopped answering; it was restarted. Try again.").

Evidence: the apollo daemon journal `journalctl --user -u ml-llama-swap
--since 2026-12-02T14:15 --until 2026-12-02T16:00` (the [E] line, the
request shape, the TTL unload); the task-054 file carries the service-side
half. **Check journal retention before quoting** — the lines are a couple of
days old by the time this runs.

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

1. Pull the 12-02 journal window (the [E] line with timestamps, the request
   shape, the TTL unload line) from apollo.
2. Check whether 0915ceba still exhibits it: one window, the exact 12-02
   shape (turbo Q8, 2K multi-ref i2i, i2i PUP co-resident — the pressure
   corner), the engine stdout watched for the GET_ROWS line. (If it no
   longer fires, the issue says: observed on 52491bd, not reproduced on
   0915ceba, mechanism unconfirmed.)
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

- Journal retention on apollo (the 12-02 lines may have rotated by trigger
  time).
- A deliberate pressure repro (first move 2) is a window on the shared card
  — dispatch only when the box is quiet, and the 059 observation period
  means the owner's own jobs are the first signal anyway.

## Decisions

- D-060-1: the watchdog (task-054) remains the operational mitigation; this
  task is the upstream record, not a replacement. No pressure-mode failure
  since the watchdog deployed (12-02/03) — the 055–058 windows and the
  h3-te-offload-removal window all ran clean; the 059 observation period is
  the de facto watch.
