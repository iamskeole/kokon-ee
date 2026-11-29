# task-051: the upscaler never runs on apollo — the engine box's folder is unnamed in the service config; the Upscale sheet always claims Lanczos

**Owner's report (2026-11-29, ~16:15 box time, on apollo = 192.168.0.202):**
"selected a low res image, upscaled and although there seems to be some slight visible
improvement, it was almost instant eg 1-2 seconds so my hunch is its falling back to cpu /
lanczos and not the upscaler selected, which speaking of which i have no idea whether
selecting there works or how it interacts with the recent task we completed to make
upscalers work via the gateway / gpu." Screenshots: the Upscale sheet (7680×7680 custom,
button disabled) and Settings' upscaler picker with **MoSR (experimental)** checked.

## diagnosis (the owner's hunch was right)

The three jobs from that session (`job_bedc578fcfac` 128²→1024², `job_5db5e14ad97d`
128²→3840², `job_176207ae1c19` 1024²→3840² — 0.19 s / 0.72 s / 1.43 s) all carry the
exact fallback note:

> "The engine box has that upscaler, but this build of its engine can't run it (name its
> upscaler folder in the config, see the fresh-box doc); enlarged with Lanczos."

Every enlargement is a plain in-process Lanczos resize; the GPU never ran.

**Root cause — a config gap, not a code gap.** Task-047 made the current builds
(52491bd, post-#2404: the one-shot `/sdcpp/v1/upscale` is gone) run the upscaler as a
**DGL job** on the door. `pick_upscaler` (engine.rs) requires three things: the door's
capabilities list the model, the build advertises `/sdcpp/v1/dgl/jobs`, **and the config
names the door's upscaler folder** (`externalEngine.upscalersDir`, schema 20, an additive
key the migration never auto-fills — it cannot know the engine box's path). Apollo's live
config has the first two (the door's boot script names `--hires-upscalers-dir
/home/p/ml/models/sd-cpp/upscalers` plus the 52491bd `--model-dir` stopgap; both `.pth`
files are there) but **no `upscalersDir` key** — so `pick_upscaler` returns `None` and
everything falls back to Lanczos, with the (correct) note. Atlas' config (the family box,
H3 door, Superscale-SP) **does** carry the key (`/home/p/ml/models/sd-cpp/upscalers`,
written 11-29 13:38 during the 047-era work) — atlas would work; apollo never got it.

**Secondary — the Upscale sheet's wording (UI).** `UpscaleMenu` (Stage.tsx) computes its
`via` line from `noEsrgan = status.server.upscale === false` **first** — the one-shot
endpoint flag that #2404 deleted from every current build. On any current build that flag
is false, so the sheet always reads "Lanczos: a few seconds, adds no new content." even
when `status.upscaler.available` is true and the selected model is about to run on the
GPU. (In the owner's session it was both: the sheet said Lanczos and the job did Lanczos —
for different reasons.)

**Tertiary — `/status`'s `upscaler.available` is a listing check, not a runnability
check.** External mode reports "the door lists the model" (`upscaler_on_engine`) but not
whether the service can run it (named folder + a build that has a runner). After the
config fix the two agree on this box, but remove the key again and status would claim
available while every job falls back with the confusing note.

**Also open from task-047:** "the live end-to-end through the service runs with the
post-048/049 image build" — never executed (047 measured the DGL graph against the door
directly). This task runs it, on both services.

## the fix (this task)

1. **Apollo's live config:** add `externalEngine.upscalersDir =
   /home/p/ml/models/sd-cpp/upscalers` through the service's own config write (the same
   path the UI's Settings uses — it proves that path preserves the key, including across
   a model switch). The door's folder on this box; atlas keeps its (identical) value.
2. **`/status` (api.rs):** `upscaler.available` in external mode becomes the runnability
   decision the job path makes — the door lists the model **and** (the build reports the
   one-shot `upscale` or the config names the folder). Extracted to a pure helper with
   unit tests; the bundled branch stays byte-identical. Add `external` to the status'
   upscaler object so the UI can tell the modes apart.
3. **`UpscaleMenu` (Stage.tsx):** scope the `noEsrgan` (old bundled build) gate to the
   bundled mode; on an external engine the sheet follows `available` — the model's label
   when it will run, "Lanczos" only when it really won't, "Lanczos until it answers"
   while unqueried. The sheet's "a few seconds" copy stays (it is the model's promise,
   not the fallback's).
4. **docs/service-on-prod-box.md:** the config-seeding section names
   `externalEngine.upscalersDir` (it is how atlas got its key only by accident of the
   047 session; a future handover must not miss it). Fresh-box doc already carries it.
5. **Live end-to-end (the 047 follow-up), one GPU window on apollo** (foreground form per
   this box's protocol; vllm out of the registry for the window, canonical revival,
   marker last): the active door (qwen-image-2.1-full) loads through the gateway, then
   - **apollo's service** runs a real quick-upscale job (1024² → 3840², MoSR): assert the
     result's `pipeline.enlarged_with` is the MoSR name (not "Lanczos"), the job took the
     seconds-of-a-model not the 1.4 s of a resize, and the pixels differ from a Lanczos
     resize of the same source;
   - **atlas's service** runs the same shape against the same already-loaded door through
     the same gateway (its Superscale-SP selection): the split-box path, zero extra GPU
     churn; the test input + result are cleaned from atlas afterwards.
6. **Image rebuild + atlas sync** (owner's request): the UI/status change ships in the
   rebuilt image; apollo takes it locally, atlas by the documented path (CI publish on
   push, `docker compose pull && up -d`, the MCP sidecar re-created to re-bind its
   netns).

## decisions

- **D-051-1:** the config key is an ops fact (the engine box's folder), set on the live
  box through the service's config API — never a default in the migration (the service
  cannot know the box's layout, and a wrong guess would fail obscurely inside the DGL
  job). The prod-box doc carries it for future handovers.
- **D-051-2:** the sheet's honesty comes from the status' runnability decision, not a
  second query in the UI — one arbiter (the service), the same inputs as
  `pick_upscaler` (the live dgl probe stays in the job path; status uses the cached caps'
  one-shot flag + the named folder, which agree on every build that exists).

## acceptance criteria

- [ ] Apollo's live config names the door's upscaler folder; a new quick-upscale job on
      apollo's service enlarges with MoSR on the GPU (measured in the window), no
      "can't run it" note, and the result differs from a Lanczos resize.
- [ ] Atlas' service (family box, H3 door, Superscale-SP) runs the same shape through the
      same gateway in the same window; its test artifacts cleaned.
- [ ] `/status.upscaler.available` reflects runnability (unit-tested); the Upscale sheet
      names the upscaler when it will run and says Lanczos only when it won't.
- [ ] Docs updated (prod-box config section); suites green (qls-core / UI / mcp).
- [ ] Rebuilt image deployed on apollo and synced to atlas (sidecar re-bound); vllm
      revived and healthy after the window; tracker closed.

## blockers

None.
