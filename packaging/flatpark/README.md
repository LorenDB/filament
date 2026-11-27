# FlatPark package

This directory is what FlatPark builds. It does not contain the app. At install time Flatpak downloads the official tarball from GitHub, checks the pinned checksum and size, and `apply_extra.sh` unpacks it to `/app/extra/app/filament-app`.

FlatPark will not accept `packaging/flatpak/dev.lorendb.FilamentMail.yml`. That manifest exists to produce the tarball. The file FlatPark builds is `dev.lorendb.FilamentMail.yml` in this directory.

App id: `dev.lorendb.FilamentMail`. Copy this directory to `registry/dev.lorendb.FilamentMail/` on a branch named `add/dev.lorendb.FilamentMail`. Suggested commit subject:

```text
feat(filamentmail): add Filament Mail, a keyboard-first email client (dev.lorendb.FilamentMail)
```

Open that pull request yourself. This repository does not.

## What is pinned

The managed block is a placeholder. Its sha256 is 64 zeros and its size is 1, so the manifest parses and an install fails the checksum. Do not submit it.

After the release asset exists:

```bash
packaging/flatpark/pin-tarball.sh \
  dist/filamentmail-0.1.0-linux-x86_64.tar.gz \
  https://github.com/LorenDB/filamentmail/releases/download/v0.1.0/filamentmail-0.1.0-linux-x86_64.tar.gz \
  --in-place
```

`resolve-update.sh` finds later releases. It prints JSON and does not edit the manifest. FlatPark rewrites the block between `# BEGIN MANAGED EXTRA-DATA` and `# END MANAGED EXTRA-DATA`, and prepends a `<release>` to the metainfo. Keep the asset name `filamentmail-<version>-linux-x86_64.tar.gz`. The name inside the pin stays `filamentmail.tar.gz`.

x86_64 only. Add aarch64 when a binary built in the SDK for that architecture exists, with its own `only-arches` entry and the same filename.

## Sandbox

| Grant | Why |
|---|---|
| `--share=ipc`, Wayland, fallback X11 | Window |
| `--device=dri` | GPUI draws with Vulkan |
| `--share=network` | IMAP, SMTP, OAuth loopback, remote images |
| `--talk-name=org.freedesktop.secrets` | The keyring crate uses Secret Service and has no portal backend |

Nothing else is granted. Mail and settings stay in the sandbox:

- Config: `~/.var/app/dev.lorendb.FilamentMail/config/filamentmail/config.toml`
- Database: `~/.var/app/dev.lorendb.FilamentMail/data/filamentmail/mail.db`
- Attachments: `~/.var/app/dev.lorendb.FilamentMail/Downloads`

Passwords are the exception. They go to the host keyring.

## Before you submit

1. Publish this repository at <https://github.com/LorenDB/filamentmail>, or edit `source_url`, the metainfo URLs, the placeholder download URL, and `resolve-update.sh` so they all name the real repository. FlatPark's release hook rejects a repository that is not `source_url`.
2. Tag `v<version>` matching `Cargo.toml`. `.github/workflows/release-linux.yml` builds the tarball, attaches it to the release, and notifies FlatPark. The notification does nothing until the app is listed, and it is allowed to fail.
3. Run `pin-tarball.sh --in-place` against that asset. The workflow does not rewrite the pin; FlatPark does that after the app is listed.
4. Run `sync-metadata.sh` after editing `assets/dev.lorendb.FilamentMail.desktop`, the metainfo, or the icon. Those copies are what the manifest installs. The icon file in this directory has to be named `dev.lorendb.FilamentMail.svg`; the small-size drawings go in `icons/<size>x<size>/` under the same name.
5. Take a screenshot of the running app with no account and no personal mail visible. FlatPark expects one default screenshot. Add it to the metainfo as an `<image>` URL, or commit the PNG beside the package and link it the way [their metainfo rules](https://flatpark.org/docs/packagers/basics/) describe. Do not invent a URL.
6. Install the result and say in the pull request what you ran. A review that cannot tell the app was started gets rejected.

`catalog.upstream_approved` is not set. After you say in public that the listing is wanted, set the flag in the FlatPark pull request and add the link to their upstream-approvals list in the same change.

## Local install test

Build the tarball first (`packaging/flatpak/README.md`), then serve it and pin a localhost URL. That writes `packaging/flatpark/_local/` and does not change the committed placeholder.

```bash
python3 -m http.server -d dist 8765
packaging/flatpark/pin-tarball.sh \
  dist/filamentmail-0.1.0-linux-x86_64.tar.gz \
  http://127.0.0.1:8765/filamentmail-0.1.0-linux-x86_64.tar.gz
flatpak-builder --user --force-clean --install --install-deps-from=flathub \
  packaging/flatpark/_local/_build \
  packaging/flatpark/_local/dev.lorendb.FilamentMail.yml
flatpak run dev.lorendb.FilamentMail
```

Leave the HTTP server running until `flatpak-builder --install` finishes. The download happens on the host. `apply_extra.sh` itself is offline.

## Install command, once listed

```bash
flatpak remote-add --if-not-exists --user flatpark https://dl.flatpark.org/flatpark.flatpakrepo
flatpak install --user flatpark dev.lorendb.FilamentMail
```

[![Get it on FlatPark](https://flatpark.org/badges/get-it-on-flatpark.svg)](https://flatpark.org/apps/dev.lorendb.FilamentMail/)
