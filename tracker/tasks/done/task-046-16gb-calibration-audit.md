# task-046: 16 GB-card-era calibrations audit — no canned limits on a box that manages its own backend

**Parked (low priority; owner trigger, separate session).** Set up 2026-11-27, very late, from
the owner's follow-up to task-045.

## trigger

The owner's overarching principle, stated in this session: "by unbundling the frontend / service
from the backend, we trust the backend operator to know what they're doing and customize their
box — no canned limits on some old measurement, historical baggage." Task-045 removed the
biggest one (edit budgets fell back to a Qwen-16 GB-era token budget); the owner believes more
exist ("sounds like we got most of it but I'd like to be sure") and wants a full audit of the
service code base.

## background

The service was born as a bundled product (service + engine on one 16 GB-class card); many
defaults and calibrations date from that era and live in code:

- **`planner.rs`:** `token_budget()` (16384 tokens = "a 16 GB card runs 2048²"; the
  `<15 GiB` and `<=20 GiB` branches), `DISCRETE_LARGE_GPU_BONUS` (16 GB native-2K-edit
  measurement), `LARGE_GPU_VAE_TILE_AREA`, `UNTILED_VAE_MIN_VRAM_MIB` (23 GiB),
  `UNTILED_VAE_MAX_AREA`, `VAE_DECODE_RESIDENT_MIB` (8 GB = Qwen DiT 3.9 + VAE 0.65),
  `VAE_DECODE_BYTES_PER_PIXEL` (5090 measurement), `VAE_DECODE_OTHER_APPS_MIB`
  (8 GB "desktop and other apps"), `STANDARD_REFERENCE_AREA` (1 MP), `cap_for_refs`
  (1/(1+n) share), `CanvasLimits` defaults (`min_side`, `max_upscale`).
- **`speed.rs`:** the time model (qwen-9B-on-5070Ti calibrated; per-model factors landed in
  task-043, but the base curve and step-count assumptions are qwen-era).
- **`engine.rs`:** the enlarge path (`ESRGAN_MIN_FACTOR` 1.1, the upscaler gate — see
  task-047), VAE-decode tile heuristics for unpinned models.
- **`catalog.rs` / `config.rs`:** bundled-era downloads and defaults (watermark, upscalers).
- **UI:** remaining 16 GB-era strings/labels (task-043 fixed the preset sublabels), the
  estimate display, reference-detail defaults.

The measured-row bypass (tasks 044/045) only covers models carrying measured rows; everything
else still plans on the 16 GB-era formulas. That is *right* for an unknown 16 GB box, but the
owner wants each assumption either **justified as a safe default for unknown boxes** or
**driven by the box's own data** (config rows, door capabilities — `max_width/height`,
`measured_peak_mib`, `vramOverrideMib`) — not a silent constant.

## decisions

- **D-046-1 (owner principle, this session):** on a split box the service does not impose
  canned limits from historical measurements; a box owner's backends are sized from the box's
  own data. Bundled-box defaults may remain for boxes without data — safe, honest, documented.
  The audit must keep that distinction explicit per item.
- **D-046-2:** inventory-first: every constant, formula, and user-visible string gets a row
  (location, what it assumes, where measured, when it applies), then a disposition per item
  (keep as documented default / make it config-overridable / derive from capabilities). No
  behavior change without the owner's per-item verdicts.
- **D-046-3:** the deliverable is the inventory (engineering-notes section or a table in this
  file) + the approved fixes, one small commit per item, tests updated. D-044-12 discipline
  throughout: no hardcoded model exceptions — per-model data lives in config rows.

## inventory (2026-11-27, audited against build 52491bd and the box's live config)

Legend — **Keep (measured)**: the number is a named measurement, comment already says where;
**Keep (generic)**: a safe fallback for boxes without data, documented as such (D-046-1);
**Keep (model data)**: comes from the model's own card, not a card calibration;
**Fix**: done in this task; **Drop**: removed (task-048 does the watermark ones).

