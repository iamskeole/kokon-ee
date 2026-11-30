# task-053 — iPhone 11 Pro, home-screen app: the Projects tab scrolls sideways and titles don't trim

**Owner report (11-30, with screenshots).** The home-screen app on his
iPhone 11 Pro (375 pt wide; the A13 tops out at iOS 18) shows, on the
Projects tab only: (1) a horizontal scroll that should not exist, and
(2) project titles that are not trimmed and run across the neighbouring
card. The same origin and data on the iPhone 12 mini (360 pt; iOS 26
generation) is clean in both Safari and the home-screen app, light and
dark. There is no service worker, so a home-screen launch revalidates
the assets; and the library's CSS and markup have been byte-identical
since `ffe0a92` (10-24), so both devices run the same build — the
difference is the WebKit generation, not a stale cache (the 12 mini's
home-screen app working rules out standalone mode and dark theme as
triggers on their own).

## the reading

In the 11 Pro screenshot the layout is intact everywhere *except* the
titles: the two columns measure the design's 164.5 pt (a 375 pt screen
with the 16 pt padding and 14 pt gap), the header and the floating
"New image" dock sit at the viewport's edges, and the whole grid content
is shifted left by ~85 pt — i.e. `.lib-scroll` is horizontally scrolled
~85 pt, so its content runs ~85 pt wider than the viewport. And the
visible title text is *complete* (no ellipsis anywhere): each title's
box is as wide as the whole text, not as wide as its card.

In the current CSS a title's box width is the product of two
*implicit* steps: the `<span>` is blockified by the card's flex
column, and the blockified flex item is then stretched to the card's
width. The trimming (`white-space: nowrap; overflow: hidden;
text-overflow: ellipsis`) only applies once the box is that narrow. If
either implicit step fails, the box falls back to the text's
max-content: untrimmed, spilling right over the next card — and a
grid item's visible overflow feeds the nearest scroll container's
scrollable area, which is exactly the phantom sideways scroll. The 11
Pro's WebKit (iOS 18 generation, same bytes, measured against the 12
mini's iOS 26 WebKit which renders it right) behaves as if the
automatic-minimum zeroing of the overflow-hidden flex item is not
applied in this nested grid → flex → flex stack; the 12 mini's does.
Which exact step the older WebKit drops cannot be pinned down without
an iOS 18 device — and does not need to be: the fix makes every step
explicit.

Only the Projects tab shows it, for a consistent reason: every other
nowrap-ellipsis span in the phone UI carries a short string whose
max-content fits its row (the composer's hint and context label), and
the one other long-text span — the project title pill in the project
top bar — already uses the explicit form, `display: block` +
`max-width: 100%`, which is why it trims fine. The library card's
title and sub are the only implicit-width, long-text spans on a phone.

## the fix

Make the width chain explicit in `phone.css` (the DOM and every other
style untouched):

- `.lib-card-title` / `.lib-card-sub`: `display: block` (no blockify
  needed), `width: 100%` (no stretch needed), `min-width: 0` (the
  automatic minimum is an explicit zero, not one the browser must
  derive from `overflow: hidden`). The nowrap/hidden/ellipsis trio is
  unchanged, and with the global `box-sizing: border-box` the 100 %
  box is the same box the stretch gave, so healthy browsers render
  pixel-identically.
- `.lib-card`: `max-width: 100%` — a card can never grow past its
  track, whatever its children claim.
- `.lib-scroll`: `overflow-x: hidden` — the library list scrolls
  vertically; a sideways scroll is a bug in every case, so the box
  clips rather than scrolls, even if some future element misbehaves.

## decisions

- **D-053-1:** no attempt to pin the exact iOS 18 WebKit step (version-
  and context-specific, unprovable without the device); the fix removes
  *all* implicit steps in the chain, which covers every variant of the
  failure. The owner's iOS version on the 11 Pro is a wanted data point
  (it names the WebKit generation) but gates nothing.
- **D-053-2:** the idiom is the one the codebase already uses for the
  one long-text span that trims correctly (`.phone-title
  .project-title`: `display: block` + `max-width: 100%`), generalised
  to the card's title and sub; `min-width: 0` is added because in a
  flex item it is the explicit zero that kills the automatic minimum.
- **D-053-3:** scope is the reported, measured case (the Projects tab's
  card). The "All images" cards are plain blocks whose meta is clipped
  by the card itself, and the composer's short-string spans are not
  exposed by any width — they stay as they are.

## acceptance criteria

- [x] phone.css: title/sub explicit (`display: block`, `width: 100%`,
      `min-width: 0`), card `max-width: 100%`, `.lib-scroll`
      `overflow-x: hidden`; the 12 mini and the ≤ 720 px browser render
      pixel-identically (the explicit 100 % is the stretch's box).
- [x] Suites green (qls-core / UI / mcp) and the UI builds.
- [ ] The owner re-tests the home-screen app on the 11 Pro: no sideways
      scroll, titles trimmed with the ellipsis, light and dark.

## blockers

None. This host has no iOS 18 WebKit to reproduce against (no iPhone,
no iOS emulator in the toolchain), so the final confirmation is the
owner's 11 Pro re-test after the image is rebuilt; everything else is
decidable here.
