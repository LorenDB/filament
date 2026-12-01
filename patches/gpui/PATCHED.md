# gpui 0.2.2, patched for Filament Mail

Upstream crate source from crates.io (`gpui-0.2.2.crate`), used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

Changes from upstream:

- `src/window.rs`, the window's frame callback: on Linux, the current scene is
  no longer re-presented on every frame callback for a second after each input
  event. Upstream does this to keep displays from lowering their refresh rate;
  on Linux it re-uploaded and redrew the unchanged scene at the display's
  refresh rate (120 Hz on the dev laptop) whenever the pointer moved, roughly
  doubling the app's CPU use while it was being used.
- `src/platform/linux/wayland/{client,window}.rs`: a window that is not shown
  (minimized, or otherwise not composited) stops drawing. KWin keeps sending
  frame callbacks to minimized windows whenever the output repaints, so the
  animated empty state kept drawing (~8% CPU) and every window kept answering
  callbacks at the refresh rate while minimized. The window now asks for
  `wp_presentation` feedback on the last commit of a frame, at most every
  250 ms whether or not it drew; after two `discarded` frames in a
  row it parks its frame loop and draws at most every 500 ms, and it resumes at
  full rate on the first `presented` frame, focus, pointer enter, or configure.
  (KWin 6.8 does not send the xdg-shell `suspended` state for minimized
  windows, so that is not an option.)
- `src/platform/linux/wayland/{client,clipboard}.rs`: file drag-and-drop now
  calls `wl_data_offer.accept` inside `wl_data_device::Event::Enter` with that
  event's serial (and only when `text/uri-list` was offered), instead of during
  `wl_data_offer::Event::Offer` with a stale serial; compositors such as KWin
  ignore `accept` with the wrong serial and refuse the drop. Also tracks the
  active offer before the async pipe read completes and ignores `#` comment
  lines in `text/uri-list`.
- `src/window.rs`: `FileDropEvent::Exited` now calls `self.refresh()` when
  clearing `cx.active_drag`, so `drag_over` highlights clear when files leave
  the window without being dropped.
- `src/taffy.rs`: two float literals typed as `f32`. Rust is phasing out the
  `f32` fallback they relied on (rust-lang/rust#154024); as a path dependency the
  crate's warnings are no longer hidden, and it would eventually stop compiling.
- `Cargo.toml`: `[lints.cargo] unused_dependencies = "allow"`. The flagged
  dependencies belong to features this workspace does not enable.
- `examples/` and its `[[example]]` entries in `Cargo.toml` were removed (4.8 MB,
  not built).
- `src/platform/android/`: Android platform backend using Blade Vulkan on
  `ANativeWindow` (preserving `BladeAtlas` across surface recreation via
  `BladeRenderer::new_with_atlas` / `destroy_preserving_atlas`), pure-Rust
  `cosmic-text` + `swash` text rendering without `font-kit`/`fontconfig`, touch
  gesture recognition (tap with hover clearing on lift/drag, anchor-locked drag
  scroll, timestamped inertial momentum fling, long-press context menu),
  safe-area/IME inset reporting, and a host callback bridge (`gpui::android_bridge`).
- `src/window.rs`: skip the 1-second post-input re-present loop on Android as
  well as Linux.
- `src/app.rs`, `src/platform.rs`, `src/platform/linux/{platform,wayland/client,x11/client}.rs`:
  `App::set_quit_when_last_window_closes(false)` keeps the Linux run loop going
  after the last window closes (upstream always stops it), so the app can stay
  in the tray and reopen a window later. The `Platform` method defaults to a
  no-op, so other platforms are unchanged.

To compare with upstream: `diff -r <cargo registry>/gpui-0.2.2 patches/gpui`.
