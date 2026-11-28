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
- `src/taffy.rs`: two float literals typed as `f32`. Rust is phasing out the
  `f32` fallback they relied on (rust-lang/rust#154024); as a path dependency the
  crate's warnings are no longer hidden, and it would eventually stop compiling.
- `Cargo.toml`: `[lints.cargo] unused_dependencies = "allow"`. The flagged
  dependencies belong to features this workspace does not enable.
- `examples/` and its `[[example]]` entries in `Cargo.toml` were removed (4.8 MB,
  not built).

To compare with upstream: `diff -r <cargo registry>/gpui-0.2.2 patches/gpui`.
