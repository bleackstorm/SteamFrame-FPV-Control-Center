#!/usr/bin/env bash
# Compile le cœur Rust (fpv-android-ffi -> arm64-v8a) et l'APK Android pour Galaxy Tab S8 Ultra.
# Usage :
#   ./scripts/build_android.sh            # Build debug APK
#   ./scripts/build_android.sh --release  # Build release APK
#   ./scripts/build_android.sh --install  # Build debug + adb install -r sur la tablette

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

BUILD_TYPE="debug"
DO_INSTALL=0
for arg in "$@"; do
  case "$arg" in
    --release) BUILD_TYPE="release" ;;
    --install) DO_INSTALL=1 ;;
    *) echo "Option inconnue : $arg"; exit 1 ;;
  esac
done

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  ANDROID_NDK_HOME="$(ls -d "${ANDROID_HOME}/ndk/"* 2>/dev/null | sort -V | tail -n 1 || true)"
  export ANDROID_NDK_HOME
fi

if [ ! -d "${ANDROID_NDK_HOME:-}" ]; then
  echo "ERREUR : Android NDK introuvable dans ${ANDROID_HOME}/ndk/"
  echo "Installez-le avec : android sdk install ndk/29.0.14206865"
  exit 1
fi

echo "=== [1/3] Compilation Rust ARM64 (fpv-android-ffi) avec cargo-ndk ==="
echo "  ANDROID_HOME     = ${ANDROID_HOME}"
echo "  ANDROID_NDK_HOME = ${ANDROID_NDK_HOME}"

JNI_OUT="${REPO_ROOT}/android/app/src/main/jniLibs"
mkdir -p "${JNI_OUT}"

(
  cd "${REPO_ROOT}"
  cargo ndk -t arm64-v8a --platform 31 -o "${JNI_OUT}" build -p fpv-android-ffi --release
)

echo "=== [2/3] Compilation APK Android (${BUILD_TYPE}) ==="
GRADLE_TASK="assembleDebug"
APK_PATH="${REPO_ROOT}/android/app/build/outputs/apk/debug/app-debug.apk"
if [ "${BUILD_TYPE}" = "release" ]; then
  GRADLE_TASK="assembleRelease"
  APK_PATH="${REPO_ROOT}/android/app/build/outputs/apk/release/app-release-unsigned.apk"
fi

(
  cd "${REPO_ROOT}/android"
  ./gradlew "${GRADLE_TASK}"
)

echo "[+] APK généré : ${APK_PATH}"

if [ "${DO_INSTALL}" -eq 1 ]; then
  echo "=== [3/3] Installation sur la Galaxy Tab S8 Ultra via ADB ==="
  ADB="${ANDROID_HOME}/platform-tools/adb"
  "${ADB}" install -r "${APK_PATH}"
  "${ADB}" shell am start -n com.steamframe.fpv/.MainActivity
  echo "[+] Application installée et lancée sur la tablette !"
fi
