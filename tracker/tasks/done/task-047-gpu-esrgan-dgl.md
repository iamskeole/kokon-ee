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
- **D-047-3 (the window, 2026-11-29)** — the acceptance window is a **foreground** job
  (owner correction: this box's protocol runs it as a direct child of the agent's turn —
  the agent produces no tokens while it runs, nothing is in-flight for vllm, the router
  may evict it; the gateway brings each model up when a request asks; the harness injects
  the script's output and wakes the session when it exits. `qwen-direct` was a legacy
  11-03 artifact — ports are gateway-assigned here, the session stays on the gateway's
  `qwen`; the provider I had added was removed). `/tmp/kokon047/window.sh` (dash, `sh -n`
  clean): (1) swap the gateway config so `qwen3.8-27b` leaves the registry (its alias, its
  set, its entry — 32 lines commented; the swapped copy parses as valid YAML: 29 models,
  no dangling `v`), because the daemon resurrects registry models by re-running their cmd
  (11-03: three inside a pair window) and a successful edit also stops the loaded vllm,
  freeing the card — the swap is *verified* by polling `/v1/models` until the model
  disappears (a rejected edit leaves the last-good config live and the window fails fast
  with a journal tail); (2) load the H3 door through the gateway — readiness is its
  checkEndpoint `/sdcpp/v1/capabilities` (an sd door has no `/v1/completions`); (3) run
  three DGL jobs in the service's exact graph format — a 1024² tile, `tile_size = 768`
  (`planner::upscale_tile` on this 24 GB box), Superscale twice, MoSR once (the first of
  each model pays the load); (4) restore the config, confirm the daemon re-accepts it, and
  revive vllm canonically (a 1-token `/v1/completions` that triggers the daemon's cmd and
  blocks until it answers); (5) write DONE last, digest in the injected output. YIELD rule
  in force: with vllm out of the registry, a *new* vllm PID mid-window is a human
  reclaiming the GPU (the daemon's own stop of the old instance is excluded by the
  pre-swap PID list) — the job dies cleanly, restores the registry, and leaves the healthy
  vllm alone (the 033 boot script *attaches to* a healthy instance on its port). `fail` and
  a TERM/INT/HUP trap both restore the config and kick a detached (setsid) revival, so the
  marker means "the runtime is back"; a minimal setsid backstop (`watch.sh`, protocol item
  3) acts only if the window is hard-killed without restoring.
- **D-047-4 (window result, 2026-11-29)** — PASS. Measured on the H3 door (52491bd), one
  1024² tile → 4096² PNG, `tile_size = 768`, inline media: Superscale 30 s cold / 28 s
  warm, MoSR 7 s — the 17-second-class GPU upscale is back (the 11-27 one-shot figure was
  17.8 s on the old build; the DGL path adds the job round-trip). The window first hit a
  real gap in this build: `configure_server_file_access` (examples/server/async_jobs.cpp)
  copies the DGL context's file-access policy *before* `--hires-upscalers-dir` (and
  `--lora-model-dir`) are added to it, so a DGL graph gets `file model read denied` for
  the upscaler (job `job_1a226e9a502_00000000`, first window). Box-side stopgap (committed
  in the ml repo, all four kokon image doors): the folder is also named as `--model-dir`,
  which is exactly what the DGL policy admits (the flag is policy-only in this build).
  Durable path: a small upstream PR to `leejet/stable-diffusion.cpp` moving the two
  enrichment steps before the `workspace_file_access = policy` snapshot (owner to file it;
  the box flag then becomes a harmless duplicate until the doors are rebuilt on the fix).
