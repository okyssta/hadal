import SwiftUI

struct RootView: View {
    @AppStorage("gatewayURL") private var storedURL = ""
    @State private var gateway: URL?
    @State private var errorText: String?

    var body: some View {
        Group {
            if let gateway {
                WebView(url: gateway) { message in
                    errorText = message
                    storedURL = ""
                    self.gateway = nil
                }
            } else {
                SetupView(initial: storedURL, errorText: errorText) { value in
                    let normalized = normalize(value)
                    guard let url = URL(string: normalized), let host = url.host, !host.isEmpty else {
                        errorText = "Enter a full gateway URL, for example https://agent.example.com"
                        return
                    }
                    storedURL = normalized
                    errorText = nil
                    gateway = url
                }
            }
        }
    }

    private func normalize(_ raw: String) -> String {
        var value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if !value.lowercased().hasPrefix("http://") && !value.lowercased().hasPrefix("https://") {
            value = "https://" + value
        }
        while value.hasSuffix("/") {
            value.removeLast()
        }
        return value
    }
}
