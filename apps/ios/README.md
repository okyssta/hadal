# iOS client

`apps/ios` is a SwiftUI WKWebView shell around the gateway's web client, the
same pattern as the Android shell. It is **source-only**: this host runs Linux
and has no macOS, Xcode or iOS SDK, so it has never been compiled or run.

## Build

On a Mac with Xcode 15+:

```bash
brew install xcodegen
cd apps/ios
xcodegen generate
open Hadal.xcodeproj
```

Select a simulator or a signing team and run. The project targets iOS 16+.

## What it does

- First run asks for the gateway URL and stores it in `UserDefaults`.
- Loads the gateway web app in a `WKWebView` with JavaScript and persistent
  website data, so pairing and the device token behave like Safari.
- External links open in the system browser; same-host links stay in the app.
- Swipe-back and the WebView history work.
- The web file input opens `UIDocumentPickerViewController` and returns selected
  files to the page.
- A failed main-frame load returns to the setup screen with the URL cleared.
- `NSAppTransportSecurity` allows HTTP for LAN gateways; use HTTPS publicly.

## Not verified

No Swift file has been compiled. There is no macOS/Xcode on the reference host.
Expect to fix small SwiftUI or WebKit API details on first build. There is no
app icon, launch storyboard, push notification registration, share extension or
background mode.

## Limits

- WebView shell, not a native SwiftUI chat client.
- No blob download bridge; use Safari/PWA for session export and artifact
  downloads if the WebView cannot handle them.
- No in-app server switch after a successful connection; delete the app or add a
  settings screen.
- No biometric lock, certificate pinning or per-app VPN.
- The wrapper accepts any URL the user enters.
