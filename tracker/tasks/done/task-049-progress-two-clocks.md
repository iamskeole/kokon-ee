# task-049: one job, two progress clocks — the card and the strip frame disagree

**Done 2026-11-29, night (with task-048; the upstream PR is ready when the owner sends it).**
Owner side-quest from 2026-11-28 ~03:35: screenshot evidence at 03:16 — the main stage card
showed **20 %** "Generating" while the timeline strip frame for the *same job* showed
**90 %**: "these should reference the same algorithm / math / estimate; if we figure out
this is some funky business in code and we find a fix for it, I think we should scope out
just this bit into a [PR] for upstream so we help them too."

## the mechanism (verified by code reading at setup time)

Both numbers were the same function — `jobPercent(job, clock)` in `src/lib/logic.ts`,
`elapsed / (elapsed + jobSecondsLeft)`, capped at 99 — but every UI element built **its own
private `JobClock`** inside `src/components/jobMotion.ts::useJobPercent`, and the clocks
started at different moments:

- **The main card** (`Stage.tsx :: Pending`, `useJobPercent(job, request, learn = true)`)
  used the persistent `cardMemory(job.id)` — but the card **only mounts while that version
  is on the stage** ("Looking at another version unmounts the card; coming back continues
  from where it is."). Its clock's `startedAt` was set by the first observation of that
  memory — if the card first mounted mid-job, the elapsed excluded everything before
  (queue wait, model load, prompt enhance).
- **The strip frame** (`Stage.tsx :: JobPercent`, `learn = false`) got a **fresh
  `CardMemory` per mount**, and it only renders while `job.status !== "queued"` — so its
  clock started when the job left the queue and counted the whole front through.
- `StickerRing` and `ShadowPhase` in `LayerDoc.tsx` and the lab's `JobPct`/`JobPill` had the
  same exposure.

At 03:16: the strip had been counting since the job left the queue (load + enhance +
generating so far) against a small remaining estimate → 90 %; the card had only been
mounted since generating began → small elapsed, large remaining → 20 %. Same job, same
math, **two private clocks that never agreed on when the clock started** — exactly why the
owner's hunch ("probably only or mostly related to queued jobs") was right: the bigger the
queue/load front, the bigger the split. Compounding, by design: `c.target =
Math.max(c.target, …)` (never goes down) and the 0.18/tick easing (a returning card chases
its target for a second or two).

## the fix (built 2026-11-29)

Both halves of the task's direction, in one file, no service change:

1. **One clock per job, shared by every consumer.** `useJobPercent` always takes
   `cardMemory(job.id)` (the fresh-memory branch is gone): card, strip frame, sticker ring,
   shadow phase and the lab's pills all tick the same memory, so they show the same number
   by construction (the easing lag remains, briefly, by design). `learn` now controls only
   the localStorage machine-pace learning and the forget-on-end; the shared memory dedupes
   that (the phase transition is stamped once, whoever sees it first).
2. **Anchor to the server's wall clock.** The check the task asked for: `JobView` *already
   carries* `started_at` — the service stamps it (RFC3339) in `run_job` the instant the job
   leaves the queue (`engine.rs`, status → `preparing`), and it serializes plainly (no new
   field, no protocol change, nothing fork-specific). The first tick of any consumer now
   sets `startedAt = now - (Date.now() - started_at)` — the instant the job left the queue,
   however late the viewer looked (and across a page reload). A job still queued (no
   `started_at` yet) starts its clock at the first non-queued observation, as before.

Kept, per the task: the monotone target and the easing ("only ever going up, counts
smoothly" is a deliberate UI choice, not part of the bug). `inRunning` (the no-step
fallback) keeps its first-observation semantics — the doors report steps, which is the
common path.

**Regression test** (`jobMotion.test.ts`, jsdom, no GPU): the tick body is extracted into
an exported pure `tickJobClock(card, job, now, learn, enhance, mem)` so a synthetic
timeline can drive it. Three tests: (a) a strip that ticks at t=31 s and a card that first
mounts at t=90 s on a job that left the queue at t=30 s — the card's elapsed is 60 s, not
0, and the two consumers' percentages agree within 1; (b) the **pre-fix behaviour
reproduced** — the same job, same instant, a consumer with its own private memory started
at its mount shows <10 % against the strip's >50 % (the 20/90 class, divergence >40);
(c) a job still queued has no anchor and starts at first non-queued observation.

## upstream scope (the owner's ask)

The entire diff is two stock upstream UI files — `src/components/jobMotion.ts` and
`src/components/jobMotion.test.ts` — with no service, engine or fork-specific entanglement
(`started_at` is the stock service's own field). **The upstream PR is these two files, as
is** (one commit per unit: the fix, the test — already committed that way here); the owner
decides when it goes out to `GabrieleLozupone/kokon`.

## acceptance criteria — all met

- [x] Card, strip frame, and sticker ring show the same percentage (±1, easing allowed)
  for one job across mount/unmount, regardless of when the viewer first looked at it
  (shared memory + server anchor; test (a)).
- [x] The vitest regression reproduces the divergence before and the agreement after
  (tests (a)+(b)).
- [x] The change is scoped as an upstream PR (two stock UI files; the owner decides when
  it goes out); the fork's diff is minimal (no service change — `started_at` already
  flows).

## decisions

- **D-049-1 (2026-11-29):** no new service field — `JobView.started_at` (stamped when the
  job leaves the queue, already in the JSON) is the anchor; the whole fix is UI-side, so
  the upstream PR needs no service half.
- **D-049-2 (2026-11-29; un-drafted by the owner 2026-11-30):** the PR is open and ready
  for review — `GabrieleLozupone/kokon#65`, from
  `iamskeole/kokon:one-clock-per-job` (the repo's old fork, unarchived for this; the branch
  is the fork's `88e586f` re-committed onto upstream master `0.13.0` as one plain commit,
  the two UI files only — the tracker files stay out of it). The CLA bot will ask
  `iamskeole` to sign on the PR (not on the allowlist). Not merged as of 2026-11-30.

## blockers

None.
