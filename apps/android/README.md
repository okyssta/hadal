# Android client

`apps/android` is a small native Android shell around the existing Hadal web
client. It is not a second UI: the gateway serves the same app, and the shell
adds a first-run server picker, WebView hosting, file upload and system
downloads.

## What it does

- First run asks for the gateway URL (`https://agent.example.com` or a LAN
  address) and stores only that URL in Android preferences.
- Loads the gateway's web app in a full-screen WebView with JavaScript and DOM
  storage enabled, so pairing, the device token, sessions and settings behave
  exactly as in the browser.
- Back navigates WebView history before leaving the app.
- The paperclip opens Android's document picker and hands the selected file to
  the web app.
- `http`/`https` downloads go through `DownloadManager`; external links open the
  system browser.
- If the main page cannot be reached, the app returns to the server picker with
  the URL prefilled.

## Build

Prerequisites: JDK with `javac`, `zip`, `keytool`, Android SDK platform 35 and
build-tools 35.0.0, plus `qemu-user-static` when the host is arm64 (Google ships
the Linux build-tools as x86-64 binaries).

```bash
sdkmanager "platforms;android-35" "build-tools;35.0.0"
export ANDROID_SDK_ROOT=/root/android-sdk
./apps/android/build.sh
```

The script compiles resources with `aapt2`, Java with `javac`, dexes with `d8`,
aligns with `zipalign`, and signs a debug APK with a generated local keystore.
Output: `dist/hadal-android.apk` plus `.sha256`.

## Install

```bash
adb install -r dist/hadal-android.apk
```

Or copy the APK to the phone and allow installation from the file manager.
Android 8.0 (API 26) or newer is required. This is a debug-signed sideload
build, not a Play Store release.

## Verified

- Builds on the reference host with API 35 and build-tools 35.0.0.
- `aapt dump badging`: package `dev.hadal.app`, version `0.1.0`, minSdk 26,
  targetSdk 35, label `Hadal`, launcher `dev.hadal.app.MainActivity`.
- `apksigner verify`: v2 and v3 signatures valid.
- Only `android.permission.INTERNET` is requested.
- The embedded web client is the same build exercised live in the browser.

## Not verified

The APK has not been run on a device or emulator. The host has no Android
device, no KVM and no emulator image, so runtime behaviour (WebView version
differences, keyboard insets, document picker, DownloadManager) is untested.

## Limits

- It is a WebView shell, not a native Compose client. It inherits the web app's
  layout and performance.
- `usesCleartextTraffic="true"` permits LAN `http://` gateways. Use HTTPS on any
  public network; there is no certificate pinning.
- The wrapper accepts any URL the user enters. It does not verify that the
  server is Hadal before loading it.
- Blob downloads (session export, artifact download) use JavaScript object URLs
  that `DownloadManager` cannot fetch; use a browser/PWA for those.
- No push notifications, background sync, QR scanning, share target, biometric
  lock or offline cache.
- No in-app server switch after a successful connection; clear app data to
  return to the picker, or point the gateway at the same host.
- iOS has no native shell. The PWA installs on iOS, but a Swift/WKWebView app
  would require macOS and Xcode, which this host does not have.
