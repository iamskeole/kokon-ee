# Task-057 — PUP retention 24 h (the qwen pair) + the H3 PUP's stale context metadata, one gateway-config window

**Status: DONE** (deployed 12-02 21:05 UTC, window `057-ttl-24h`, DONE in 91 s — the
owner's 12-02 decision: "24 h for whatever needs to coexist for a specific workflow /
pipeline, not across". Mechanism confirmed in task-056's amendment: the sets'
`(p | pt | pi)` is a *branch* — at most one qwen PUP is ever resident, a PUP request
structurally evicts the sibling — so 24 h per-PUP TTLs are exactly workflow-scoped
retention with no new co-residency state. No matrix surgery needed.)

## Scope

1. **`llama-swap.yaml`** (staged → validated with the daemon binary → atomic swap →
   wait for `configuration reloaded` → re-seed `.last-good` 600):
   - `kokon-pup-qwen-image-2.1-t2i`: ttl 600 → 86400
   - `kokon-pup-qwen-image-2.1-i2i`: ttl 600 → 86400
   - `kokon-pup-h3-image`: `context:` 32768 → 65536 — **metadata only** (the script
     has run `-c 65536` since 11-27; the 11-24 note's survivor). Its ttl stays 600:
     the H3 workflow is a dance (PE and DiT never co-reside, 19 + 21 > 24), so 24 h
     would pin 16.6 GiB for a day to save one ~20 s boot.
   - Everything else unchanged: the turbo/full/klein DiTs and the klein PUP stay
     600. The turbo stays short because it is the unit shared *across* two
     workflows — the owner's rule scopes retention to a workflow's co-resident
     set. (24 h on the turbo is a one-line follow-up if ever wanted; the worst
     co-residency does not change — DiT + at most one PUP.)
2. **The window** (box AGENTS config-swap ritual, long form): the swap stops every
   loaded model (the session vLLM included) — the contract covers it (revive before
   the marker). Proof = a 1-token request through the keyed gateway to each qwen
   PUP (each boots cold with task-056's new `-np 1` + q8 KV flags — a bonus
   cold-boot proof of those) and `/running` reporting `ttl: 86400` on both. H3 PUP
   is metadata-only — no proof boot (16.6 GB, ~40 s, nothing behavioural). Both
   PUPs unloaded at the end (box left as found: vLLM + sidekick); drain; revive;
   marker last.
3. **Commit** the yaml in the ml repo (with the task-056 script commits it pairs
   with); close this task in the tracker.

## Effect (what the user gets)

- A qwen job (generation or edit) on the box leaves *its* PUP warm for 24 h: the
  next same-workflow job within a day skips the 15–25 s PUP boot.
- Switching workflows (t2i ↔ i2i) behaves exactly as today: the new request evicts
  the sibling PUP (one door per state) and boots its own — the 24 h only means the
  *return* to the first workflow within a day is warm.
- Worst co-residency is unchanged by construction: DiT + one PUP (turbo: 19.5 /
  21.2 GB; klein: ~16 GB) on the 24 GB card.

## Blockers

None. The full-box reset pauses the session's vLLM for the reload + revival
(~2–4 min); the window's marker means the runtime is back.

## Decisions

- **D-057-1 (owner, 12-02):** the retention unit is a workflow's co-resident set —
  24 h, not across. The matrix's branch exclusivity makes "across" (both qwen
  PUPs) structurally unreachable, so plain per-model TTLs implement the rule
  exactly; no set changes. H3/klein PUPs stay 600 (dance-only / smallest door,
  bad economics); turbo stays 600 (shared-across unit).

## Done (12-02, 21:05–21:07 UTC)

- Staged `llama-swap.yaml.staged-057` (the three blocks above), validated with the
  daemon binary (`config is valid: 33 model(s), 0 peer(s)`), window `057-ttl-24h`
  (long form): atomic swap at 21:05:19 → `configuration reloaded` 21:05:27 →
  `.last-good` re-seeded → **proof**: 1-token through each qwen PUP — both cold-
  booted with task-056's `-np 1` + q8 KV flags and served real completions (194 /
  216 tok/s) — and `/running` reported `ttl=86400` (the i2i proof request evicted
  the t2i PUP on arrival — the branch exclusivity, live, again) → both PUPs
  unloaded, card drained to 1 MiB, vLLM revived with a real 200, marker last.
  DONE in 91 s. Committed `f42ecff` in the ml repo.
- **Co-edit disclosure:** the basinkv exploration session (the owner's overnight
  autonomous windows, `_exploration/basinkv/`) edits this same file. My swap wiped
  the bk doors it had just landed; it re-landed them after my window. The daemon
  did not reload them (no reload journal line after 21:05:27 — it runs the 33-
  model config proven here; the bk doors come live on that session's next valid
  swap, which is its own full-reset window). Its in-flight doors were captured in
  `f42ecff` (disclosed in that message); none of its staged files or jobs were
  touched.
