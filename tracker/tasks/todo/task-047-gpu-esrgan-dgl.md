# task-047: GPU ESRGAN upscaling on the current doors — the DGL revival of #2404's casualty

**Parked (owner trigger, separate session; owner's ask: the 17-second GPU upscale).** Set up
2026-11-27, very late, from the 1b investigation during task-045.

## background

The service's ESRGAN enlarge calls `POST /sdcpp/v1/upscale` (synchronous, one-shot) — added
upstream in PR #2026 (commit `4dfe8f5`) and **deleted** in PR #2404 (commit `5b80e1f`,
"one context with on-demand model loading"; the sdcpp routes file lost ~427 lines in that
commit). All four doors on this box run the post-#2404 build (52491bd): capabilities still list
the upscaler models (`model: true`), but the `image_upscale` flag the service gates on
(`has_upscaler(name, true)`) is gone — so every enlargement falls back to Lanczos with the
honest note ("The engine box doesn't have that upscaler…").

The ESRGAN itself is alive in the build we run: it is a **DGL node**
(`src/dgl/models/image_upscale.{h,cpp}` — `ImageUpscaleModel` with ESRGAN + MoSR runners,
`upscale_image_tensor(model, tensor, w, h)`), and the current server exposes
**`POST /sdcpp/v1/dgl/jobs`** (graph source string → 202 job id + `poll_url`) with a
`--dgl-dir` and a file-access policy for model files. The makers ship a template for exactly
this operation: `src/api/templates/upscale.dgl` — `load_upscaler(model_path, tile_size)` →
`upscale(model, image)` → `{image}`. (Both paths under
`/home/p/ml/backends/stable-diffusion.cpp/` on the box.)

## design sketch (verify in the session)

- **`sdcpp.rs`:** a DGL client — POST the graph source to `/sdcpp/v1/dgl/jobs`, poll the job,
  fetch the result image (verify how the job result carries pixels: base64 vs file path vs
  media; `describe_dgl_result` in `async_jobs.cpp` is the reader).
- **`engine.rs::enlarge()`:** when the upscaler model is in caps **and** the door advertises
  dgl/jobs → run the DGL graph (model path = the upscaler file; `tile_size` per the template);
  keep the Lanczos fallback for doors/builds without DGL. The gate becomes "a `model: true`
  entry exists and the door advertises DGL" — current caps shape, not the dead `image_upscale`
  flag.
- **Notes:** restore the ESRGAN "enlarged with <name>" note on the success path; keep the
  Lanczos note on fallback; task-038's contract (engine's capabilities as arbiter) stays.
- **Measure in a GPU window:** the service's real enlargement factors (1.2–1.8× from the
  clamped-edit enlargements, and the explicit user upscale jobs up to 4×) — task-038 measured
  ~17.8 s for 4× on the older build; confirm the number on 52491bd.

## decisions

- **D-047-1 (owner):** CPU ESRGAN is not acceptable ("17 seconds vs minutes is unacceptable");
  the path must stay on the GPU and on the current stock build. DGL is that path. The
  290148d upscaler-door variant and an upstream PR (re-adding the one-shot endpoint) remain
  the fallbacks if DGL turns out infeasible — owner's call at that point.

- **D-047-2 (implementation, 2026-11-29):** the open questions resolved against the box's
  build (52491bd, re-verified in the checkout):
  - **Result delivery:** the DGL job result is `{type, outputs, media}`; each dict value of
    the script's return root that is an `image::encode` dict becomes a `media` entry
    `{name, mime_type, b64_json}` — inline up to 64 MiB (`describe_dgl_media`), an
    `error` instead above. No file paths, no upload: the input rides in the source as a
    `tensor::literal(dtype = "u8", shape = [3, w, h], data = "<b64 raw RGB, row-major, alpha
    dropped>")`. `sdcpp.rs::dgl_submit` + `JobResult.media` carry it.
  - **File policy:** `allowed_dgl_path` accepts a model file when its resolved parent is a
    registered model directory — `--hires-upscalers-dir` is one, so the
    door's own upscaler folder is reachable; the box names it in the config
    (`externalEngine.upscalersDir`, schema 20) and the file is its entry's name + `.pth`.
  - **Output size:** the `upscale` node applies the model's native scale (4x) only — an
    explicit `factor` argument is cross-checked and warns, not honored; there is no output
    size. The service keeps its existing stitch-then-resize flow (`Stitcher`), so
    non-integer real-world factors (1.2–1.8× enlargements) are unchanged: the model runs
    x4 on the tiles, the result is resized to the exact target as before.
  - **The gate:** `pick_upscaler` — the door lists the model (current caps shape,
    `model: true`) AND (the build advertises `dgl/jobs` with the folder named → DGL job;
    or the build reports the one-shot `upscale` → older builds, the bundled engine). The
    dead `image_upscale` flag no longer decides; the listed-but-not-runnable case gets its
    own note (fresh-box doc names the folder).
- **D-047-3 (the window, 2026-11-29)** — the acceptance window is a dash job-script pair,
  `/tmp/kokon047/window.sh` + `watch.sh` (both `sh -n` clean): (1) swap the gateway config
  so `qwen3.8-27b` leaves the registry (its alias, its set, its model entry — 32 lines
  commented; the swapped copy parses as valid YAML: 29 models, no dangling `v`), because
  the daemon resurrects registry models by re-running their cmd (11-03: three inside a pair
  window) and a successful config edit stops the loaded vllm, freeing the card; (2) load the
  H3 door through the gateway — readiness is its checkEndpoint `/sdcpp/v1/capabilities` (an
  sd door has no `/v1/completions`); (3) run three DGL jobs in the service's exact graph
  format — a 1024² tile, `tile_size = 768` (`planner::upscale_tile` on this 24 GB box),
  Superscale twice, MoSR once (the first of each model pays the load); (4) restore the
  config and revive vllm canonically (a 1-token `/v1/completions` that triggers the daemon's
  cmd and blocks until it answers); (5) write DONE last. YIELD rule in force: with vllm out
  of the registry, any vllm process appearing mid-window is a human reclaiming the GPU — the
  job dies cleanly, restores the registry, and leaves the healthy vllm alone (the 033 boot
  script *attaches to* a healthy instance on its port, so a later daemon boot cannot
  clobber a manual one). The session must be on `qwen-direct` for the window: that provider
  did not exist on this box (11-03's 18020 was the old layout); it was added to
  `~/.pi/agent/models.json` pointing at vllm's own port `127.0.0.1:9128/v1` (vLLM is
  keyless) — backup `models.json.pre-047`.

## acceptance criteria

- [ ] A DGL ESRGAN job runs on the current doors on this box (measured in a window;
  17-second-class at the service's real factors).
- [ ] The service's enlarge path uses it when the door supports it; notes honest on both
    paths; Lanczos fallback intact for doors without DGL; the `has_upscaler` gate corrected
    to the current caps shape.
- [ ] Tests (mocked dgl/jobs round-trip), suites green, docs updated (engineering-notes
    upscaler section, fresh-box upscaler pin).

## blockers

None. The window needs this session on qwen-direct first (the H3 door cannot share the
24 GB card with vllm, which serves this session — the protocol's yield rule) and the owner
to say go. The live end-to-end *through the service* (new image + an Upscale action) is
deliberately deferred to the post-048/049 image build: the direct-door measurement is the
acceptance criterion, and the service path is unit-tested.