| # | Location | What it is | Source / when it applies | Disposition |
|---|----------|-----------|--------------------------|-------------|
| 0 | *(gap)* `sdcpp.rs` `CapLimits` — the door's declared `max_width/max_height/min_*/max_batch` — parsed but **never used** by the planner | the box's own spatial limits (door `/capabilities`; all stock builds) | **Fix (this task, D-046-1):** external doors only — before planning, a 5 s probe that costs no load clamps the model row's `max_side` to the door's declared side; a note says so when it binds. A cold door (probe 503) plans from the row as before; the step-3 caps check still runs after the load. The bundled path is untouched: a bundled box is the service's own 16 GB-era machine, exactly what those defaults describe. Door `max_batch` needs no handling (the service's own cap, 8, never exceeds any door's); door `min_*` (64) is already ≤ the planner's min side. |
| 1 | `planner.rs` `token_budget` (16384 @ ≈16 GB; tiers `<15` / `≤20` / `>20` GiB; unknown → 12 288) | the sequence-token budget the target and its references share | 16384 = 2048² at 256 px/token, anchored on the Qwen-2.1-era 5070 Ti (16 GB), re-verified on the box's 24 GB card (task-041: 2048² fits, 4096² does not); the other tiers are extrapolation, not measurements. **Bypassed** for models whose card holds the row's `measured_peak_mib` (D-045-1) | **Keep (generic)** — the 16 GB-class fallback D-046-1 permits for boxes without data; **doc fixed** (item F1) |
| 2 | `planner.rs` `DISCRETE_LARGE_GPU_BONUS` (+4 352 tokens, ≥15 GiB discrete) | native-2K edit + 1 MP reference headroom | measured on the 5070 Ti (2752×1536 + 1344×768, matching Unsloth Studio's 2720×1536 + 1 MP on the same card) | **Keep (measured)**; same bypass as #1; **doc extended** (F1) |
| 3 | `planner.rs` `LARGE_GPU_VAE_TILE_AREA` (1 MP decode tile, ≥15 GiB) | largest VAE-decode tile on big cards | 16 GB-class: an untiled ~1.5 MP decode already fills a 16 GB card with the DiT resident, so 1 MP leaves margin. Cards that boot with their own `--vae-tile` / the row's `vaeTileSize` override this (the box's doors do: 256) | **Keep (generic)** — documented 16 GB-class default |
| 4 | `planner.rs` `UNTILED_VAE_MIN_VRAM_MIB` (23 GiB), `UNTILED_VAE_MAX_AREA` (~1.5K) | when untiled VAE decodes are planned at all | 24 GB measurements (untiled 2K saved only 0.6 s for ~13 GB more; a 24 GB card with 4.6 GB held by another app OOM'd at 1536²) | **Keep (measured)** — already honest in the comment (24 GB / 5090 era, not 16 GB) |
| 5 | `planner.rs` `VAE_DECODE_RESIDENT_MIB` (8 GB), `VAE_DECODE_BYTES_PER_PIXEL` (4 100), `VAE_DECODE_OTHER_APPS_MIB` (8 GB) | inputs to the untiled-decode estimate above | 5090 cold-decode measurements (1 MP ≈ 11.7 GiB, 1536² ≈ 16.5 GiB) + desktop allowance | **Keep (measured)** |
| 6 | `planner.rs` `STANDARD_REFERENCE_AREA` (1 MP) | Standard-detail reference canvas size | Qwen 2.1 era: a 1 MP reference fits the 16 GB card's decode margin; a generic constant, not per-model (a row could carry its own — none does) | **Keep (generic)** — documented; per-model rows may override in a future task if a card says otherwise |
| 7 | `planner.rs` `cap_for_refs` (budget / (1 + n)) | how references share the budget with the target | generic apportioning, no measurement | **Keep (generic)** — algorithm, not a card constant |
| 8 | `planner.rs` `VULKAN_VAE_TILE` (512 px) | Vulkan decode tile | measured RX 9070 XT driver 2 GiB buffer limit (2026-10-23) | **Keep (measured)** |
| 9 | `planner.rs` `ESRGAN_UPSCALE_TILE` (128), `LARGE_UPSCALE_TILE` (768 ≥14 GiB), `SMALL_UPSCALE_TILE` (256), `esrgan_seconds` | upscaler tile tiers and time model | 5070 Ti 1472² measurements (2026-10-12), MoSR +0.5/1.55 GB tiering; the user's override wins | **Keep (measured)** — the tiers feed the DGL path as-is (task-047) |
| 10 | `planner.rs` `PIXELS_PER_TOKEN` (256), `TURBO_SIGMAS`, `TURBO_STEPS` | tokens↔area conversion; the default 8-step schedule | the Qwen-Image 2.1 Turbo model card (8× VAE, 2×2 patches, saved schedule) | **Keep (model data)** — the makers' numbers, not card calibrations |
| 11 | `geometry.rs` `CanvasLimits` default (max_area 1024², max_side 4096, min_side 256) | canvas fallback limits | generic; the planner always passes explicit `max_area`/`max_side` from the row (`limits()`), so the default only serves one-off callers (a test, the padding path in `imaging.rs`) | **Keep (generic)** — fallback, not a live limit |
| 12 | `planner.rs` `unified_memory_planning_mib` (2/3 or 3/4 of unified RAM − text encoder) | Mac VRAM-equivalent | macOS `recommendedMaxWorkingSetSize` behaviour; the 16/24/32/64 GB numbers are explicitly marked *not yet measured on a Mac* | **Keep (generic)** — bundled-Mac path only; the comment already says so |
| 13 | `speed.rs` base curve + per-model rows + runtime calibration | time estimates | qwen-9B-on-5070Ti base, per-model rows in config (task-043), and a per-machine geometric moving average learned from finished jobs (`NEW_WEIGHT` 0.5) | **Keep** — this *is* the mechanism that keeps the box's own data in charge: any residual error of a canned curve is corrected on the box itself after the first job |
| 14 | `config.rs` `hardware_preset` (default `"16gb"`) | setup-wizard preset label | bundled era: selects the bundled server's tuning folder; on a split box it is inert for planning (the row and `vramOverrideMib` decide) | **Keep (label)** — renaming it would break existing config files for zero gain; noted in the audit |
| 15 | `config.rs` `RecommendedSettings` default (Qwen 2.1 official row) | the row models without their own | the official model card (2K buckets, 32-px align, max side 4096, 10 refs) | **Keep (model data)** |
| 16 | `config.rs` `measured_peak_mib` doc: "waived for **single-image** jobs" | stale — D-045-1 waived it for **every job shape, references included** | — | **Fix (this task, F2)** |
| 17 | `pipeline.rs` `ESRGAN_MIN_FACTOR` (1.1) | upscaler vs plain Lanczos threshold | the 128 px tile overhead at sub-1.1× factors measured below the benefit (2026-10) | **Keep (measured)** |
| 18 | `catalog.rs` pins (upscaler .pth, engine tag, watermark files) | download pins | box-era measurements; the pins are version pins, not card calibrations | **Keep (pins)** — the watermark pins are **Dropped** by task-048 |
| 19 | UI `Settings.tsx` "16 GB Macs" (text-encoder placement sub-label) | explanation of bundled-engine memory placement | bundled macOS behaviour; the field renders only in the performance tab on macOS and is inert on a split box | **Keep (explanation)** — platform-gated, not a limit shown on this box |
| 20 | UI `Settings.tsx` "768 px with 16 GB of GPU memory or more" (upscaler tile sub-label) | explains the automatic tier of #9 | honest description of the generic tier, which the user's override field next to it replaces | **Keep (explanation)** |
| 21 | `diagnostics.rs` "16 GB Mac plans like a small card" | diagnostic line | bundled Mac tiering | **Keep (explanation)** |

### Fixes made in this task

- **F1** `planner.rs`: `token_budget` / `planning_token_budget` docs rewritten — the anchor's
  real sources (5070 Ti measurement + box re-verification) and the D-045-1 bypass, instead of
  the unqualified "verified to run on a 16 GB card".
- **F2** `config.rs`: `measured_peak_mib` doc updated to the D-045-1 wording (every job
  shape, references included).
- **F0** (item 0) `engine.rs` + `planner.rs`: the door's declared limits now clamp the plan's
  `max_side` on external engines (new pure helper `planner::door_max_side`, tested).

### Deliberately not changed

- No canned constant was *removed*: every item is either a named measurement, model-card
  data, a documented generic fallback (which D-046-1 sanctions for boxes without data), or a
  label/explanation. The only behaviour change is F0 — the service asking its own door before
  planning, per the owner's principle, with the bundled path (the service's own 16 GB-era
  machine) left exactly as the defaults describe.

## acceptance criteria

- [x] Full inventory: every 16 GB-era constant, formula, and user-visible string in
  `crates/qls-core` (and the UI where visible), each with its source/measurement and when it
  applies.
- [x] Per-item disposition settled with the owner (keep / override / derive); approved fixes
  implemented with no hardcoded model exceptions; tests updated.
- [ ] Suites green (qls-core / UI / mcp); docs updated; behavior on boxes *without* measured
  data unchanged except where the owner explicitly approves.

## blockers

None. Low priority — a separate session on the owner's trigger.
