#!/usr/bin/env bash
set -euo pipefail

# Build Filament Mail for Android (Rust native library + APK).
# Usage:
#   android/build.sh [--abi x86_64|arm64-v8a|all] [--release] [--install] [--run] [--demo]
#
# The APK's versionCode is the number of commits in HEAD, so a build of a later
# commit installs over a build of an earlier one, and its versionName is
# Cargo.toml's version and the commit. FILAMENT_VERSION_CODE and
# FILAMENT_VERSION_NAME override them; a shallow clone must set the code.
#
# A release build is signed with the key in ANDROID_KEYSTORE_PATH (with
# ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS and ANDROID_KEY_PASSWORD), or
# with the debug key when that is unset. Cargo's output goes to
# CARGO_TARGET_DIR if set.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ANDROID_DIR="$ROOT_DIR/android"
JNI_LIBS_DIR="$ANDROID_DIR/app/src/main/jniLibs"
TARGET_DIR="$(realpath -m "${CARGO_TARGET_DIR:-$ROOT_DIR/target}")"

ABI="arm64-v8a"
PROFILE="debug"
DO_INSTALL=0
DO_RUN=0
DEMO_MODE=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --abi)
            ABI="$2"
            shift 2
            ;;
        --release)
            PROFILE="release"
            shift
            ;;
        --install)
            DO_INSTALL=1
            shift
            ;;
        --run)
            DO_INSTALL=1
            DO_RUN=1
            shift
            ;;
        --demo)
            DEMO_MODE=1
            shift
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

if [[ -z "${FILAMENT_VERSION_CODE:-}" ]]; then
    if [[ "$(git -C "$ROOT_DIR" rev-parse --is-shallow-repository)" != "false" ]]; then
        echo "Cannot count the commits for versionCode in a shallow clone: run" >&2
        echo "'git fetch --unshallow' or set FILAMENT_VERSION_CODE." >&2
        exit 1
    fi
    FILAMENT_VERSION_CODE="$(git -C "$ROOT_DIR" rev-list --count HEAD)"
fi
if [[ -z "${FILAMENT_VERSION_NAME:-}" ]]; then
    cargo_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -1)"
    FILAMENT_VERSION_NAME="$cargo_version ($(git -C "$ROOT_DIR" rev-parse --short=7 HEAD))"
fi
export FILAMENT_VERSION_CODE FILAMENT_VERSION_NAME

ANDROID_SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/.android/Sdk}}"
if [[ ! -d "$ANDROID_SDK" ]]; then
    echo "Android SDK not found at $ANDROID_SDK (set ANDROID_SDK_ROOT or ANDROID_HOME)" >&2
    exit 1
fi

NDK_DIR="${ANDROID_NDK_HOME:-}"
if [[ -z "$NDK_DIR" || ! -d "$NDK_DIR" ]]; then
    NDK_DIR="$(find "$ANDROID_SDK/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
fi
if [[ -z "$NDK_DIR" || ! -d "$NDK_DIR" ]]; then
    echo "Android NDK not found under $ANDROID_SDK/ndk" >&2
    exit 1
fi

NDK_BIN="$NDK_DIR/toolchains/llvm/prebuilt/linux-x86_64/bin"
API_LEVEL=28

build_abi() {
    local abi="$1"
    local target=""
    local clang_prefix=""
    local target_env=""
    local target_upper=""

    case "$abi" in
        arm64-v8a)
            target="aarch64-linux-android"
            clang_prefix="aarch64-linux-android${API_LEVEL}"
            target_env="aarch64_linux_android"
            target_upper="AARCH64_LINUX_ANDROID"
            ;;
        x86_64)
            target="x86_64-linux-android"
            clang_prefix="x86_64-linux-android${API_LEVEL}"
            target_env="x86_64_linux_android"
            target_upper="X86_64_LINUX_ANDROID"
            ;;
        *)
            echo "Unsupported ABI: $abi (expected arm64-v8a, x86_64, or all)" >&2
            exit 1
            ;;
    esac

    echo "==> Building libfilament_mail.so for $abi ($target, $PROFILE)..."
    local cargo_args=(build -p filament-mail --lib --target "$target")
    if [[ "$PROFILE" == "release" ]]; then
        cargo_args+=(--release)
    fi

    env \
        "CC_${target_env}=$NDK_BIN/${clang_prefix}-clang" \
        "CXX_${target_env}=$NDK_BIN/${clang_prefix}-clang++" \
        "AR_${target_env}=$NDK_BIN/llvm-ar" \
        "CARGO_TARGET_${target_upper}_LINKER=$NDK_BIN/${clang_prefix}-clang" \
        cargo "${cargo_args[@]}" --manifest-path "$ROOT_DIR/Cargo.toml"

    mkdir -p "$JNI_LIBS_DIR/$abi"
    cp "$TARGET_DIR/$target/$PROFILE/libfilament_mail.so" "$JNI_LIBS_DIR/$abi/libfilament_mail.so"
    if [[ "$PROFILE" == "release" ]]; then
        # The symbol table is a third of the library; the loader and JNI need
        # only the dynamic symbols. (Gradle's own strip removes debug info only.)
        "$NDK_BIN/llvm-strip" --strip-unneeded "$JNI_LIBS_DIR/$abi/libfilament_mail.so"
    fi
}

rm -rf "$JNI_LIBS_DIR"
if [[ "$ABI" == "all" ]]; then
    build_abi "arm64-v8a"
    build_abi "x86_64"
else
    build_abi "$ABI"
fi

# Ensure local.properties points to the detected SDK.
printf 'sdk.dir=%s\n' "$ANDROID_SDK" > "$ANDROID_DIR/local.properties"

GRADLE_TASK="assembleDebug"
APK_PATH="$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"
if [[ "$PROFILE" == "release" ]]; then
    GRADLE_TASK="assembleRelease"
    APK_PATH="$ANDROID_DIR/app/build/outputs/apk/release/app-release.apk"
fi

echo "==> Running Gradle :app:$GRADLE_TASK for $FILAMENT_VERSION_NAME (versionCode $FILAMENT_VERSION_CODE)..."
(
    cd "$ANDROID_DIR"
    export ANDROID_HOME="$ANDROID_SDK"
    export ANDROID_SDK_ROOT="$ANDROID_SDK"
    if [[ -x "./gradlew" ]]; then
        ./gradlew ":app:$GRADLE_TASK"
    else
        GRADLE_BIN="$(find "$HOME/.gradle/wrapper/dists" -name gradle -type f 2>/dev/null | sort -V | tail -n 1 || true)"
        if [[ -z "$GRADLE_BIN" ]]; then
            GRADLE_BIN="$(command -v gradle)"
        fi
        "$GRADLE_BIN" ":app:$GRADLE_TASK"
    fi
)

echo "==> Built APK: $APK_PATH"

if [[ "$DO_INSTALL" -eq 1 ]]; then
    echo "==> Installing APK via adb..."
    adb install -r "$APK_PATH"
fi

if [[ "$DO_RUN" -eq 1 ]]; then
    echo "==> Launching Filament Mail..."
    if [[ "$DEMO_MODE" -eq 1 ]]; then
        adb shell am start -n dev.lorendb.filamentmail/.MainActivity --ez demo true
    else
        adb shell am start -n dev.lorendb.filamentmail/.MainActivity
    fi
fi
