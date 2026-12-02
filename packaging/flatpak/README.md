# Flatpak build and distribution

Each Filament app is built inside the Freedesktop 26.08 SDK so its binary links that runtime's libraries (`libssl.so.3`, `libxcb`, `libxkbcommon`), not the host's. A binary built with `cargo` on the host will not run in the sandbox.

| App | Short name | Manifest |
|---|---|---|
| Filament Mail | `mail` | `dev.lorendb.FilamentMail.yml` |
| Filament Edit | `edit` | `dev.lorendb.FilamentEdit.yml` |
| Filament MCP | `mcp` | `dev.lorendb.FilamentMCP.yml` |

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

GPUI's build script runs bindgen, so the manifests also pull in the LLVM 23 SDK extension and point `LIBCLANG_PATH` at it.

## Build and install locally

```bash
packaging/flatpak/build.sh mail --install
flatpak run dev.lorendb.FilamentMail

packaging/flatpak/build.sh edit --install
flatpak run dev.lorendb.FilamentEdit

packaging/flatpak/build.sh mcp --install
flatpak run dev.lorendb.FilamentMCP
```

`build.sh` copies the source into `packaging/flatpak/stage` (gitignored) without `target/`, `.git`, or `android/`, then runs `flatpak-builder` into `packaging/flatpak/_build/<app>`. There is no network during the build. Dependencies come from `cargo-sources.json`, which covers the whole workspace's `Cargo.lock`, so every app shares it.

## Rolling releases (GitHub Pages OSTree repo)

`.github/workflows/flatpak.yml` publishes one OSTree repository holding every app, at `https://lorendb.github.io/filament/repo/`. GitHub Pages serves it (deployed with `actions/deploy-pages`, so no binary blobs are committed to git). Each app gets a `.flatpakref` beside it, and `filament.flatpakrepo` adds the whole repository as a remote.

On every push to `master`:

1. The `build` job builds each app in parallel inside `org.freedesktop.Sdk//26.08` (`FLATPAK_SYSTEM=1 packaging/flatpak/build.sh <app>`).
2. The `repo` job runs `packaging/flatpak/make-repo.sh`. It mirrors the apps already published on GitHub Pages, so `flatpak update` gets static deltas and an app whose build failed keeps its last published build. It then exports and GPG-signs the new builds, prunes older history (`--prune-depth=2`), and writes a `.flatpakref` per app, `filament.flatpakrepo`, and `index.html` from what the repository now holds.
3. `deploy-pages` publishes `packaging/flatpak/_site/` to GitHub Pages.

A newer push cancels a run that is still building. Installed apps follow `master`: `flatpak update` always installs the latest published build.

Pushing a tag `vX.Y.Z` that matches the `version` in the root `Cargo.toml` does the same, and the `release` job also creates (or updates) the GitHub Release for that tag with every `.flatpakref` attached. Tags are occasional markers; they publish to the same repository and branch as `master`.

Running the workflow manually (`workflow_dispatch`) builds the site and uploads the `.flatpakref` files as a workflow artifact without publishing anything.

### One-time GitHub repository setup

1. **Enable GitHub Pages and allow deployments:**
   - In **Settings → Pages**, set **Source** to **GitHub Actions**.
   - In **Settings → Environments → `github-pages`**, under **Deployment branches and tags**, make sure `master` is allowed (GitHub adds the default branch) and, for tagged releases, add a **Tag** rule for `v*`.
2. **Create a dedicated GPG signing key** in an isolated temporary directory (so it doesn't touch your personal `~/.gnupg` keyring or config; passwordless is simplest for CI — if you set a passphrase, also add `FLATPAK_GPG_PASSPHRASE`):

   ```bash
   tmp=$(mktemp -d) && chmod 700 "$tmp"
   gpg --homedir "$tmp" --batch --passphrase '' --quick-generate-key \
     "Filament Flatpak Signing Key <noreply@lorendb.dev>" rsa4096 sign never
   gpg --homedir "$tmp" --armor --export-secret-keys "Filament Flatpak Signing Key"
   ```

3. **Add the GitHub Actions secret:** In **Settings → Secrets and variables → Actions**, create a repository secret named `FLATPAK_GPG_PRIVATE_KEY` containing the entire `-----BEGIN PGP PRIVATE KEY BLOCK-----` … `-----END PGP PRIVATE KEY BLOCK-----` output. If your key has a passphrase, also add `FLATPAK_GPG_PASSPHRASE`.
4. **Back up and clean up:** Save a backup copy of that private key (e.g., in a password manager — rotating keys later requires users to reinstall from a new `.flatpakref`), then remove the temporary directory:

   ```bash
   gpgconf --homedir "$tmp" --kill gpg-agent
   rm -rf "$tmp"
   ```

The repository is signed with the key Filament Mail's releases used, so existing Filament Mail installs can switch remotes without reinstalling (see the top-level README).

### Testing repo export locally

After building one or more apps with `packaging/flatpak/build.sh`, generate the static site and serve it:

```bash
PAGES_URL=http://127.0.0.1:8765 packaging/flatpak/make-repo.sh
python3 -m http.server -d packaging/flatpak/_site 8765
```

Pass `GPG_SIGN=<fingerprint>` to test a signed `.flatpakref` end-to-end with `flatpak install --user http://127.0.0.1:8765/dev.lorendb.FilamentMail.flatpakref`. Without `GPG_SIGN`, the local export is unsigned. With `SYNC_PREVIOUS=1`, the script first mirrors the repository already served at `PAGES_URL` (or `PREVIOUS_REPO_URL`), as CI does.

## After Cargo.lock changes

```bash
packaging/flatpak/update-cargo-sources.sh
```

Commit `cargo-sources.json` and `cargo-sources.stamp` with the lockfile. `build.sh` refuses to run when the stamp is not the SHA-256 of `Cargo.lock`.

## Adding an app

1. Add a manifest named `<app ID>.yml` here; copy an existing one and change the `id`, `command`, `finish-args`, module name, `CARGO_HOME`, and install commands.
2. Add its short name to the `case` in `build.sh` and to the `app` matrix in `.github/workflows/flatpak.yml`.
3. Install `<app ID>.metainfo.xml` and a scalable `<app ID>.svg` icon from the manifest: `make-repo.sh` reads the app's name, summary, and icon from them. Also install 16–48px icons, drawn with `packaging/icons/` (see its README).
