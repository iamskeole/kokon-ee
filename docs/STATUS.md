# Status

**Updated 2026-12-17.** This page is the fork's view. The upstream project's status (its
releases, its issues) is the origin's; the working state **of this fork** — what is in
progress, next, the parked triggers — is [tracker/STATUS.md](../tracker/STATUS.md), which
supersedes this page, and the current task is always the oldest file in
[`tracker/tasks/todo/`](../tracker/tasks/todo/).

## What this fork is

Kokon EE: the Kokon service unbundled from its bundled engine. One custom layer — the
service (this repo) — plus stock upstream engines (stable-diffusion.cpp, llama.cpp,
vision.cpp) scheduled by the box's gateway. The product is the box: the Docker image
(service + browser UI + MCP), `config.json` pointing at the gateway's entrypoints, and
the prompts.

- The split-box deployment (service box + engine box) is the supported shape:
  [docs/fresh-box.md](fresh-box.md), [docs/service-on-prod-box.md](service-on-prod-box.md).
- The lab (segment, matte) runs on the service box through the `kokon-vision` door or
  in-process; the browser never runs a model.
- The vision.cpp server is upstreamed as a PR
  ([Acly/vision.cpp#25](https://github.com/Acly/vision.cpp/pull/25)); until it merges,
  the fork's pinned build (ml repo, `backends/kokon-vision`) carries it.

## Recently shipped on this fork

- 12-17, late: **quality presets on large references stop freezing — the prompt
  enhancer no longer rides along during sampling** (task-059, the H3 pattern). On
  both qwen flavors the enhancer now runs first on its own and is evicted before
  the engine samples; the engine state keeps only the small vision door of the
  chat flow. A 4 MP render with the enhancer still resident — the shape that sat
  at ~95 % of the card and froze with no progress at all — can no longer occur,
  and the 24-hour enhancer retention is back to the normal 10-minute TTL. Cost:
  a job that catches the enhancer cold pays its few-second boot out in the open
  instead of hidden under it. Klein's enhancer co-residency (a designed feature)
  is untouched. Both qwen flavors were proven in the window and the owner's own
  retry on the new config completed clean.

- 12-17: **the engine pin moves to the upstream buffer fix, and the Dec-02 failure class is gone.**
  The box's stock stable-diffusion.cpp doors rebuilt from 0915ceba to b2e5f28b (upstream
  PR #2498): a mid-generation “no compatible buffer” under full-card pressure — the failure
  behind the Dec 2 and Dec 17 quality-job deaths (the engine logged it, stayed up, and kept
  serving a dead job) — no longer occurs: the Dec-17 shape re-ran on the new build and
  started sampling clean, zero such errors (the old binaries stay on disk for a one-command
  rollback). What remains on this 24 GB card is a different, pressure-only problem, not
  that one: a 4 MP render with the prompt-enhancer still resident sits at ~95 % of the
  card and can freeze with no progress at all — 1 MP-class jobs (the balanced preset)
  are unaffected and complete. The fix for the 4 MP case is the enhancer↔engine
  exclusivity work (task-059, now in the queue); the still-open “the engine reports ready
  before it is loaded” false-positive is filed as upstream issue #2633. Until that work
  lands, a quality-preset job on a large reference can still fail — balanced is the shape
  that works tonight.
- task-054: **a hung engine recovers in seconds, and a fresh deployment ships its committed prompt bundles.**
  A generation can still hit the engine's own failure mode (a buffer allocation the stock
  engine cannot make under a fully-loaded card — it then stops answering mid-job; the
  buffer class itself is fixed upstream as of 12-03 and verified gone on the 12-17
  rebuild — the watchdog stays the backstop for the residual class, a loaded door that
  freezes at the card's VRAM ceiling with no progress, which the 12-17 4 MP run
  re-confirmed). The
  service now recognises that state (the engine's door loaded and registered, but silent) and
  recycles it through the box's gateway: the user sees “The inference server was loaded but
  stopped answering; it was restarted. Try again.”, the card frees immediately instead of
  waiting out the engine's idle timeout, and the retry runs on a fresh engine. A deployment's
  data dir also receives the committed prompt bundles automatically at start (existing files
  always win, so an operator replacement is a file drop, no redeploy) — a fresh box no
  longer runs Prompt+ on the built-in fallback without knowing why.
- task-053: **the Projects tab on a phone's older WebKit** — on the owner's iPhone 11 Pro
  (iOS 18 generation, the home-screen app) the card titles rendered at their full length —
  untrimmed, overlapping the neighbouring card — and that overflow gave the list a horizontal
  scroll it should never have. The identical build renders correctly on the iPhone 12 mini
  (iOS 26), so the fix removes the implicit steps in the title's width chain (explicit block
  width on the title and sub, a capped card, and the list clips sideways): the layout no
  longer relies on a WebKit step that older engines drop. The 11 Pro's re-test on the new
  image confirms it.
- task-052: **the Reference detail row is Auto** — it used to be 1 MP / Full
  (1 MP the default: a calibration from the 16 GB era, which on this 24 GB box
  unknowingly gave the model a 1 MP downscale of your photo on ordinary edits). It
  is now **Auto / 1 MP / Full**: the planner gives the model the source at full
  size whenever the card's GPU budget allows it without shrinking the render, and
  falls back to the 1 MP copy when it doesn't — so a normal photo edited at its own
  size goes to the model as is, while a 16 MP photo still gets 1 MP detail so its
  render keeps its size. The row shows what the current plan actually got
  ("(1 MP now)" / "(Full now)"); picking 1 MP or Full still overrides, for the
  session, exactly as before.
- task-050: **a queued job runs the model it was submitted with** — a model switch used to
  move the whole queue: a job's model-shaped decisions all re-read the *active* model at run
  time, so a matrix submitted across several switches ran mostly on the last one picked (the
  presets still varied — they ride in the request). A job now pins the pipeline it was
  submitted with (the model, its sidecar doors, its prompt bundle); switching changes only
  what the *next* submit picks up, and the job card names each job's model so the queue
  shows it. The gallery record keeps the model the job's own door reported, not whatever a
  mid-run switch made the shared engine report.
- task-043: **H3's UI data and honest estimates** — the owner's three post-042 questions
  (with screenshots): (1) does the UI cap H3 at 16 refs? The service did (the row's cap),
  the UI didn't — it read the stale qwen profile (10). The /config reply now carries the
  active model's derived row (`activeModel`), and the UI's refs cap and the quality-preset
  labels read from it: H3 shows ~4 MP / ~8 MP / **native 16 MP · slowest** instead of the
  qwen strings, and 16 refs; (2) the "native 2K" preset label was a hardcoded qwen story —
  the presets now follow the model's own tiers (the qwen triple keeps its historical
  labels; the native mark follows the model's top resolution tier, the size menu's rule);
  (3) the ~2 m 9 s / ~9 min estimates came from the qwen-calibrated time model run at
  Turbo's 8 steps with qwen's sigmas, scaled by a qwen-learned machine factor — for H3 the
  plan now is the job (the door's 6 steps, its built-in schedule, no sigmas of its own),
  the speed book calibrates **per model**, and on a split box whose GPU the service cannot
  see the uncalibrated estimate hides ("time known after the first image") until the
  model's own first measured job.
- task-042: **H3's card, enforced** — the PE's reply is now grammar-constrained per
  request (the makers' strict JSON schema, the card's thinking parameters per request),
  the door sized to the card's 16-reference maximum (`-c 65536`, measured 41.3k prompt
  tokens at the max), the picker entry gained its capability flags — no brush (the H3
  card has no mask path; a mask sent through the raw API is dropped with a note) and its
  own resolution list with a true **4K / native 16 MP** tier (new `4k` mode) — and the
  H3 contract itself now keys on the bundle family, not the model id. MTP on the PE is
  ruled out at the source (the makers' release ships no MTP head).
- task-051: the upscaler runs on both boxes through the service (apollo's config carried
  no upscaler-folder key, so every upscale was a silent CPU Lanczos — the owner's 1–2 s
  "slight improvement"); `/status.upscaler.available` is the runnability decision and
  the Upscale sheet follows it — it names the upscaler when it will run and reads
  Lanczos only when it really won't.
- task-041: **MiniMax H3 Image** as a picker entry — the makers' 6-step/no-CFG recipe at
  up to 16 MP (measured to fit a 24 GB card at 4096²), its Prompt+ door the makers' own
  PE fine-tune GGUF (one VLM door serves t2i and edit; the two big doors take turns on
  the card through the gateway's eviction dance), and the 9B Qwen PUPs confirmed as the
  Qwen 2.1 pipeline's own (they don't speak the H3 caption contract). The default model
  is unchanged.
- task-037: the `kokon-vision` lab door, the in-process lab, the service's 2×2 capability
  matrix, the vision.cpp server PR.
- task-038: upscalers on the engine box (the split box asks the engine, not the service).
- task-031: the chaff cut — the product is the box. The standalone app (Tauri shell, Mac
  engine, in-app updater, bundled engine management, the setup wizard, the release and
  marketing machinery) is out; what remains is the service, the browser UI and the MCP.
