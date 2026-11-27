# SDK build

This builds Filament Mail inside the Freedesktop 26.08 SDK. The resulting binary links that runtime's OpenSSL (`libssl.so.3`), not the host's. A binary built with `cargo` on the host will not run in the sandbox.

FlatPark does not compile this manifest. It downloads the tarball from `make-tarball.sh`. The package that gets submitted is `packaging/flatpark/`.

## One-time setup

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install -y --user flathub \
  org.flatpak.Builder \
  org.freedesktop.Platform//26.08 \
  org.freedesktop.Sdk//26.08 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 \
  org.freedesktop.Sdk.Extension.llvm23//26.08
```

`org.freedesktop.Sdk.Extension.rust-stable//26.08` is Rust 1.98. The host toolchain can be newer. If a crate starts requiring a newer compiler, this build fails until that extension is updated.

GPUI's build script runs bindgen, so the manifest also pulls in the LLVM 23 SDK extension and points `LIBCLANG_PATH` at it.

## Build and install

```bash
packaging/flatpak/build.sh --install
flatpak run dev.lorendb.FilamentMail
```

`build.sh` copies the source into `packaging/flatpak/stage` (gitignored) without `target/` or `.git`, then runs `flatpak-builder`. There is no network during the build. Dependencies come from `cargo-sources.json`.

## Release tarball

```bash
packaging/flatpak/build.sh
packaging/flatpak/make-tarball.sh
```

The file is `dist/filamentmail-<version>-linux-x86_64.tar.gz` with a single top-level directory `filamentmail/` containing `filament-app`. Tag the same version and upload that asset to the GitHub release. The filename has to stay `filamentmail-<version>-linux-x86_64.tar.gz` so `packaging/flatpark/resolve-update.sh` can see it.

`.github/workflows/release-linux.yml` does this on GitHub-hosted runners. Push a tag `vX.Y.Z` that matches the `version` in `Cargo.toml`, and the workflow builds the tarball, attaches it to that GitHub release, and notifies FlatPark. The notification does nothing until the app is listed, and it is allowed to fail. Running the workflow by hand uploads the tarball as an artifact and does not publish a release.

The runner installs the SDK system-wide and calls `FLATPAK_SYSTEM=1 packaging/flatpak/build.sh`. A local build leaves that variable unset and uses your per-user Flatpak install.

## After Cargo.lock changes

```bash
packaging/flatpak/update-cargo-sources.sh
```

Commit `cargo-sources.json` and `cargo-sources.stamp` with the lockfile. `build.sh` refuses to run when the stamp is not the SHA-256 of `Cargo.lock`.
