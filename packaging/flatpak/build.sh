#!/usr/bin/env bash
# Compile one Filament app with the Freedesktop 26.08 SDK and, with --install,
# install the result for the current user.
#
#   packaging/flatpak/build.sh <app> [--install]
#
# <app> is mail, edit, or mcp. The build lands in packaging/flatpak/_build/<app>,
# where make-repo.sh picks it up.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

usage() {
  echo "usage: $0 mail|edit|mcp [--install]" >&2
  exit 2
}

app=${1:-}
case $app in
  mail) app_id=dev.lorendb.FilamentMail ;;
  edit) app_id=dev.lorendb.FilamentEdit ;;
  mcp) app_id=dev.lorendb.FilamentMCP ;;
  *) usage ;;
esac
install_app=0
if [[ ${2:-} == --install ]]; then
  install_app=1
elif [[ -n ${2:-} ]]; then
  usage
fi

stamp=$(sha256sum "$root/Cargo.lock" | awk '{print $1}')
recorded=$(cat "$here/cargo-sources.stamp" 2>/dev/null || true)
if [[ $stamp != "$recorded" ]]; then
  echo "Cargo.lock does not match packaging/flatpak/cargo-sources.stamp." >&2
  echo "Run packaging/flatpak/update-cargo-sources.sh and commit both files." >&2
  exit 1
fi

stage=$here/stage
rm -rf "$stage"
mkdir -p "$stage"
tar -C "$root" \
  --exclude ./target \
  --exclude ./.git \
  --exclude ./.flatpak-builder \
  --exclude ./android \
  --exclude ./packaging/flatpak/stage \
  --exclude ./packaging/flatpak/_build \
  --exclude ./packaging/flatpak/_site \
  --exclude ./packaging/flatpak/repo \
  --exclude ./packaging/flatpak/cargo-sources.json \
  -cf - . | tar -C "$stage" -xf -

# GitHub Actions has no per-user Flatpak session. FLATPAK_SYSTEM=1 uses the
# system installation, which `sudo flatpak install` populates on the runner.
# That mode needs flatpak-builder on PATH. Locally, leave it unset.
args=(
  --force-clean
  --keep-build-dirs
  --disable-rofiles-fuse
  --install-deps-from=flathub
)
if [[ ${FLATPAK_SYSTEM:-} == 1 ]]; then
  if ! command -v flatpak-builder >/dev/null 2>&1; then
    echo "FLATPAK_SYSTEM=1 needs flatpak-builder on PATH." >&2
    exit 1
  fi
else
  args+=(--user)
fi
if [[ $install_app -eq 1 ]]; then
  args+=(--install)
fi
args+=("$here/_build/$app" "$here/$app_id.yml")

if command -v flatpak-builder >/dev/null 2>&1; then
  flatpak-builder "${args[@]}"
else
  # The app's wrapper points flatpak-builder at the host flatpak and the
  # host user repository. Overriding --command skips that and cannot see
  # the flathub remote.
  flatpak run --filesystem="$root" org.flatpak.Builder "${args[@]}"
fi
