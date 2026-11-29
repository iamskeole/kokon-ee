# task-048: remove AI watermarking (and all AI marking) from the code

**Done 2026-11-29 (one session, three commits).** Set up 2026-11-28 ~01:15 (owner trigger);
executed the same evening the task-047 window passed.

## decisions

- **D-048-1 (owner, 2026-11-28):** "Remove any AI watermarking from the code: on one hand,
  we don't want to distort outputs of the models themselves, and on the other hand we go by
  the principle of trusting the user to know what they're doing — we don't babysit them."
  Scope, the owner's words: **all paths that (a) apply anything on top of model outputs**
  (the invisible pixel watermark), **(b) metadata** (the IPTC Digital Source Type /
  provenance written into files), **(c) UI references to watermarking that will be
  irrelevant once the functionality is removed.**
- **Q1 — RESOLVED (owner, 2026-11-28):** remove **all** of the check side too, including the
  generic third-party reader — "fine to remove it all, that's not our business."
- **Q2 — RESOLVED (2026-11-29, the default held):** the watermark model files in the ml repo
  (`models/watermark/*.onnx`) are left on disk; they are the ml repo's business and nothing
  loads them any more.
- **Q3 — RESOLVED (2026-11-29, the default held):** `docs/ai-marking.md` deleted outright;
  the README's "Responsible use" section now says in one plain sentence that results are
  the models' outputs as they are, and keeps the human advice to disclose realistic AI
  images of real people/places/events.
- **D-048-2 (2026-11-29, during the cut):** the Layers lab's **PSD export had its own AI
  marking** — `src/lib/psd.ts::aiMarkingXmp` wrote an IPTC Digital Source Type "composite
  with trained algorithmic media" XMP packet into image resource 1060 of every saved
  `.psd`. It is in scope (b) and goes with the rest; the PSD now carries no metadata. The
  **PNG generation-record channel is not marking** and stays: `GenerationRecord::png_text`
  writes `parameters`, the `qls:generation` JSON (the UI/MCP re-import path that restores a
  result's record) and `Software: Kokon <version>` — job metadata, the same as a sidecar,
  and old marked PNGs re-import cleanly (serde ignores the removed `source_type` field).
- **D-048-3 (2026-11-29):** the shared-runtime test that used the watermark
  (`watermark_then_sticker_in_one_process`) is re-stated on the two lab models that remain:
  BiRefNet's matte followed by MobileSAM's predict in one process — the one-environment
  invariant it guarded (the Mac 2026-11-04 crash) still has a test.

## what was removed

- `crates/qls-core/src/watermark/` (mod.rs — `embed`/`detect`; bch.rs — the BCH code;
  LICENSE-trustmark), `crates/qls-core/src/provenance.rs`,
  `crates/qls-core/examples/watermark_check.rs` — deleted.
- `engine.rs`: the `mark()` step (embed + the failure note), the IPTC source-type writes in
  `encode_output` (PNG/JPEG/WebP all plain now), the XMP packet in `encode_ultra_hdr`
  (`hdr.rs`), the three `self.mark()` call sites, the `source_type` field out of
  `GenerationRecord` (`store.rs`); the marking test (`saved_results_carry_both_ai_marks`)
  gone, its assertions trimmed from the LUT and format tests.
- `api.rs`: the `POST /provenance/check` route and handler.
- `catalog.rs`: the two TrustMark model pins (encoder/decoder ONNX); `diagnostics.rs`: the
  TrustMark check row (the "not downloaded (Settings → Lab)" note behind the recurring
  "watermark model not installed" job note is gone with it).
- UI: `src/components/AiCheck.tsx` deleted; the "AI marking" card out of `Settings.tsx`;
  the overlay out of `App.tsx`/`store.ts`; the `AiCheckReport` type and `checkImage` out of
  `api.ts`; the `.ai-check*` styles out of `styles.css`; the PSD XMP (`psd.ts`, its test,
  the `LayerDoc` call site).
- Docs: `docs/ai-marking.md` deleted; README, CONTRIBUTING, NOTICE, the AGENTS.md doc
  table, `docs/http-api.md`, `docs/engineering-notes.md`, `docs/service-on-prod-box.md`
  retargeted (the prod-box checklist item is gone; engineering-notes keeps the one-paragraph
  statement that the service marks nothing).

## acceptance criteria — all met

- [x] No path in the pipeline applies anything to pixels after the model's decode (no
  `watermark::embed`; the output file is the model's raw decode, exactly as the doors
  return it), and no metadata marking is written into outputs (no IPTC source-type writes;
  no XMP in the HEIC/PSD paths).
- [x] The `watermark/` module, `provenance.rs`, the check route, the UI card/panel, the
  catalog pins, and the note strings are gone; no dead references left in `crates/`,
  `src/`, `mcp/`, `docs/`, README, CONTRIBUTING, NOTICE or AGENTS.md (final grep clean).
- [x] Docs: `docs/ai-marking.md` deleted; the remaining docs state plainly that outputs are
  the models' unmodified results and nothing is marked.
- [x] Tests: the marking tests removed/replaced (D-048-3); suites green — qls-core 395
  passed / 0 failed / 2 ignored, UI 251 passed, mcp 49 passed + 3 skipped; the recurring
  "watermark model not installed" note can no longer appear (the only writer is gone).
- [x] House rules: small commits per unit (the core cut, the UI cut, docs + tracker),
  signed, no behavior change beyond the removal; existing marked images on disk untouched
  (prospective removal only).

## blockers

None.
