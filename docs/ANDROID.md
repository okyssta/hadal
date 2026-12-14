# Android

The Android client lives in [`apps/android`](../apps/android). It is a WebView
shell around the gateway's web app: server picker, WebView, file chooser,
downloads and back navigation. The agent, sessions and storage stay on the
gateway.

Build it with the Android SDK (platform 35, build-tools 35.0.0):

```bash
export ANDROID_SDK_ROOT=/root/android-sdk
./apps/android/build.sh
adb install -r dist/hadal-android.apk
```

Details, verification and limits: [`apps/android/README.md`](../apps/android/README.md).

The APK is debug-signed and sideload-only. It has not been run on a device or
emulator on this host. iOS has no native shell; install the PWA instead.
