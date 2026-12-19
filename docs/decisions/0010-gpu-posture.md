# 10. GPU rendering posture: CPU path until measurement says otherwise

**Status:** accepted

## Context

The frame path today, verified by code reading (not yet measured at
runtime):

1. WebRender's software adapter rasterizes each live view per pump
   iteration into a `SoftwareRenderingContext` — headless runs need no
   GPU and no window.
2. `read_to_image` materializes the double-buffered framebuffer (the
   read flips row order and returns RGBA). This is a real per-frame cost
   inside the engine; its exact internals live in WebRender's software
   backend.
3. The bytes move into the process-wide `browser-frames` store —
   `Bytes::from(Vec)` reuses the allocation, so the handoff is zero-copy
   and the store holds at most one frame per view.
4. The shell clones the refcounted buffer and wraps it in an iced
   `Handle::from_rgba`, which moves the `Bytes` and assigns a fresh
   texture id (cached per frame generation to avoid id churn — verified
   against iced_core 0.14's source). tiny-skia samples the handle at draw
   time; there is no GPU texture cache on this path because iced's wgpu
   renderer is disabled in `shell-iced`.

So the pixel ledger has no transport copies left to remove: everything
past readback is refcount sharing. What a "zero-copy texture handoff"
would actually buy on this architecture is rasterization throughput, not
copy elimination — that reframing is part of why this record exists.

Forces on the decision:

1. Real-page speed eventually matters, and software rasterization is
   CPU-bound; large viewports and high DPI are where it will hurt first.
2. A GPU path needs a GL/Vulkan context on the engine worker thread,
   WebRender's GPU backend selected at startup, and a headless/CI
   fallback decision (CI has no GPU; the cross-target matrix must not
   break). The shell side is worse: iced 0.14's tiny-skia path offers no
   public API for importing external textures, so consumption needs a
   spike behind the `advanced` widget surface, with dead-end risk.
3. The display handoff is in-process even under split — paint and
   WebRender stay in the browser process (ADR-0001 revision) — so there
   is no fd-passing problem on the main path; this is smaller than
   Chromium-style cross-process handoff.
4. Measurement first: no frame-pacing data exists anywhere yet (the
   servo-feature verification run is still pending), and the roadmap's
   own rule for IPC backpressure is measure-before-building.
5. The wire contract already reserves the milestone:
   `FrameHandle::GpuTexture { platform_handle, stride, format }` exists
   and the shell accepts it (capturable, not drawable); nothing emits it.

Candidates considered:

1. **Adopt WebRender-GPU + wgpu-iced now.** Maximum end-state speed, but
   every prerequisite above is absent or unspiked, CI cannot verify any
   of it, and the shell-side texture import is a likely dead end.
2. **Stay on the CPU path; measure first.** Accept today's cost, keep
   the reserved wire variant, revisit when pacing data exists.
3. **Cross-process texture/fd passing (DMA-BUF and friends).** Ruled out
   by architecture rather than preference: content processes never paint,
   so no foreign producer exists on the display path. Listed only because
   it is the obvious wrong answer people arrive with.

## Decision

- **Stay on the CPU rendering path** as the v1 posture. Software
  rasterization and readback are accepted costs until measurement shows
  frame pacing suffers at real viewports.
- **`FrameHandle::GpuTexture` stays reserved.** Nothing emits it.
  `browser-sandbox` already bounds the wire fields (`max_stride`), but
  the meaning of `platform_handle` and `format` per OS is undecided —
  browser-platform owns those facts (the two-axis rule) — and pinning a
  format enum now would freeze a guess.
- **Planned shape if revisited** (not approved work): engine-side opt-in
  GPU context emitting GpuTexture with per-OS handle semantics;
  shell-side consumption behind the `advanced` custom-widget surface the
  viewport already uses, spike before commitment; fences only if an
  in-process producer and consumer ever diverge.
- **Precondition for any GPU work:** measure the split between
  rasterization and readback cost on real pages first.

## Consequences

**Positive:** no unverifiable GPU code lands; CI and the cross-target
matrix stay unaffected; no wgpu/GL dependency enters the graph; the
zero-copy rule is documented as genuinely satisfied past readback, and
roadmap item 2 is reframed honestly (throughput, not copies).

**Negative:** software rasterization caps responsiveness at large
viewports and high DPI; if pacing turns out bad, the GPU path is still a
multi-spike build (engine context, iced consumption) that has not been
started; GpuTexture's handle semantics stay open until then.

## Reconsideration triggers

- Pacing measurement on real pages (the pending servo-feature run) shows
  rasterization/readback dominating at typical viewports.
- Real rendering lands and software rasterization becomes the bottleneck
  on target hardware.
- iced exposes an external-texture import API, or the advanced-widget
  spike succeeds.
- Media playback (roadmap item 3) makes CPU compositing of video frames
  user-visible.
