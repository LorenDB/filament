#!/usr/bin/env bash
# Export the SDK-built Flatpaks into one static OSTree repository and generate
# the .flatpakref files, the .flatpakrepo, and the landing page for GitHub Pages.
#
# Every app under BUILD_ROOT is exported. With SYNC_PREVIOUS=1 the published
# repository is mirrored first, so an app that was not rebuilt this time keeps
# its last published build, and the others get static deltas from it. The
# site is generated from the repository's contents, not from BUILD_ROOT, so it
# lists every app the repository holds. Its landing page leaves an
# <!-- android --> line for packaging/fdroid/make-repo.sh to fill in.
#
# Environment variables:
#   PAGES_URL         Base URL where the site is published
#                     (default: https://lorendb.github.io/filament)
#   BRANCH            Flatpak branch to export (default: stable)
#   BUILD_ROOT        Directory with one Flatpak build per app, as build.sh
#                     leaves them (default: packaging/flatpak/_build)
#   OUT_DIR           Output directory for the site (default: packaging/flatpak/_site)
#   GPG_SIGN          GPG key ID or fingerprint for signing commits & summary
#   GPG_HOMEDIR       Optional GPG home directory
#   SYNC_PREVIOUS     Set to 1 to mirror the apps already published at
#                     PREVIOUS_REPO_URL before exporting
#   PREVIOUS_REPO_URL Upstream OSTree repo URL to sync from
#                     (default: ${PAGES_URL}/repo)
#   SOURCE_REV        Git commit the builds came from, shown in commit subjects
#                     (default: the checkout's HEAD)
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
build_root=${BUILD_ROOT:-$here/_build}
branch=${BRANCH:-stable}
pages_url=${PAGES_URL:-https://lorendb.github.io/filament}
pages_url=${pages_url%/}
out_dir=${OUT_DIR:-$here/_site}
repo_dir=$out_dir/repo
gpg_sign=${GPG_SIGN:-}
gpg_homedir=${GPG_HOMEDIR:-}
sync_previous=${SYNC_PREVIOUS:-0}
previous_repo_url=${PREVIOUS_REPO_URL:-${pages_url}/repo}
previous_repo_url=${previous_repo_url%/}
source_rev=${SOURCE_REV:-$(git -C "$root" rev-parse HEAD 2>/dev/null || true)}
short_rev=${source_rev:0:7}

builds=()
for metadata in "$build_root"/*/metadata; do
  [[ -f $metadata ]] && builds+=("$(dirname "$metadata")")
done
if [[ ${#builds[@]} -eq 0 ]]; then
  echo "no Flatpak builds under $build_root. Run packaging/flatpak/build.sh <app> first." >&2
  exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
if [[ -z $version ]]; then
  echo "could not read version from Cargo.toml" >&2
  exit 1
fi
label=$version
[[ -n $short_rev ]] && label="$version ($short_rev)"

arch=$(flatpak --default-arch)
repo_url="${pages_url}/repo/"
homepage_url="https://github.com/LorenDB/filament"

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
  echo "Syncing previously published apps from ${previous_repo_url}..."
  remote_args=(--if-not-exists)
  if [[ -n $gpg_sign ]]; then
    remote_args+=(--gpg-import="$pubkey_bin")
  else
    remote_args+=(--no-gpg-verify)
  fi
  ostree --repo="$repo_dir" remote add "${remote_args[@]}" prev "$previous_repo_url"
  # `remote refs` prints prev:<ref>. Only app refs are mirrored: the appstream
  # branches are regenerated below from whatever the repository ends up holding.
  if previous_refs=$(ostree --repo="$repo_dir" remote refs prev); then
    while IFS= read -r ref; do
      if ! ostree --repo="$repo_dir" pull --mirror --depth=2 prev "$ref"; then
        echo "Warning: could not pull ${ref} from ${previous_repo_url}." >&2
      fi
    done < <(sed -n "s|^prev:\(app/[^/]*/${arch}/${branch}\)$|\1|p" <<< "$previous_refs")
  else
    echo "Warning: could not list refs at ${previous_repo_url}; starting fresh." >&2
  fi
  ostree --repo="$repo_dir" remote delete prev
fi

for build in "${builds[@]}"; do
  app_id=$(sed -n 's/^name=//p' "$build/metadata" | head -1)
  echo "Exporting ${app_id} from ${build}..."
  flatpak build-export \
    --subject="${app_id} ${label}" \
    --update-appstream \
    --no-update-summary \
    "${gpg_args[@]}" \
    "$repo_dir" "$build" "$branch"
done

