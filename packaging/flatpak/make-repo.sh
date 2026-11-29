#!/usr/bin/env bash
# Export the SDK-built Flatpak into a static OSTree repository and generate
# the .flatpakref, .flatpakrepo, and landing page files for GitHub Pages.
#
# Environment variables:
#   PAGES_URL         Base URL where the site is published
#                     (default: https://lorendb.github.io/filamentmail)
#   BRANCH            Flatpak branch to export (default: stable)
#   OUT_DIR           Output directory for the site (default: packaging/flatpak/_site)
#   GPG_SIGN          GPG key ID or fingerprint for signing commits & summary
#   GPG_HOMEDIR       Optional GPG home directory
#   SYNC_PREVIOUS     Set to 1 to pull previous commits from PREVIOUS_REPO_URL
#                     so flatpak update keeps commit history and static deltas
#   PREVIOUS_REPO_URL Upstream OSTree repo URL to sync from
#                     (default: ${PAGES_URL}/repo)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
build_dir=${BUILD_DIR:-$here/_build}
app_id=dev.lorendb.FilamentMail
branch=${BRANCH:-stable}
pages_url=${PAGES_URL:-https://lorendb.github.io/filamentmail}
pages_url=${pages_url%/}
out_dir=${OUT_DIR:-$here/_site}
repo_dir=$out_dir/repo
gpg_sign=${GPG_SIGN:-}
gpg_homedir=${GPG_HOMEDIR:-}
sync_previous=${SYNC_PREVIOUS:-0}
previous_repo_url=${PREVIOUS_REPO_URL:-${pages_url}/repo}
previous_repo_url=${previous_repo_url%/}

if [[ ! -f $build_dir/metadata ]]; then
  echo "no Flatpak build at $build_dir. Run packaging/flatpak/build.sh first." >&2
  exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
if [[ -z $version ]]; then
  echo "could not read version from Cargo.toml" >&2
  exit 1
fi

arch=$(flatpak --default-arch)
repo_url="${pages_url}/repo/"
icon_url="${pages_url}/${app_id}.svg"
homepage_url="https://github.com/LorenDB/filamentmail"

gpg_args=()
gpg_cmd=(gpg)
if [[ -n $gpg_homedir ]]; then
  gpg_args+=(--gpg-homedir="$gpg_homedir")
  gpg_cmd+=(--homedir "$gpg_homedir")
fi

gpg_key_b64=""
tmp_dir=$(mktemp -d)
trap 'rm -rf "$tmp_dir"' EXIT

if [[ -n $gpg_sign ]]; then
  gpg_args+=(--gpg-sign="$gpg_sign")
  pubkey_bin=$tmp_dir/public.gpg
  "${gpg_cmd[@]}" --export "$gpg_sign" > "$pubkey_bin"
  if [[ ! -s $pubkey_bin ]]; then
    echo "failed to export public GPG key for $gpg_sign" >&2
    exit 1
  fi
  gpg_key_b64=$(base64 < "$pubkey_bin" | tr -d '\r\n')
fi

rm -rf "$out_dir"
mkdir -p "$out_dir"
ostree init --mode=archive-z2 --repo="$repo_dir"

if [[ $sync_previous == 1 ]] && curl -fsI "${previous_repo_url}/config" >/dev/null 2>&1; then
  echo "Syncing previous ${branch} commits from ${previous_repo_url}..."
  remote_args=(--if-not-exists)
  if [[ -n $gpg_sign ]]; then
    remote_args+=(--gpg-import="$pubkey_bin")
  else
    remote_args+=(--no-gpg-verify)
  fi
  ostree --repo="$repo_dir" remote add "${remote_args[@]}" prev "$previous_repo_url"
  if ! ostree --repo="$repo_dir" pull --mirror --depth=2 prev "app/${app_id}/${arch}/${branch}"; then
    echo "Warning: could not pull previous commits from ${previous_repo_url}; starting fresh." >&2
  fi
  ostree --repo="$repo_dir" remote delete prev
fi

flatpak build-export \
  --subject="Filament Mail ${version}" \
  --update-appstream \
  --no-update-summary \
  "${gpg_args[@]}" \
  "$repo_dir" "$build_dir" "$branch"

flatpak build-update-repo \
  --title="Filament Mail" \
  --comment="Official Filament Mail Flatpak repository" \
  --homepage="$homepage_url" \
  --icon="$icon_url" \
  --default-branch="$branch" \
  --generate-static-deltas \
  --prune \
  --prune-depth=2 \
  "${gpg_args[@]}" \
  "$repo_dir"

cp "$root/assets/icons/filamentmail.svg" "$out_dir/${app_id}.svg"
: > "$out_dir/.nojekyll"

{
  cat <<EOF
[Flatpak Ref]
Version=1
Title=Filament Mail
Comment=A fast, native email client for Linux
Name=${app_id}
Branch=${branch}
Url=${repo_url}
Homepage=${homepage_url}
Icon=${icon_url}
SuggestRemoteName=filamentmail
IsRuntime=false
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
EOF
  if [[ -n $gpg_key_b64 ]]; then
    printf 'GPGKey=%s\n' "$gpg_key_b64"
  fi
} > "$out_dir/${app_id}.flatpakref"

{
  cat <<EOF
[Flatpak Repo]
Title=Filament Mail
Comment=Official Filament Mail Flatpak repository
Url=${repo_url}
Homepage=${homepage_url}
Icon=${icon_url}
DefaultBranch=${branch}
EOF
  if [[ -n $gpg_key_b64 ]]; then
    printf 'GPGKey=%s\n' "$gpg_key_b64"
  fi
} > "$out_dir/filamentmail.flatpakrepo"

cat > "$out_dir/index.html" <<EOF
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Filament Mail — Flatpak Repository</title>
  <style>
    body { font-family: system-ui, -apple-system, sans-serif; max-width: 42rem; margin: 3rem auto; padding: 0 1.25rem; line-height: 1.6; color: #1f2328; }
    @media (prefers-color-scheme: dark) { body { background: #0d1117; color: #e6edf3; } pre { background: #161b22; } a { color: #ff7b5c; } }
    pre { background: #f6f8fa; padding: 0.9rem 1rem; border-radius: 6px; overflow-x: auto; }
    .header { display: flex; align-items: center; gap: 0.9rem; }
    .btn { display: inline-block; padding: 0.6rem 1.1rem; border-radius: 6px; background: #c23211; color: #fff; text-decoration: none; font-weight: 600; }
    .btn:hover { background: #a82a0e; }
  </style>
</head>
<body>
  <div class="header">
    <img src="${app_id}.svg" alt="" width="48" height="48">
    <div>
      <h1 style="margin: 0;">Filament Mail</h1>
      <p style="margin: 0;">Flatpak repository (latest: v${version})</p>
    </div>
  </div>
  <p>Install Filament Mail with automatic updates via Flatpak:</p>
  <p><a class="btn" href="${app_id}.flatpakref">Download ${app_id}.flatpakref</a></p>
  <p>Or install from the terminal:</p>
  <pre><code>flatpak install --user ${pages_url}/${app_id}.flatpakref</code></pre>
  <p>After installation, <code>flatpak update</code> will keep Filament Mail up to date automatically.</p>
  <p>
    <a href="${homepage_url}">Source &amp; Releases</a> &middot;
    <a href="filamentmail.flatpakrepo">filamentmail.flatpakrepo</a>
  </p>
</body>
</html>
EOF

echo "Exported Flatpak repo for v${version} (${arch}/${branch}) to ${out_dir}"
if [[ -z $gpg_sign ]]; then
  echo "Note: GPG_SIGN was not set; repository is unsigned." >&2
fi
