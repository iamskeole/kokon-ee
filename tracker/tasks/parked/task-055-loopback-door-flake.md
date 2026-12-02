# Task-055 (PARKED — trigger-based) — the in-container loopback door (127.0.0.1:39151) flakes: connections accepted, then abandoned

**Created:** 2026-12-02, evening — found while running the verify-054 live verification
after the 16:15 container re-creation on atlas. **Do not start this task unless the trigger
below is real.**

## What is known

- ~16:15–17:45 on 12-02 the loopback token door on atlas intermittently **accepted TCP and
  never answered** (connect OK, zero bytes — even for garbage input; no 400/401 either).
  The LAN door (0.0.0.0:39152, via the bridge and via nginx) and the gateway were healthy
  the entire afternoon — **the owner's browser never broke**. The flake was
  **per-connection**: in the same second, one client's request was answered while another's
  was dropped (a 30 s monitor via a separate container in the same netns kept getting 200s
  through the windows where in-container probes got silence).
- A clean `docker restart kokon-ee` at 17:45 has held clean since: the 30 s monitor
  (78 samples), the 18:08 verification window, and later probes — all 200s in <70 ms.
- Ruled out with evidence (task-054, "the same evening"): disk (no ENOSPC on atlas in the
  window — the disk filled later, and by something else); the service process (no panic; a
  single instance owns both listeners; 18 fds, no leak; `/proc/net/tcp` showed both
  listeners from the start); the MCP sidecar (it shares the netns but has no
  `QLS_MCP_HTTP_SECRET` and fails closed — it cannot be the client); the docker daemon
  (clean journal on atlas); per-request file I/O (`/config` is a pure in-memory handler —
  `s.engine.config()`).
- **Probe craft matters:** nested `ssh → docker exec → bash /dev/tcp` produced false
  silences (quoting/timeout artifacts of the harness, at least in part). The reliable
  canary is a **real socket client in the same netns** —
  `docker run -i --network container:kokon-ee python:3.12-alpine` with a tiny
  `socket.create_connection` + `recv` probe (pattern in the verify-054 job dir).

## Candidate hypotheses (unproven)

- **A per-connection task/waker loss in this build's tokio/axum path** — the spawned
  per-connection task stops being polled (a lost waker), so the connection sits accepted,
  its request bytes consumed (or unread), with no response, while other connections on
  other workers serve fine. Consistent with the per-connection, same-second pattern and
  with a clean restart clearing it.
- **A start-state race after the `up -d` re-creation** — the flake window began right at
  the 16:15 re-creation, but it lasted 3.5 h, far longer than an initialisation race; and
  the 17:45 plain restart (same code) was clean immediately. Unproven either way.
- **The shared netns (the MCP container)** — no mechanism found; it is the odd one out in
  the topology and the only thing the restart changed besides the service process.

## Trigger (when this stops being parked)

A recurrence: in-container (or any token-door) calls to `127.0.0.1:39151` stall while the
LAN/browser path is fine — e.g. a 30 s real-socket canary in the service's netns shows a
dead window, or a user reports the API-token path failing while the browser works.

## First moves

1. Confirm with the canary pattern; keep a timestamped timeline in a job dir (the
   verify-054 `door-monitor.log` is the reference).
2. Pin the exact tokio/axum/hyper versions in the image build and check that combination
   (and the container's kernel) for known waker/worker-pool bugs.
3. Try to reproduce under load (connection hammer + concurrent job polling); watch
   worker-thread saturation (the container's cpuset/CPU quota on atlas).
4. If it reproduces, report upstream with the timeline, versions, and the netns detail.
