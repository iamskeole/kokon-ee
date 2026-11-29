# task-050: a queued job runs the model it was submitted with, not whichever model is active when it starts

**Owner's report (2026-11-29 evening, testing the four-task-run image on a fresh project):**
"when queuing image generation, the model chosen defaults to whatever the latest was chosen
instead of the model chosen at the time of submitting the job. eg i started a new project to
test out the latest code changes. my intention was: submit the same prompt, without prompt+,
varying model and quality preset. so goal was to submit 12 jobs: one of each four models by
one of each quality presets. … first eg set qwen image 2.1 turbo as the model, fast preset.
then keep model, change to balanced preset, then finally quality preset. fourth generation was
changing from turbo to qwen full, then again varying quality presets and so on until all
scenarios were submitted, ending with h3 image as the model and quality as the preset. but at
some point all generations were on h3 image at what appeared to be different resolutions so my
read is the job 'remembers' the quality preset it was submitted with but sends whatever model
is active at the time instead of what was active on submittal."

## the mechanism (verified by code reading at setup)

A job snapshots its **request** at submit time (`Engine::submit`, `engine.rs`) — prompt, mode,
quality, resolution, references, seed — but never the **pipeline**. Everything model-shaped at
run time is re-read from `Engine::config()`, i.e. the *currently active* external engine:

- `run_job`: the inpaint-capability gate (`cfg0.external_engine.model`), planning
  (`effective_rec` = the active model's row — so the *preset's area* follows the active
  model's card), the `model_loaded` check (the active `model_name`), and above all
  `server.ensure_ready(&cfg)` — that is the load trigger: the gateway is asked for whichever
  door the **active** config names, and evicts whatever it must. The sample overrides, the VLM
  doors + prompt bundle (`enhance_prompt`) and the H3 contract all key off the same config.
- `save_result`: the gallery record's `external_model` is written from
  `cfg.external_engine().model` (the active one, not the one the job ran), and the record's
  `model` comes from the shared `server` caps, which a concurrent `/models/switch`
  (`switch_external_caps`) overwrites.

So a matrix submitted across four switches runs each job on the door active when the job
*starts*; the last switch (H3) ends up owning most of the queue. The quality preset rides in
the request, so the resolutions still vary — exactly the owner's read. The gateway is
innocent: it faithfully loads what the service asks for; the service asks for the wrong door.
The bug is in the service, not the box.

## the fix

**A job carries its pipeline.**
1. `Job` gains `pipeline: Option<ExternalEngine>` — the active external engine captured at
   submit (`submit` fills it from the config; the raw API and the UI send nothing new —
   D-050-2).
2. `run_job` builds **the job's config** once at the top — the box config as it is when the
   job starts, with `external_engine` replaced by the job's pipeline — and uses it for every
   pipeline-level decision: the inpaint gate, planning (`effective_rec` gains a `model`
   argument — the job's), the door-cap probe, the `model_loaded` check, `ensure_ready` (the
   gateway now loads the job's door, evicting whatever else sits there — the matrix's
   load/evict dance is the gateway's designed job), the sample overrides, the VLM doors +
   bundle, the H3 contract, the VAE tile pin, the speed-calibration key. Box-level settings
   (VRAM, upscaler, LoRAs) keep applying as-is at start — the operator's fixes reach still-
   queued jobs; only the pipeline is pinned to submittal (D-050-1).
3. `save_result` records the job's pipeline (`external_model`, the sample values) and the
   job's own door's reported name — not the shared caps a mid-run switch overwrites.
4. `JobView` gains `model` (the job's model id; absent for bundled engines) and the job card
   shows it — the queue is where the confusion happened. `/models/switch` keeps its meaning:
   it picks the pipeline for *future* submits; jobs already queued keep their own. An OOM
   retry re-queues the same job object, so its snapshot rides along. The MCP's pre-job
   re-alignment (`QLS_MCP_MODEL`) is unchanged and stays correct (it switches, then submits;
   the submit now pins what it just chose).

## acceptance

- [x] `cargo test -p qls-core`: a job submitted under pipeline A runs on A after the active
      model is switched to B — proven end-to-end against a two-door mock gateway (the request
      lands on A's gateway path, the record's `external_model` is A, B's door never sees a
      request); plus a unit test that `submit` captures the snapshot and a switch leaves it
      untouched; plus the existing suites green.
- [x] The card shows the job's own model; the gallery record's `external_model`/sample
      reflect the job's pipeline, not a concurrent switch.
- [x] `npm test` and `cd mcp && npm test` green; `tsc` clean.
- [x] Docs: `http-api.md` (the switch's effect on queued jobs; the job's `model` field);
      `engineering-notes` where the switch/queue interplay is described.
- [x] The image is rebuilt and deployed on this box (apollo), per the release rule
      (clone → docker build → compose up) — the owner's re-run of the 12-job matrix is the
      live acceptance.

## done (2026-11-29, night)

Shipped as `kokon-ee:dev-b1814fc` (apollo, ml compose points at it; the pre-fix build stays
as `kokon-ee:dev-h3` for rollback). Verified live on the dev instance with the active model
`kokon-h3-image`: a submitted job's `JobView` carries `"model":"kokon-h3-image"`, and its
finished record keeps `model:"model-Q4_K_M.gguf"` / `external_model":"kokon-h3-image"`
(the door's own report, from the job's own caps — the shared-caps overwrite the 2026-11-12
switch race was about is gone). Suites: qls-core 397 (was 395; the two new tests), UI 256,
MCP 49. No GPU was touched by any of this: the live check was an upscale job (plain resize)
and the e2e test runs on a mock; the vllm + gateway co-tenants were verified unharmed after
the container recreate. The owner's matrix re-run (their window) is the final word: each of
the 12 jobs now runs the model it was submitted with, the card says which, and a mid-queue
switch moves only future submits.

## blockers

- none (code-level; the live matrix re-run is the owner's)

## decisions

- **D-050-1 (2026-11-29):** the pipeline is pinned to **submittal**; box-level settings apply
  at **run start**. Rationale: the model pick is the user's per-job intent; the box's numbers
  are the operator's and a fix should reach jobs still queued.
- **D-050-2 (2026-11-29):** the raw API cannot name a model in the submit body. The picker's
  active entry is the only source of the pipeline (the service fills the snapshot); the MCP
  keeps its pre-job switch. Rationale: letting any client steer a job at any door would make
  the picker advisory, which breaks the "we pick the best model, the user picks nothing"
  contract.
