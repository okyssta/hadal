# iOS

The iOS shell lives in [`apps/ios`](../apps/ios). It is a SwiftUI WKWebView
wrapper with a server picker, WebView, file picker and failure fallback.

It is **source-only and unbuilt**: this host has no macOS, Xcode or iOS SDK.
Build it on a Mac:

```bash
brew install xcodegen
cd apps/ios && xcodegen generate && open Hadal.xcodeproj
```

Details and limits: [`apps/ios/README.md`](../apps/ios/README.md).

For a working Apple client today, install the PWA from Safari.
