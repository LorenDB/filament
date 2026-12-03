# F-Droid repository (Filament Mail for Android)

Every push to `master` builds Filament Mail for Android and publishes it in an F-Droid repository at `https://lorendb.github.io/filament/fdroid/repo`, on the same GitHub Pages site as the [Flatpak repository](../flatpak/README.md). F-Droid, and clients such as Droid-ify and Neo Store, install the app from it and keep it on the latest build, the way `flatpak update` does on Linux.

Nothing is published until the signing secrets below are set. Until then, each run still builds the APK, signs it with a throwaway debug key, and uploads it as a workflow artifact.

## How it works

`.github/workflows/publish.yml` builds and publishes both repositories:

1. The `android` job builds the APK with `android/build.sh --abi arm64-v8a --release`: the Rust library cross-compiled with the runner's NDK, then Gradle, signed with the app key. It checks the signature and that the library is inside, then uploads the APK as the `android-apk` artifact, kept for 7 days.
2. The `repo` job exports the Flatpaks, then runs `packaging/fdroid/make-repo.sh`. The script takes whichever APK has the higher `versionCode`: the one just built, or the one already published. If the Android build fails, the last published APK stays. The script refuses an APK that the app key did not sign. Then fdroidserver's `fdroid update` writes the index and signs it with the repository key. The repository goes in the site's `fdroid/repo/`, and the landing page gets a Filament Mail for Android section with an "Add to F-Droid" link and a QR code. Only the newest APK is kept; there is no archive.
3. `deploy-pages` publishes the site.

**Version numbers.** `android/build.sh` sets `versionCode` to the number of commits in `HEAD` and `versionName` to `Cargo.toml`'s version and the commit, for example `0.2.0 (063270e)`. F-Droid offers an update only when the `versionCode` goes up, so `master`'s history must never be rewritten. A shallow clone can't count commits, so the build fails unless `FILAMENT_VERSION_CODE` is set.

**One ABI.** Only `arm64-v8a` is built, which covers phones. x86_64 is for emulators and Chromebooks; build that locally with `android/build.sh --abi x86_64`.

**Caches.** The Rust library takes about 5 minutes on 8 cores without a cache. The `android` job keeps Cargo's target directory and registry in the Actions cache, keyed by the Rust version, the NDK and the commit, and dates the sources with `packaging/flatpak/date-sources.sh`, the same way as the Flatpak builds ("Build caches" in the Flatpak README). A push therefore recompiles only the crates it changed. Gradle's downloads have their own cache, keyed by the Gradle files. A new stable Rust or a new NDK on the runner starts the compiler cache over.

## One-time GitHub setup

GitHub Pages is already set up for the Flatpak repository. The F-Droid repository only needs two keys, stored as two repository secrets.

1. **Create the keystore.** It holds two keys with one password. `keytool` comes with any JDK.

   ```bash
   tmp=$(mktemp -d) && chmod 700 "$tmp"
   read -rs -p 'Keystore password: ' ANDROID_KEYSTORE_PASSWORD && echo && export ANDROID_KEYSTORE_PASSWORD
   keytool -genkeypair -keystore "$tmp/filament-android.p12" -storetype PKCS12 \
     -storepass:env ANDROID_KEYSTORE_PASSWORD -alias filamentmail \
     -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Filament Mail"
   keytool -genkeypair -keystore "$tmp/filament-android.p12" -storetype PKCS12 \
     -storepass:env ANDROID_KEYSTORE_PASSWORD -alias fdroid \
     -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=Filament F-Droid repository"
   ```

   `filamentmail` signs the APK; Android installs an update only if it is signed with the same key. `fdroid` signs the repository index, and its fingerprint is part of the address people add to F-Droid.

2. **Add the repository secrets.** In **Settings → Secrets and variables → Actions**, create `ANDROID_KEYSTORE_BASE64` (the keystore, base64-encoded on one line) and `ANDROID_KEYSTORE_PASSWORD`. With the GitHub CLI:

   ```bash
   base64 -w0 "$tmp/filament-android.p12" | gh secret set ANDROID_KEYSTORE_BASE64
   printf '%s' "$ANDROID_KEYSTORE_PASSWORD" | gh secret set ANDROID_KEYSTORE_PASSWORD
   ```

3. **Back up the keystore, then delete the temporary copy.** Store `filament-android.p12` and its password somewhere safe, such as a password manager. Without the app key, no update installs over an existing install: everyone must uninstall Filament Mail, which deletes its accounts and cached mail on the phone, and install it again. Without the repository key, everyone must remove the repository and add it again with a new fingerprint.

   ```bash
   unset ANDROID_KEYSTORE_PASSWORD
   rm -rf "$tmp"
   ```

4. **Run it.** To check the setup without publishing, open **Actions → Publish → Run workflow**. A manual run builds and signs everything and uploads the APK without deploying. The next push to `master` publishes the repository. https://lorendb.github.io/filament/ then shows the Android section, and the `repo` job's log prints the repository key's fingerprint.

To use a keystore you already sign local release builds with, rename its app key to `filamentmail` (`keytool -changealias`) and add the `fdroid` key to it with the second command above. The workflow uses the keystore's password for both keys, so a JKS keystore whose key passwords differ must first be converted to PKCS12 (`keytool -importkeystore -deststoretype PKCS12`).

## Installing

On the phone, open https://lorendb.github.io/filament/ and tap **Add to F-Droid**. Alternatively, in F-Droid go to **Settings → Repositories → +** and scan the QR code shown on that page. Then install Filament Mail from the repository. It needs Android 9 or newer and Vulkan 1.1.

An APK built locally or taken from a workflow artifact is signed with a different key, and Android won't update it from the repository; uninstall it first.

## Building and testing locally

Build a release APK signed with the app key. Prerequisites are in Filament Mail's README:

```bash
ANDROID_KEYSTORE_PATH=~/filament-android.p12 ANDROID_KEYSTORE_PASSWORD=... \
ANDROID_KEY_ALIAS=filamentmail ANDROID_KEY_PASSWORD=... \
  android/build.sh --abi arm64-v8a --release
```

To build the repository from it, `make-repo.sh` needs fdroidserver (`pip install fdroidserver` in a virtualenv), a JDK, and the Android SDK's build-tools in `ANDROID_HOME`. Point `PAGES_URL` at an address the phone can reach, such as your computer's LAN address:

```bash
ANDROID_KEYSTORE_PATH=~/filament-android.p12 ANDROID_KEYSTORE_PASSWORD=... \
APK_DIR=android/app/build/outputs/apk/release PAGES_URL=http://192.168.1.10:8765 \
  packaging/fdroid/make-repo.sh
python3 -m http.server -d packaging/flatpak/_site 8765
```

Run `packaging/flatpak/make-repo.sh` first, with the same `PAGES_URL`, to get the landing page too. `SYNC_PREVIOUS=1` also considers the APK already published at `PAGES_URL`, as CI does.

The app's name, summary and description in F-Droid come from `metadata/dev.lorendb.filamentmail.yml`. Its icon, `metadata/dev.lorendb.filamentmail/en-US/icon.png`, is `assets/icons/filamentmail.svg` drawn at 512×512 (for example `rsvg-convert -w 512 -h 512`); redraw it when the design changes.

## f-droid.org

The official F-Droid repository is a separate option for later. F-Droid builds tagged releases on its own servers and signs them with its own key unless the build is reproducible. An app installed from that repository can't update from this one, or the other way around.