- **D-047-4a (PR material, 2026-11-29 — MERGED)** — **`leejet/stable-diffusion.cpp#2466`
  was merged by leejet on 2026-11-29** (merge commit `52e1a658`; the fix is verbatim on
  current master, which has since moved to `0c27f95`). Filed from
  `iamskeole/stable-diffusion.cpp:fix-dgl-file-policy-snapshot` (commit `f7361d4`).
  Repo note (corrected after the filing): `leejet/stable-diffusion.cpp` and `leejet/ggml` are
  **two separate repos** (the app, and the ggml tensor library it sits on) — for a short window
  GitHub served the app URL as a redirect to `ggml` while the author swapped names, which is
  how this pair looked like one renamed repo; the names are back (app =
  `stable-diffusion.cpp`, our box `origin`). The fix is a one-statement move: the
  `workspace_file_access = policy` snapshot goes *after* the three enrichment steps. Safe because
  the only other readers of the snapshot read `.output` (the media view endpoint, `main.cpp:157`,
  `routes_sdcpp.cpp:354`), which is initialised identically either way. Patch (against `3d0df00`,
  `examples/server/async_jobs.cpp`):

  ```diff
  @@ configure_server_file_access
       policy                       = {get_model_roots(params), output_root, {}, {}};
  -    models.workspace_file_access = policy;
       for (const auto* directory : {&config.lora_model_dir, &config.hires_upscalers_dir})
           if (!directory->empty())
               policy.models.push_back(make_model_root(fs::u8path(*directory), false));
       for (const auto& entry : config.embedding_map)
           policy.configured_files.insert(model_path_key(fs::weakly_canonical(fs::absolute(fs::u8path(entry.second)))));
       add_startup_model_sources(policy, config);
  +    // The DGL context gets a copy of the policy: take the snapshot after the
  +    // enrichment, or graphs cannot read from --lora-model-dir / --hires-upscalers-dir.
  +    models.workspace_file_access = policy;
  ```

  Proposed PR — title: `fix(server): snapshot the DGL file-access policy after the directory
  enrichment`; body: "The DGL context's file-access policy is a copy of `models.file_access`
  taken in `configure_server_file_access` before `--lora-model-dir` and `--hires-upscalers-dir`
  are added to it (and before the embedding-map / startup-model enrichment). A DGL graph that
  loads a model file from those directories (e.g. an `upscale.dgl` job loading an upscaler `.pth`)
  fails with `file model read denied`, while the same file reads fine through the regular
  context, which references the enriched policy. Take the snapshot after the enrichment so both
  contexts allow the same paths; the media view endpoint only reads `.output` from the snapshot,
  which is unchanged." Evidence if asked: our box hit it on `52491bd` (DGL upscale job denied
  the `--hires-upscalers-dir` file; naming the folder as an extra `--model-dir` fixed it, since
  `get_model_roots` runs before the snapshot), and the box-side stopgap rides on that. The PR
  title/body above were used verbatim for #2466. (Filing detour, if it matters: a stale
  pre-history-rewrite `iamskeole/ggml` fork and a GitHub fork-endpoint move, `/fork` → `/forks`,
  had to be worked around; the owner deleted the stale fork on request — its 15 branches are
  preserved in the private `iamskeole/ggml-branch-archive`.)
- **D-047-4b (post-merge, 2026-12-01)** — the box is still on the `52491bd` build with the
  `--model-dir` stopgap, which stays correct on *either* side of the fix (on the fixed build the
  folder simply appears in the policy twice) — so nothing is broken and nothing is urgent. The
  merge is the trigger for the pin move, when the owner kicks it: rebuild the four image doors
  on current master (incl. `52e1a658`), drop the stopgap line from the door scripts, and run one
  DGL upscaler window on the new build *without* it as the proof. The box checkout is
  `origin = stable-diffusion.cpp`; the ml pin and the engineering-notes gap note update in the
  same pass.

## acceptance criteria

- [x] A DGL ESRGAN job runs on the current doors on this box — measured in the 11-29
  window on the H3 door: Superscale 30 s cold / 28 s warm, MoSR 7 s per 1024² → 4096²
  tile (D-047-4); outputs decoded and pixel-verified.
- [x] The service's enlarge path uses it when the door supports it; notes honest on both
    paths; Lanczos fallback intact for doors without DGL; the `has_upscaler` gate corrected
    to the current caps shape (`pick_upscaler`).
- [x] Tests (mocked dgl/jobs round-trip), suites green, docs updated (engineering-notes
    upscaler section incl. the 52491bd policy gap, fresh-box upscaler pin + `--model-dir`).

## blockers

None — done, and the D-047-4b follow-up is done too (executed 2026-11-30 on the owner's
word): the box rebuilt to `0915ceba` (the 2026-12-01 tip, first build carrying the merged
`52e1a658`), the `--model-dir` stopgap dropped from all four image door scripts, and the
proof window ran without it — card at 4 MiB before the job, so the H3 door cold-loaded on
the new build; MoSR, 8.9 s, 1024² → 3840², MAD 18.35 vs a plain 4× Lanczos, no denial
note; vllm revived (1-token 200 in 76 s) before the marker. Rollback binaries kept as
`build/bin/sd-server.bak-52491bd` / `sd-cli.bak-52491bd`; the ml pin and the docs gap note
updated in the same pass.
