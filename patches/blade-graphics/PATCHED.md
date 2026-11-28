# blade-graphics 0.7.1, patched for Filament Mail (Android)

Upstream crate source from crates.io (`blade-graphics-0.7.1.crate`), used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

Changes from upstream:

- `src/vulkan/{mod,init,command}.rs`: make `VK_EXT_debug_utils` and
  `VK_KHR_get_surface_capabilities2` optional instead of failing context creation
  when absent (Android Vulkan drivers typically omit `VK_EXT_debug_utils` unless
  validation layers are loaded), and allow promoted core Vulkan 1.1/1.2/1.3
  device extensions (`VK_KHR_descriptor_update_template`,
  `VK_KHR_timeline_semaphore`, `VK_EXT_inline_uniform_block`,
  `VK_KHR_dynamic_rendering`) to use core entry points when the extension name
  is not separately advertised.
- `src/vulkan/surface.rs`:
  - Support `Rgba8Unorm` / `Rgba8UnormSrgb` swapchain formats alongside `Bgra8*`
    (Android Vulkan surfaces use `R8G8B8A8_UNORM`).
  - Fall back to `VK_PRESENT_MODE_FIFO_KHR` when `MAILBOX`/`FIFO_RELAXED`/`IMMEDIATE`
    are unavailable, clamp `min_image_count` to `max_image_count`, clamp swapchain
    extent to surface capabilities, fall back to `INHERIT` composite alpha when
    `OPAQUE` is unavailable, and respect `supported_transforms`.
- Removed `etc/` documentation assets (2.5 MB, not built).
- `Cargo.toml`: allow the `deprecated` and `mismatched_lifetime_syntaxes` lints. A path
  dependency's warnings are not capped like a registry crate's, and the upstream
  source predates them.