flatpak build-update-repo \
  --title="Filament" \
  --comment="Official Flatpak repository for the Filament apps" \
  --homepage="$homepage_url" \
  --default-branch="$branch" \
  --generate-static-deltas \
  --prune \
  --prune-depth=2 \
  "${gpg_args[@]}" \
  "$repo_dir"

: > "$out_dir/.nojekyll"

{
  cat <<EOF
[Flatpak Repo]
Title=Filament
Comment=Official Flatpak repository for the Filament apps
Url=${repo_url}
Homepage=${homepage_url}
DefaultBranch=${branch}
EOF
  if [[ -n $gpg_key_b64 ]]; then
    printf 'GPGKey=%s\n' "$gpg_key_b64"
  fi
} > "$out_dir/filament.flatpakrepo"

# One .flatpakref, icon, and landing-page entry per app in the repository.
# Names and summaries come from each app's own metainfo.
app_entries=""
app_count=0
while IFS= read -r ref; do
  app_id=$(cut -d/ -f2 <<< "$ref")
  metainfo=$(ostree --repo="$repo_dir" cat "$ref" "/files/share/metainfo/${app_id}.metainfo.xml")
  name=$(sed -n 's|.*<name>\(.*\)</name>.*|\1|p' <<< "$metainfo" | head -1)
  summary=$(sed -n 's|.*<summary>\(.*\)</summary>.*|\1|p' <<< "$metainfo" | head -1)
  subject=$(ostree --repo="$repo_dir" log "$ref" | sed -n 's/^    //p' | head -1)
  icon_url="${pages_url}/${app_id}.svg"
  ostree --repo="$repo_dir" cat "$ref" "/files/share/icons/hicolor/scalable/apps/${app_id}.svg" \
    > "$out_dir/${app_id}.svg"

  {
    cat <<EOF
[Flatpak Ref]
Version=1
Title=${name}
Comment=${summary}
Name=${app_id}
Branch=${branch}
Url=${repo_url}
Homepage=${homepage_url}
Icon=${icon_url}
SuggestRemoteName=filament
IsRuntime=false
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
EOF
    if [[ -n $gpg_key_b64 ]]; then
      printf 'GPGKey=%s\n' "$gpg_key_b64"
    fi
  } > "$out_dir/${app_id}.flatpakref"

  app_entries+=$(cat <<EOF

  <section class="app">
    <div class="header">
      <img src="${app_id}.svg" alt="" width="48" height="48">
      <div>
        <h2>${name}</h2>
        <p>${summary}</p>
      </div>
    </div>
    <p><a class="btn" href="${app_id}.flatpakref">Download ${app_id}.flatpakref</a></p>
    <pre><code>flatpak install --user ${pages_url}/${app_id}.flatpakref</code></pre>
    <p class="build">Latest build: ${subject#"${app_id} "}</p>
  </section>
EOF
)
  app_count=$((app_count + 1))
done < <(ostree --repo="$repo_dir" refs | grep "^app/[^/]*/${arch}/${branch}$" | sort)

cat > "$out_dir/index.html" <<EOF
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Filament — Install</title>
  <style>
    body { font-family: system-ui, -apple-system, sans-serif; max-width: 42rem; margin: 3rem auto; padding: 0 1.25rem; line-height: 1.6; color: #1f2328; }
    @media (prefers-color-scheme: dark) { body { background: #0d1117; color: #e6edf3; } pre { background: #161b22; } a { color: #ff7b5c; } }
    pre { background: #f6f8fa; padding: 0.9rem 1rem; border-radius: 6px; overflow-x: auto; }
    .app { margin-top: 2.5rem; }
    .header { display: flex; align-items: center; gap: 0.9rem; }
    .header h2, .header p { margin: 0; }
    .build { font-size: 0.9rem; opacity: 0.75; }
    .btn { display: inline-block; padding: 0.6rem 1.1rem; border-radius: 6px; background: #c23211; color: #fff; text-decoration: none; font-weight: 600; }
    .btn:hover { background: #a82a0e; }
  </style>
</head>
<body>
  <h1>Filament</h1>
  <p>Builds of the Filament apps, updated from every commit to <code>master</code>. Install an app below; afterwards <code>flatpak update</code> keeps it current.</p>
${app_entries}
  <!-- android -->
  <p style="margin-top: 2.5rem;">
    <a href="${homepage_url}">Source</a> &middot;
    <a href="filament.flatpakrepo">filament.flatpakrepo</a> (adds the whole repository as a remote)
  </p>
</body>
</html>
EOF

echo "Exported ${app_count} app(s) for ${label} (${arch}/${branch}) to ${out_dir}"
if [[ -z $gpg_sign ]]; then
  echo "Note: GPG_SIGN was not set; repository is unsigned." >&2
fi
