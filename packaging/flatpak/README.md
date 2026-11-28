# Flatpak build and distribution

This builds Filament Mail inside the Freedesktop 26.08 SDK so the binary links that runtime's libraries (`libssl.so.3`, `libxcb`, `libxkbcommon`), not the host's. A binary built with `cargo` on the host will not run in the sandbox.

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

`org.freedesktop.Sdk.Extension.rust-stable//26.08` is Rust 1.98. The host toolchain can be newer. If a crate starts requiring a newer compiler, this build fails until that extension is updated.

GPUI's build script runs bindgen, so the manifest also pulls in the LLVM 23 SDK extension and points `LIBCLANG_PATH` at it.

## Build and install locally

```bash
packaging/flatpak/build.sh --install
flatpak run dev.lorendb.FilamentMail
```

`build.sh` copies the source into `packaging/flatpak/stage` (gitignored) without `target/` or `.git`, then runs `flatpak-builder`. There is no network during the build. Dependencies come from `cargo-sources.json`.

## Automated releases (`.flatpakref` + GitHub Pages OSTree repo)

A `.flatpakref` file is a small pointer to an HTTP(S) OSTree repository rather than a self-contained binary. Because GitHub Releases only serves flat files, `.github/workflows/release-flatpak.yml` splits hosting cleanly:

- **OSTree repository:** Deployed to GitHub Pages at `https://lorendb.github.io/filamentmail/repo/` (using `actions/deploy-pages`, so no binary blobs are committed to git).
- **`.flatpakref` installer:** Generated with the repository URL, Flathub `RuntimeRepo`, and base64 GPG public key, published on GitHub Pages, and attached to the GitHub Release as `dev.lorendb.FilamentMail.flatpakref`.

When you push a tag `vX.Y.Z` matching the `version` in `Cargo.toml`:

1. The workflow builds the app inside `org.freedesktop.Sdk//26.08` (`FLATPAK_SYSTEM=1 packaging/flatpak/build.sh`).
2. `packaging/flatpak/make-repo.sh` pulls the previous `stable` commit(s) from GitHub Pages (if present) so `flatpak update` keeps commit history and generates static deltas, exports and GPG-signs the new commit, prunes older history (`--prune-depth=2`), and writes `dev.lorendb.FilamentMail.flatpakref`, `filamentmail.flatpakrepo`, and `index.html`.
3. `deploy-pages` publishes `packaging/flatpak/_site/` to GitHub Pages.
4. `release` creates (or updates) the GitHub Release for `vX.Y.Z` with `dev.lorendb.FilamentMail.flatpakref` attached.

Running the workflow manually (`workflow_dispatch`) builds and uploads `dev.lorendb.FilamentMail.flatpakref` as a workflow artifact without publishing to Pages or creating a release.

### One-time GitHub repository setup

1. **Enable GitHub Pages and allow release tags:**
   - In **Settings → Pages**, set **Source** to **GitHub Actions**.
   - In **Settings → Environments → `github-pages`**, under **Deployment branches and tags**, click **Add deployment branch or tag rule**, select **Tag**, and add `v*`. (By default GitHub only allows the default branch to deploy to `github-pages`.)
2. **Create a dedicated GPG signing key** in an isolated temporary directory (so it doesn't touch your personal `~/.gnupg` keyring or config; passwordless is simplest for CI — if you set a passphrase, also add `FLATPAK_GPG_PASSPHRASE`):

   ```bash
   tmp=$(mktemp -d) && chmod 700 "$tmp"
   gpg --homedir "$tmp" --batch --passphrase '' --quick-generate-key \
     "Filament Mail Flatpak Signing Key <noreply@lorendb.dev>" rsa4096 sign never
   gpg --homedir "$tmp" --armor --export-secret-keys "Filament Mail Flatpak Signing Key"
   ```

3. **Add the GitHub Actions secret:** In **Settings → Secrets and variables → Actions**, create a repository secret named `FLATPAK_GPG_PRIVATE_KEY` containing the entire `-----BEGIN PGP PRIVATE KEY BLOCK-----` … `-----END PGP PRIVATE KEY BLOCK-----` output. If your key has a passphrase, also add `FLATPAK_GPG_PASSPHRASE`.
4. **Back up and clean up:** Save a backup copy of that private key (e.g., in a password manager — rotating keys later requires users to reinstall from a new `.flatpakref`), then remove the temporary directory:

   ```bash
   gpgconf --homedir "$tmp" --kill gpg-agent
   rm -rf "$tmp"
   ```

### Testing repo export locally

After running `packaging/flatpak/build.sh`, you can generate the static site locally and test installing from a local HTTP server:

```bash
PAGES_URL=http://127.0.0.1:8765 packaging/flatpak/make-repo.sh
python3 -m http.server -d packaging/flatpak/_site 8765
```

Pass `GPG_SIGN=<fingerprint>` to test a signed `.flatpakref` end-to-end with `flatpak install --user http://127.0.0.1:8765/dev.lorendb.FilamentMail.flatpakref`. Without `GPG_SIGN`, the local export is unsigned.

## After Cargo.lock changes

```bash
packaging/flatpak/update-cargo-sources.sh
```

Commit `cargo-sources.json` and `cargo-sources.stamp` with the lockfile. `build.sh` refuses to run when the stamp is not the SHA-256 of `Cargo.lock`.
