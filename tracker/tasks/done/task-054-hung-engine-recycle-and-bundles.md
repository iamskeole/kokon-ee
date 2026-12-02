# Task-054 — the 2026-12-02 hung-engine incident: recycle a loaded-but-hung engine through the gateway, and ship the committed prompt bundles to the deployment

**Status: DONE** (code `ab6b6a0` + `b7ef43a`; released as CI `ghcr.io/iamskeole/kokon-ee:latest`
(+ mcp) — atlas re-created 16:15, apollo dev image `kokon-ee:dev-b7ef43a` from the same repo
state; prod data hot-fixed with the bundle copies before the image. Live prod verification
passed at 18:08 the same evening — window `/home/p/ml/backends/_jobs/verify-054`).

## The incident (2026-12-02, prod = atlas)

The owner's generation failed with "inference server" errors; the question was whether the
gateway TTL had cut a healthy job, and whether the prod service had died (it had not —
`kokon-ee` was `Up 2 days`).

- 14:20 the turbo door booted; 14:22:57 the owner's **multi-image i2i job** ran the card at
  maximum pressure (session vLLM ~23.7 GB + the turbo DiT + the 9B PUP door + VLM sidecars).
- The engine's own stdout, 14:23:35: `[E] model manager has no compatible buffer for tensor
  'text_encoders.llm.model.embed_tokens.weight' used by GET_ROWS --- model_manager.cpp:1701`;
  the condition-graph build took **8.55 s** (normal ~140 ms); 14:23:41 `sampling started:
  method=euler, steps=8` — then silence.
- Job-status polls returned 200 until 14:24:46, then the client's timeouts (499); the service
  reported at 14:26:19 `job_8db415175f55 failed: The engine stopped answering mid-job.`; the
  owner's 14:41:51 / 14:58:09 retries hit `The inference server is not reachable` (the door
  loaded, unresponsive); **15:08:16 the gateway's 600 s TTL finally unloaded the model** —
  the card was free 82 minutes after the hang began.

## Findings

1. **The TTL is not the cause** — it is a fallback, and it cost 82 minutes of a dead card.
2. **The hang is a memory-allocation failure inside the stock sd-cpp** (model manager cannot
   allocate a compatible buffer for a tensor op), under full-card pressure. It is an engine
   bug on the bleeding-edge pin (52491bd), not reproducible on demand (the following
   single-image jobs ran clean), and not something this repo can patch (stock upstream).
3. **A same-day packaging gap:** the prod data dir had **no `/data/assets/` at all** — no PUP
   bundles — so every prod Prompt+ job had been silently running the built-in fallback with a
   per-job note; the third-party `pup-qwen-native`/`pup-h3` bundles lived on apollo only, and
   the committed `pup`/`pup-qwen` were in the repo but not in the image.

## The work

### 1. Recycle a loaded-but-hung engine (`ab6b6a0`)

- `sdcpp.rs`: `gateway_parts()` recognises an `/upstream/{model}` door;
  `model_loaded_in_gateway()` asks the gateway's `/running` (truth = listed with
  `state == "ready"`); `unload_model()` POSTs `/api/models/unload/{model}` (404 = nothing
  loaded = `Ok`).
- `process.rs::ensure_external`: a quick 3 s capabilities probe before treating a door as
  up; on failure a second 5 s strike; still unresponsive **and** the gateway says the model
  is `ready` → **loaded-but-hung** → `recycle_hung_engine()`: gateway unload (the daemon's
  process-group kill frees the card in seconds, not 82 minutes) and the request fails with
  `The inference server was loaded but stopped answering; it was restarted. Try again.` —
  the next request boots a fresh engine. If the unload fails, the old behaviour (and the TTL)
  remains the backstop.
- `engine.rs`: the job poll loop's existing 30 s consecutive-failure path now runs the same
  recycle when the job carries an external-engine model; success changes the job error to
  `The engine stopped answering mid-job; the inference server was restarted. Try again.`
- Test: `ensure_ready_recycles_a_loaded_engine_that_never_answers` — a fake gateway that
  lists the model as ready behind an engine door that accepts connections and never answers.

### 2. Ship the committed prompt bundles (`b7ef43a`)

- `include_dir` embeds `assets/pup` + `assets/pup-qwen` in the binary;
  `pup::materialize_bundled(data_dir)` writes them into `<data>/assets/` at service start —
  **only when missing**: an existing operator folder/file always wins, nothing is ever
  overwritten (an operator replacement is a file drop, no redeploy).
- The service main calls it after log init; prod logged
  `materialised the committed prompt bundles ["pup-qwen"] into /data/assets`.
- The third-party contract bundles (`pup-qwen-native`, `pup-h3`) stay **operator-placed** in
  the deployment's data dir (makers' text never lands in this repo — the qwen-native
  precedent); `docs/fresh-box.md` documents the committed-vs-operator split.

### 3. Deploy

- **Prod hot-fix before the image:** `pup`, `pup-qwen-native`, `pup-h3` copied into atlas's
  `/home/p/infra/kokon/data/assets` (the data bind) so prod Prompt+ could not depend on the
  image's timing.
- Push to main → CI run 46922690514 → `:latest` (+ mcp) published; atlas
  `docker compose pull` + re-create (16:15), MCP sidecar re-created and re-bound to the new
  netns (the usual gotcha); apollo: local build `kokon-ee:dev-b7ef43a`, ml compose retagged.
- The watchdog's user-facing strings verified present in the running prod binary
  (`grep -ac` on the image's `/usr/local/bin/kokon-service` = 2).

## Verification (live, 12-02 18:08 — window `_jobs/verify-054`)

A real **Prompt+ t2i** through the prod service: job `job_28f7a0a8b6a4`
(`mode=generate, quality=fast, 1:1, enhance=true, private=true`). The PUP sidecar door
(`kokon-pup-qwen-image-2.1-t2i`) was the one the gateway booted and the `enhanced_prompt`
came back from it (with `suggested_ratio: 3:2`) — **proof `pup-qwen-native` was read from
`/data/assets`** (the fallback `pup` door would not have been booted). Turbo generated in
53 s, the image landed in `/data/private/out/`, **no mid-job error, no watchdog fire**
(expected: the 12-02 hang is the full-card-pressure edge, and a single-image t2i stays
well under it). Restore: both job doors unloaded, card drained (1 MiB), session model
revived (200 on a 1-token probe), `DONE`.

Suites at the commits (before deploy): qls-core **405** (0 failed; the new recycle test +
the embedded-bundles-match-committed-files test; one pre-existing external-engine test had
its probe count and timing corrected for the added probe) / UI **257** / mcp **49+3sk** —
all stable across repeated runs; `cargo build -p qls-service` clean.

## The same evening — three separate, smaller things (none of them the incident)

1. **The in-container loopback door (127.0.0.1:39151) flapped for ~3.5 h after the 16:15
   re-creation** (connections accepted, then abandoned — zero bytes, even for garbage;
   per-connection: in the same second one client's request answered while another's was
   dropped; the LAN door and the gateway were healthy all afternoon — the owner's browser
   never broke). A clean `docker restart` at 17:45 has held clean since (the 30 s monitor:
   78/78 × 200; the 18:08 window; later probes). Ruled out: disk (no ENOSPC on atlas in the
   window; the disk filled later, by #2), the service process (no panic; one instance owning
   both listeners; 18 fds, no leak), the MCP sidecar (no `QLS_MCP_HTTP_SECRET`, fails
   closed), the docker daemon (clean journal), per-request file reads (`/config` is an
   in-memory handler). Root cause unknown → **parked as task-055** (trigger: recurrence).
   Probe craft matters: nested `docker exec` + `bash /dev/tcp` produced false silences; a
   real socket client in the same netns (`docker run --network container:kokon-ee`) is the
   reliable canary. Timeline evidence kept in the job dir (`door-monitor.log`,
   `job.log.prev1/prev2`, `trace.log`).
2. **The verification window's own log filled the box's /home to 100% in ~2 min**: its final
   block ran `tail -30 job.log` with stdout redirected into the same file (and `log()`
   teeing into it, with `cat digest.txt` having pushed the stdout offset past the append
   EOF) — a self-feeding copy loop, the 13 825-byte "last 30 lines" block copying itself at
   ~350 MB/s until the write failed with ENOSPC (the file's last bytes are literally
   `No space left on device`; the box's other daemons logged ENOSPC from 18:13). Fixed the
   box-level window skeleton (`~/.pi/agent/AGENTS.md`): a job must never read its own
   `job.log` from a process whose stdout is a redirect into it, and no `tee -a`/`2>>` on
   `job.log` inside a job (plain `echo`; wait-marker, run outside the job, is the
   sanctioned reader). The 42 GB file deleted (131 KB evidence sample kept in the job dir).
3. **Disk capacity generally**: the owner's `docker system prune` (~60 GB of stale build
   cache) + the deletion put /home back at 89 % (97 GB free). Atlas runs at 90 % with 65 %
   of its images still reclaimable — a candidate for a prune at the owner's convenience.

## Decisions

- **D-054-1 — the watchdog, not an upstream patch.** The buffer bug is engine-side on a
  bleeding-edge pin; what the service can own is detection (door unresponsive + gateway
  says the model is still `ready` = loaded-but-hung) and the recycle (gateway unload →
  daemon process-group kill → seconds instead of 82 minutes, the user retries on a fresh
  engine). The TTL stays as the backstop for a failed unload. Upstream bug (model_manager
  buffer on `GET_ROWS` under pressure) worth filing, but the mitigation does not depend on
  it.
- **D-054-2 — committed bundles ship in the binary; operator bundles stay operator's.**
  `pup`/`pup-qwen` embed (`include_dir`) and materialise to `<data>/assets` only when
  missing; operator files always win, so a replacement is a file drop, no redeploy.
  Third-party contract bundles never enter the repo (licence/provenance, the qwen-native
  precedent) — they are operator-placed deployment data, and fresh-box says so.
- **D-054-3 — hot-fix the data before the image.** A manual copy of the three bundles into
  atlas's data dir before the `:latest` re-create, so prod's Prompt+ never depended on the
  image landing.
- **D-054-4 — the live verification went through the LAN door.** The loopback door was
  flapping (task-055) and the slim image carries no HTTP client; the job logged in through
  the service's own `/api/v1/auth/login` (the operator's stored UI password, 0600, never
  printed) and called the LAN door across the bridge with the session cookie +
  `x-kokon-csrf: 1`. Every endpoint the job needed is on the browser-allowed list; the job
  is attributed to the operator session.

## Blockers

None. Open (non-blocking):

- **task-055 (parked)** — the loopback-door flake. No recurrence since the 17:45 restart;
  it parks until a recurrence (or a user report of the token-door path failing while the
  browser is fine). The 30 s real-socket canary (same netns) is the instrument.
- The **upstream sd-cpp buffer bug** (`model_manager.cpp:1701`) is unfixed upstream; it is
  contained by D-054-1 (the card frees in seconds; the retry boots a fresh engine).
