#!/usr/bin/env bash
# Build the F-Droid repository of Filament Mail's Android builds, which GitHub
# Pages serves beside the Flatpak repository, at <PAGES_URL>/fdroid/repo.
#
# The repository holds one APK: the one with the highest versionCode among
# those in APK_DIR and, with SYNC_PREVIOUS=1, the one already published, so a
# failed Android build leaves the last published one in place. Every APK it
# publishes must be signed with the app key, and `fdroid update` signs the
# index with the repository key. Both keys are in one keystore (README.md).
#
# Run it after packaging/flatpak/make-repo.sh: it adds Filament Mail for Android
# to that script's landing page, in place of the <!-- android --> line.
#
# Needs fdroidserver (`fdroid`), a JDK's keytool and jarsigner, python3, and the
# Android SDK's build-tools (apksigner, aapt2) under ANDROID_HOME.
#
# Environment variables:
#   ANDROID_KEYSTORE_PATH      Keystore holding both keys (required)
#   ANDROID_KEYSTORE_PASSWORD  Its password, which is also each key's (required)
#   ANDROID_KEY_ALIAS          The app key (default: filamentmail)
#   FDROID_KEY_ALIAS           The repository key (default: fdroid)
#   APK_DIR                    Directory of newly built APKs (optional)
#   PAGES_URL                  Base URL where the site is published
#                              (default: https://lorendb.github.io/filament)
#   OUT_DIR                    The site to add the repository to
#                              (default: packaging/flatpak/_site)
#   SYNC_PREVIOUS              Set to 1 to consider the APK published at PAGES_URL
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
app_id=dev.lorendb.filamentmail
pages_url=${PAGES_URL:-https://lorendb.github.io/filament}
pages_url=${pages_url%/}
repo_url=$pages_url/fdroid/repo
out_dir=${OUT_DIR:-$root/packaging/flatpak/_site}
apk_dir=${APK_DIR:-}
sync_previous=${SYNC_PREVIOUS:-0}
keystore=$(realpath "${ANDROID_KEYSTORE_PATH:?set ANDROID_KEYSTORE_PATH to the keystore}")
: "${ANDROID_KEYSTORE_PASSWORD:?set ANDROID_KEYSTORE_PASSWORD}"
app_alias=${ANDROID_KEY_ALIAS:-filamentmail}
repo_alias=${FDROID_KEY_ALIAS:-fdroid}

build_tools=$(find "${ANDROID_HOME:?set ANDROID_HOME to the Android SDK}/build-tools" \
  -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -1)
if [[ -z $build_tools || ! -x $build_tools/apksigner || ! -x $build_tools/aapt2 ]]; then
  echo "no build-tools with apksigner and aapt2 under $ANDROID_HOME" >&2
  exit 1
fi
for tool in fdroid keytool python3; do
  if ! command -v "$tool" >/dev/null; then
    echo "$tool not found" >&2
    exit 1
  fi
done

# SHA-256 of a key's certificate: for the app key, what apksigner reports for a
# signed APK; for the repository key, the fingerprint F-Droid checks.
# keytool prints its errors on stdout, so they would vanish into sha256sum.
cert_sha256() {
  local cert out
  cert=$(mktemp)
  if ! out=$(keytool -exportcert -keystore "$keystore" -storepass:env ANDROID_KEYSTORE_PASSWORD \
    -alias "$1" -file "$cert" 2>&1); then
    rm -f "$cert"
    echo "could not read the key '$1' from $keystore: $out" >&2
    exit 1
  fi
  sha256sum "$cert" | cut -d' ' -f1
  rm -f "$cert"
}
app_cert=$(cert_sha256 "$app_alias")
fingerprint=$(cert_sha256 "$repo_alias" | tr '[:lower:]' '[:upper:]')

# Prints "<versionCode> <versionName>", or nothing for another app's APK.
apk_version() {
  "$build_tools/aapt2" dump badging "$1" |
    sed -n "s/^package: name='${app_id//./\\.}' versionCode='\([0-9]*\)' versionName='\([^']*\)'.*/\1 \2/p"
}

work=$here/_work
rm -rf "$work"
mkdir -p "$work/repo" "$work/previous" "$work/config"

new_apks=()
if [[ -n $apk_dir ]]; then
  for apk in "$apk_dir"/*.apk; do
    [[ -f $apk ]] && new_apks+=("$apk")
  done
fi

previous_apks=()
if [[ $sync_previous == 1 ]]; then
  status=$(curl -sSL -o "$work/previous/index-v2.json" -w '%{http_code}' "$repo_url/index-v2.json" || true)
  if [[ $status == 200 ]]; then
    # The newest published APK: its file name, SHA-256, and when it was added.
    prev_name="" prev_sha256="" prev_added=""
    read -r prev_name prev_sha256 prev_added < <(python3 - "$work/previous/index-v2.json" "$app_id" <<'EOF'
import json, sys
index = json.load(open(sys.argv[1]))
versions = index.get("packages", {}).get(sys.argv[2], {}).get("versions", {})
if versions:
    v = max(versions.values(), key=lambda v: v["manifest"]["versionCode"])
    print(v["file"]["name"].lstrip("/"), v["file"]["sha256"], v["added"])
EOF
    ) || true
    if [[ -n $prev_name ]]; then
      echo "Fetching the published ${prev_name}..."
      curl -fsSL -o "$work/previous/$prev_name" "$repo_url/$prev_name"
      echo "$prev_sha256  $work/previous/$prev_name" | sha256sum -c --quiet
      # Keep the date it was first published (fdroid update --use-date-from-apk).
      touch -d "@$((prev_added / 1000))" "$work/previous/$prev_name"
      previous_apks+=("$work/previous/$prev_name")
    fi
  elif [[ $status == 404 ]]; then
    echo "No F-Droid repository is published at $repo_url yet."
  elif [[ ${#new_apks[@]} -gt 0 ]]; then
    echo "Warning: could not read $repo_url (HTTP $status); publishing the new build only." >&2
  else
    # Without a new build, going on would take the repository off the site.
    echo "could not read $repo_url (HTTP $status), and there is no new build" >&2
    exit 1
  fi
fi

# The published APK comes first, so a rebuild of the same commit (a tag pushed
# after master) leaves it as it is.
best="" best_code=-1 best_name=""
for apk in "${previous_apks[@]}" "${new_apks[@]}"; do
  code="" name=""
  read -r code name < <(apk_version "$apk") || true
  if [[ -z $code ]]; then
    echo "$apk is not an APK of $app_id" >&2
    exit 1
  fi
  if ((code > best_code)); then
    best=$apk best_code=$code best_name=$name
  fi
done
if [[ -z $best ]]; then
  echo "No APK to publish; the site has no F-Droid repository this time." >&2
  exit 0
fi

signer=$("$build_tools/apksigner" verify --print-certs "$best" |
  sed -n 's/^Signer #1 certificate SHA-256 digest: //p')
if [[ $signer != "$app_cert" ]]; then
  echo "$best is signed by ${signer:-no key}, not by the app key '$app_alias' ($app_cert)" >&2
  exit 1
fi
apk_name=${app_id}_${best_code}.apk
cp -p "$best" "$work/repo/$apk_name"
echo "Publishing $apk_name ($best_name)"

cp -r "$here/metadata" "$work/metadata"
cp "$here/categories.yml" "$work/config/categories.yml"
# fdroid update reads repo_icon both from the working directory and from
# repo/icons/, so the repository's icon (the app's) goes in both.
mkdir -p "$work/repo/icons"
cp "$here/metadata/$app_id/en-US/icon.png" "$work/icon.png"
cp "$work/icon.png" "$work/repo/icons/icon.png"
(
  umask 077
  cat > "$work/config.yml" <<EOF
repo_url: '$repo_url'
repo_name: Filament
repo_description: >-
  Filament Mail for Android, built from every commit to the master branch of
  https://github.com/LorenDB/filament.
repo_icon: icon.png
archive_older: 0
sdk_path: '$ANDROID_HOME'
keystore: '$keystore'
repo_keyalias: '$repo_alias'
keystorepass: {env: ANDROID_KEYSTORE_PASSWORD}
keypass: {env: ANDROID_KEYSTORE_PASSWORD}
EOF
)
(cd "$work" && fdroid update --use-date-from-apk)

dest=$out_dir/fdroid/repo
rm -rf "$out_dir/fdroid"
mkdir -p "$dest"
cp -a "$work/repo/." "$dest/"
# fdroid update's own logs, not part of the repository.
rm -rf "$dest/status"

summary=$(sed -n 's/^Summary: //p' "$here/metadata/$app_id.yml")
add_link="${repo_url}?fingerprint=${fingerprint}"
section=$(cat <<EOF
  <section class="app">
    <div class="header">
      <img src="fdroid/repo/icons/icon.png" alt="" width="48" height="48">
      <div>
        <h2>Filament Mail for Android</h2>
        <p>${summary}</p>
      </div>
    </div>
    <p>Add this repository to F-Droid (or another F-Droid client, such as Droid-ify or Neo Store) and install Filament Mail from it; the client keeps it up to date. On your phone, tap the button, or scan the code with the client:</p>
    <p><a class="btn" href="https://fdroid.link/#${add_link}">Add to F-Droid</a></p>
    <p><img src="fdroid/repo/index.png" alt="QR code of the repository address" width="180" height="180"></p>
    <pre><code>${add_link}</code></pre>
    <p class="build">Latest build: ${best_name} &middot; <a href="fdroid/repo/${apk_name}">${apk_name}</a></p>
  </section>
EOF
)
index_html=$out_dir/index.html
if [[ -f $index_html ]] && grep -q '^ *<!-- android -->$' "$index_html"; then
  section_file=$work/section.html
  printf '%s\n' "$section" > "$section_file"
  awk -v section="$section_file" '
    /^ *<!-- android -->$/ { while ((getline line < section) > 0) print line; next }
    { print }
  ' "$index_html" > "$index_html.new"
  mv "$index_html.new" "$index_html"
else
  echo "Note: no landing page with an <!-- android --> line in $out_dir; added the repository only." >&2
fi

echo "F-Droid repository: $repo_url"
echo "Repository key fingerprint (SHA-256): $fingerprint"
