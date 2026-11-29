# task-052 — Reference detail: Auto (per-job), replacing the 1 MP default

**Owner request (11-29, after the 051 ref-vs-output deep dive).** The Standard
(1 MP) reference-detail default is upstream's 16 GB-era calibration (the token
budget anchors on "16384 tokens = 2048² on a 16 GB card"; 1 MP references match
diffusers' Qwen edit pipelines). On this box (24 GB, pool ≈ 6.4 MP) that default
unknowingly costs source fidelity on the ordinary case — a normal photo edited at
its own size — where a full reference is free: a 2 MP source edited at 2 MP costs
2 + 2 = 4 MP ≤ 6.4, so the model could see the original untouched. Today getting
that requires the per-session expert toggle (reference_detail is a session-only
override), so every family edit runs at the 16 GB default. A flat flip to Full is
**not** the answer: on big-photo edits it re-partitions the pool the other way
(16 MP photo, Auto: 1 MP detail renders 4.2 MP + 1 MP ref; Full renders 3.2 MP +
3.2 MP — a worse seed for the same 16 MP output). What the box wants is *auto*:
Full when it costs the render nothing, Standard when it does.

## the rule

One rule, applied per job in each mode that has references (edit/multi-reference,
combine, inpaint): **Auto resolves to Full exactly when the branch's own fit math
gives the same resulting area under Full as under Standard; otherwise Standard.**

- Edit/combine: `a + Σ min(refᵢ, a, ref_cap) ≤ pool`, solved for the largest
  `a ≤ wanted` (the existing `cap_for_sources` search, extracted notes-free).
- Inpaint: the branch's share formula (image1 + guide vs the pool).
- The two caps can never invert: the Full cap only ever charges *at least as
  much*, so `full_area ≤ std_area` always; equality is the "free" case.
- Consequences on this box: a 2 MP photo edited at 2 MP (balanced/quality render)
  → **Full, source as is**; a 16 MP photo (Auto → 4.2 MP render) → **Standard**
  (Full would shrink the render 4.2 → 3.2 MP); 1 MP-class renders → identical
  under both (the ≤1.1 MP shortcut) → Full. On a 16 GB box the rule degenerates
  precisely to the upstream calibration (4.2 MP edit → Standard), so the default
  stays safe on any card: the box's *measured* VRAM does the upgrading, the code
  default never has to know about the card.
- The request record keeps the user's choice (auto/null, standard, full — old
  records' standard/full deserialize unchanged); the **Plan** reports the
  *resolved* value (Auto never appears in a plan), so the job's record of what
  ran is exact. No job note for the resolution: it is designed behaviour, and the
  UI's row says which one a given plan got.
- UI: the segment becomes **Auto (default) / 1 MP / Full** (null ↔ auto, as null
  already is); when Auto is active the row shows the plan's resolution
  ("(1 MP now)" / "(Full now)"); "Reset to automatic" points at Auto. New chats
  still strip a previous explicit choice (same as before, now meaning Auto).
  Session-only override status is unchanged (a typed choice still doesn't
  outlive the session).

## decisions

- **D-052-1:** Auto is a planner resolution, not a third stored value that jobs
  carry: the request stores auto/null; the plan stores the resolved Standard or
  Full. (An auto job replayed on a different card re-resolves for that card —
  the point of the feature.)
- **D-052-2:** equality, not "fits": Full is taken only when it provably costs
  the render nothing (`full_area == std_area`), never on a looser margin — the
  margin is exactly where 16 GB behaviour lives.
- **D-052-3:** no note when Auto resolves to Standard (the common big-photo
  case): the user asked for automatic, got the automatic answer; a per-job note
  would be noise on the family box's most common job shape.

## acceptance criteria

- [x] `ReferenceDetail` gains `Auto` as `#[default]` (serde `auto`; `standard` /
      `full` round-trip unchanged, no schema break — the field is additive in
      requests, records and plans).
- [x] Planner resolves Auto per job in edit/multi-reference, combine and inpaint
      (per-branch fit math, one rule); edit/combine via the extracted
      notes-free `sources_fit_area`, inpaint via its share formula; explicit
      Standard/Full behave exactly as before; the Plan's `reference_detail`
      carries the resolved value.
- [x] Unit tests: 24 GB 2 MP photo edited at 2 MP (balanced) → Full, source
      canvas as is; 24 GB 16 MP photo Auto → Standard, render keeps 4.2 MP;
      16 GB 4.2 MP edit (quality) → Standard (the upstream degeneration) and
      16 GB 2 MP edit → Full (still upgrades on 16 GB where free); 32 GB inpaint
      → Standard (Full would shrink the paint area) and a 1 MP-class inpaint →
      Full (identical cost). Existing explicit Standard/Full tests stay green;
      the two 16 GB tests that had encoded the old 1 MP default are re-stated
      for the auto upgrade.
- [x] UI: Auto/1 MP/Full segment (Auto the default, null ↔ auto — an old
      session's null simply means the new default), the row shows the plan's
      resolution under Auto, tooltip rewritten for the three-way choice;
      `newChatAdvanced` comment updated (new chats start at Auto); suites green
      (qls-core **401** / UI **257** / mcp 49+3sk on the built service).
- [x] Docs: engineering-notes' reference-cap line names Auto; apollo takes the
      rebuilt image (local build), atlas via the CI `:latest` path; tracker
      closed with the measured 24 GB outcomes.

## the live check (11-29, no GPU window — `POST /plan` is a dry run)

One upload pair per box (2048×1024 and 4096×3840, private store, cleared after):

- **apollo** (`kokon-ee:dev-cbc277a`, ml compose): balanced 2 MP edit →
  `reference_detail: "full"`, working **and** reference canvas 2048×1024 — the
  source goes to the model as is; quality 16 MP → `"standard"`, working
  2144×1984 (the 4.2 MP render keeps the budget), reference 1056×992 (~1 MP).
- **atlas** (CI `:latest`; compose pull + force-recreate — the sidecar's fixed
  `container_name` collided with the dead old container, `stop` + `rm` first,
  then `up -d` re-bound it to the new netns): the same resolutions; its active
  row is the measured-peak bypass (D-045-1), so the 16 MP quality edit renders
  **native 4096×3840** while still holding the reference at 1 MP.

Evidence: `/tmp/k052/apollo-plan-check.txt`, `/tmp/k052/atlas-plan-check.txt`.
