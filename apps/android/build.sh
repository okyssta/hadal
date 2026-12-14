#!/usr/bin/env bash
# Build the Hadal Android APK without Gradle.
#
# Requires: Android SDK platform 35 + build-tools 35.0.0, a JDK with javac,
# zip, and keytool. Set ANDROID_SDK_ROOT if the SDK is not /root/android-sdk.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
SDK="${ANDROID_SDK_ROOT:-/root/android-sdk}"
BUILD_TOOLS="$SDK/build-tools/35.0.0"
PLATFORM="$SDK/platforms/android-35/android.jar"
OUT="$HERE/build"
DIST="$(cd "$HERE/../.." && pwd)/dist"
QEMU="${QEMU_X86_64:-/tmp/qemu/usr/bin/qemu-x86_64-static}"

# Google ships Linux build-tools as x86-64 binaries. On an arm64 host, run
# them through qemu-user-static when it is available.
run_tool() {
  if [ -x "$QEMU" ] && file -b "$1" 2>/dev/null | grep -q 'x86-64'; then
    "$QEMU" "$@"
  else
    "$@"
  fi
}

for tool in "$BUILD_TOOLS/aapt2" "$BUILD_TOOLS/d8" "$BUILD_TOOLS/zipalign" "$BUILD_TOOLS/apksigner" "$PLATFORM"; do
  if [ ! -e "$tool" ]; then
    echo "missing $tool" >&2
    echo "install: sdkmanager 'platforms;android-35' 'build-tools;35.0.0'" >&2
    exit 1
  fi
done

rm -rf "$OUT"
mkdir -p "$OUT/gen" "$OUT/classes" "$OUT/dex" "$DIST"

run_tool "$BUILD_TOOLS/aapt2" compile --dir "$HERE/res" -o "$OUT/res.zip"
run_tool "$BUILD_TOOLS/aapt2" link \
  -o "$OUT/unsigned.apk" \
  -I "$PLATFORM" \
  --manifest "$HERE/AndroidManifest.xml" \
  --java "$OUT/gen" \
  --min-sdk-version 26 \
  --target-sdk-version 35 \
  --auto-add-overlay \
  "$OUT/res.zip"

javac -source 17 -target 17 -encoding UTF-8 \
  -classpath "$PLATFORM" \
  -d "$OUT/classes" \
  "$HERE/java/dev/hadal/app/MainActivity.java" \
  "$OUT/gen/dev/hadal/app/R.java" 2>&1 | grep -v 'bootstrap class path' || true

( cd "$OUT/classes" && jar cf "$OUT/classes.jar" . )
"$BUILD_TOOLS/d8" --min-api 26 --lib "$PLATFORM" --output "$OUT/dex" "$OUT/classes.jar"
( cd "$OUT/dex" && zip -q -u "$OUT/unsigned.apk" classes.dex )

run_tool "$BUILD_TOOLS/zipalign" -f 4 "$OUT/unsigned.apk" "$OUT/aligned.apk"
KEYSTORE="$OUT/debug.keystore"
if [ ! -f "$KEYSTORE" ]; then
  keytool -genkeypair -keystore "$KEYSTORE" -alias androiddebugkey \
    -storepass android -keypass android -keyalg RSA -keysize 2048 \
    -validity 10000 -dname "CN=Android Debug,O=Android,C=US" >/dev/null 2>&1
fi

"$BUILD_TOOLS/apksigner" sign \
  --ks "$KEYSTORE" --ks-pass pass:android --key-pass pass:android \
  --out "$DIST/hadal-android.apk" "$OUT/aligned.apk"
"$BUILD_TOOLS/apksigner" verify --verbose "$DIST/hadal-android.apk" | head -5
run_tool "$BUILD_TOOLS/aapt" dump badging "$DIST/hadal-android.apk" | head -3

( cd "$DIST" && sha256sum hadal-android.apk > hadal-android.apk.sha256 )
ls -lh "$DIST/hadal-android.apk"
