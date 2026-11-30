# Synara patch: Metal renderer prewarm

Base: crates.io `gpui-fast-apple` 0.1.20.

This vendor copy adds a controlled startup optimization in
`src/metal_renderer.rs`:

- the selected `MTLDevice` is shared through a process-local cache;
- the nine fixed GPUI render pipeline states are shared through a
  process-local cache;
- `prewarm_renderer()` builds that fixed set on a named background thread so
  first-window construction can reuse it;
- renderer construction keeps the original synchronous fallback when the
  background warm-up has not finished.

Safety boundary: only Metal device/pipeline objects are shared across threads;
AppKit, CoreAnimation, window, layer, and view objects remain on their original
threads. Metal devices and pipeline states are explicitly thread-safe in
Apple's Metal threading model. No rendering semantics, pixel formats, blend
state, layer ownership, or frame scheduling change. The shell keeps
`SYNARA_DISABLE_METAL_PREWARM=1` as an escape hatch that skips only the
background warm-up call and preserves the original synchronous fallback.
