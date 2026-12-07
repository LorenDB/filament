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
- `src/platform/linux/touch.rs` (new), `src/platform/linux/{wayland,x11}/{client,window}.rs`:
  touchscreens. Upstream Wayland never binds `wl_touch`, so touch did nothing,
  and X11 only got the server's mouse emulation, so a drag selected text. Both
  backends now feed touches to a gesture recognizer, modeled on the Android one,
  that emits the mouse and scroll events elements already handle: a tap is a left
  click where the finger went down (quick taps count as double and triple
  clicks); a drag is pixel scrolling (`TouchPhase::Started`, `Moved`, then
  `Ended` on lift) with a fling that is advanced once per frame, before drawing
  (Wayland frame callback, X11 refresh timer); a 450 ms press is a right click.
  A finger that rests 80 ms without moving past the slop brings the pointer
  under it (a `MouseMove`), so the element it presses shows its hover style as
  press feedback; the same timer that fires the long press fires this first, and
  a drag that starts sooner never shows it. (GPUI's `.active()` style cannot do
  this: a tap's mouse down and up are only sent together, on lift.) For the
  same reason `src/elements/div.rs` listens for the mouse up that ends an
  element's `.active()` state even while it is not pressed; upstream adds that
  listener only in the frame after the mouse down, so a tap left the element
  looking pressed until the next tap.
  After every gesture the pointer moves offscreen so no hover sticks. Only the
  first finger is followed. On Wayland a drag that starts on a
  `WindowControlArea::Drag` area is handed to the compositor (`xdg_toplevel.move`
  with the touch-down serial) to move the window; `on_hit_test_window_control`
  is now stored on Wayland for that. X11 has no way to hand a touch to the
  window manager, so there it scrolls. Clicks synthesized from touch never start
  a window move or resize (`dispatching_touch`). X11 now announces XInput 2.2
  and selects touch events, keeping the mouse emulation if the server refuses.
  The touch-down serial also counts as `MousePress` (window menu on long press,
  activation tokens), and `open_uri`/`reveal_path` fall back to the touched
  window for activation. The IME commit before a click is shared with taps
  (`end_composition`). The recognizer's unit tests don't run from the workspace;
  run them by compiling `touch.rs` (via `#[path]`) into a scratch crate that
  depends on `gpui` and re-exports the types it imports.
- `src/app.rs`, `src/platform.rs`, `src/platform/linux/{platform,wayland/client,x11/client}.rs`:
  `App::set_quit_when_last_window_closes(false)` keeps the Linux run loop going
  after the last window closes (upstream always stops it), so the app can stay
  in the tray and reopen a window later. The `Platform` method defaults to a
  no-op, so other platforms are unchanged.
- `src/platform/windows/platform.rs`: the same for Windows. Upstream posts
  `WM_QUIT` whenever the last window closes; the platform window now does so
  only while `quit_when_last_window_closes` (a `Cell` on
  `WindowsPlatformInner`, true by default) is set, so Filament Mail can close
  its window to the notification area.
- `src/platform/linux/wayland/{client,clipboard}.rs`: file drops into a Flatpak.
  A sandboxed app cannot see the host paths in a drag's `text/uri-list`, so a
  file dropped from a file manager failed to attach. Inside a Flatpak
  (`/.flatpak-info`), when the source also offers
  `application/vnd.portal.filetransfer` (or GTK 3's `application/vnd.portal.files`),
  the drop accepts that type and redeems its key with the FileTransfer portal
  (`ashpd::documents::FileTransfer::retrieve_files`) for document-portal paths
  the app can open. Both pipes are read to the end before the portal call; if
  the portal fails or returns nothing, the URI list is used as before. Outside a
  sandbox nothing changes. X11 drops still read only `text/uri-list`.
- `src/platform/linux/wayland/{client,clipboard,serial}.rs`: copying from a
  click. `write_to_clipboard` and `write_to_primary` passed the serial of the
  last key press, so a copy made with the mouse or a tap sent a stale serial
  (0 if no key had been pressed), and KWin cancelled the selection at once
  once its serial counter had moved far past it. They now pass the serial of
  the latest key press, click or touch-down (`SerialTracker::latest`, ordered
  by arrival so a wrapped counter still works). The clipboard's own-selection
  MIME type (`pid/<pid>`) now adds a random suffix: inside a Flatpak every app
  has the same small PID, so one sandboxed GPUI app read another's clipboard
  as its own and pasted its own stale contents instead.
- `src/elements/text.rs`: text that does not wrap and has a `text_overflow`
  (`text_ellipsis()` with `whitespace_nowrap()`, or `truncate()`) now ends in
  the ellipsis at the width it is laid out at. Its measure function reused its
  first measurement for every later width, so text that layout first measured
  with no width in mind (the content size of a flex item) overflowed its box and
  was cut mid-glyph, and text first measured against a narrower width showed
  nothing but the ellipsis (Mail's thread-list subjects and previews). Each
  truncation also shortened the text runs kept for the next measurement. Such
  text now reuses a measurement only for the same width, and prepaint truncates
  it again when the width it was given is not the one it was last measured
  against; every measurement starts from the full runs. Wrapping text
  (`line_clamp`) keeps upstream's measurement reuse.
- `src/platform/linux/wayland/client.rs`: touchpad scroll phases. Upstream
  reported every touchpad (`wl_pointer` axis source `Finger`) scroll frame as
  `TouchPhase::Moved` and ignored `axis_stop`, so an app could not tell when
  the fingers lifted (Mail's pull-to-refresh stayed pulled, and a row swipe
  could not be released). The first frame of a touchpad scroll is now
  `Started`, the rest `Moved`, and `axis_stop` sends a `ScrollWheelEvent` with
  no movement and `TouchPhase::Ended`, as touchscreen drags do (without a
  fling). Wheels, wheel tilt and other continuous sources still send `Moved`
  only. X11 touchpads still scroll in lines, without phases.
- `src/window.rs`, `src/elements/div.rs`: keyboard focus rings. Upstream has no
  way for an element to draw outside its own box depending on its focus, and no
  record of whether the last input came from the keyboard, which a ring drawn
  only for keyboard focus needs. `Window::last_input_was_keyboard` is set by each
  key press and cleared by each mouse button press (taps arrive as presses); a
  change refreshes the window. `InteractiveElement::focus_ring(color, width,
  offset)` paints a `width` outline `offset` outside the element's bounds
  (inside if negative) after the element and its children, while the element
  is focused and the last input was a key press (CSS `:focus-visible`). A
  transparent colour paints nothing. `filament-ui`'s controls use it for the
  1px `sig` ring 2px outside their edge (`crates/filament-ui/src/control.rs`).
  `InteractiveElement::hover` replaces an earlier hover style instead of
  asserting in debug builds that there was none, so `fl_disabled` can turn a
  finished button's hover off.
- `src/platform.rs`, `src/window.rs`, `src/platform/linux/wayland/window.rs`:
  `Window::activate_window_with_token` raises a window with an xdg-activation
  token that another process was given, for a second launch that hands its
  files to the running instance along with its `XDG_ACTIVATION_TOKEN`
  (Filament Edit, over `org.freedesktop.Application`). Upstream's
  `activate_window` can only ask for a token of its own, which KWin and Mutter
  turn into a request for attention unless the window was just clicked. The
  Wayland window calls `xdg_activation_v1.activate` with the token; elsewhere
  (and on Wayland without xdg-activation) it is `activate_window`.
- `src/window.rs`: a cached view keeps its window control areas
  (`window_control_area`) when its last frame is replayed. Upstream's
  `reuse_paint` copied hitboxes, listeners and cursor styles but not
  `window_control_hitboxes`, so on Windows, where those areas are the title
  bar's caption and buttons, the apps' title bars stopped working whenever the
  Braille field beside the cached app view re-rendered (every animation tick).
  The window control hit test (`on_hit_test_window_control`) also returns the
  frontmost control area under the mouse, and a `Drag` area only where no other
  hitbox is in front of it: upstream returned the first area anywhere under the
  mouse, so a button inside a title bar was the window's caption on Windows (a
  click there moved the window) and a touch drag from it moved the window on
  Wayland.
- `src/platform/windows/window.rs`: `zoom` restores a maximized window instead
  of maximizing it again, as it does on Wayland, X11 and macOS, so a title
  bar's maximize button can also restore.

To compare with upstream: `diff -r <cargo registry>/gpui-0.2.2 patches/gpui`.
