# Flatpak build and distribution

This builds Filament Edit inside the Freedesktop 26.08 SDK so the binary links that runtime's libraries (`libxcb`, `libxkbcommon`, etc.), not the host's.

## One-time local build setup

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install -y --user flathub \
  org.flatpak.Builder \
  org.freedesktop.Platform//26.08 \
  org.freedesktop.Sdk//26.08 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 \
  org.freedesktop.Sdk.Extension.llvm23//26.08
```

## Generate cargo-sources.json (after Cargo.lock changes)

```bash
packaging/flatpak/update-cargo-sources.sh
```

Commit `cargo-sources.json` and `cargo-sources.stamp` alongside `Cargo.lock`. `build.sh` refuses to run when the stamp does not match the SHA-256 of `Cargo.lock`.

## Build and install locally

```bash
packaging/flatpak/build.sh --install
flatpak run dev.lorendb.FilamentEdit
```

## Automated releases (`.flatpakref` + GitHub Pages OSTree repo)

Pushing a tag `vX.Y.Z` matching the `version` in `Cargo.toml` triggers `.github/workflows/release-flatpak.yml`:

1. Builds inside `org.freedesktop.Sdk//26.08` (`FLATPAK_SYSTEM=1 packaging/flatpak/build.sh`).
2. Exports and GPG-signs the OSTree repository via `packaging/flatpak/make-repo.sh`.
3. Deploys `packaging/flatpak/_site/` to GitHub Pages (`https://lorendb.github.io/filamentedit/repo/`).
4. Creates or updates the GitHub Release with `dev.lorendb.FilamentEdit.flatpakref` attached.

### One-time GitHub setup

1. In **Settings → Pages**, set **Source** to **GitHub Actions**.
2. In **Settings → Environments → `github-pages`**, add a deployment tag rule for `v*`.
3. Generate a GPG signing key and store the armored private key in the `FLATPAK_GPG_PRIVATE_KEY` repository secret (plus `FLATPAK_GPG_PASSPHRASE` if passphrase-protected).
