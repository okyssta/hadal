import SwiftUI

struct SetupView: View {
    let initial: String
    let errorText: String?
    let onConnect: (String) -> Void

    @State private var address: String

    init(initial: String, errorText: String?, onConnect: @escaping (String) -> Void) {
        self.initial = initial
        self.errorText = errorText
        self.onConnect = onConnect
        _address = State(initialValue: initial)
    }

    var body: some View {
        ZStack {
            Color(red: 0.043, green: 0.031, blue: 0.075).ignoresSafeArea()
            VStack(spacing: 18) {
                Spacer()
                Text("Hadal")
                    .font(.system(size: 46, weight: .semibold, design: .serif))
                    .foregroundColor(Color(red: 0.93, green: 0.91, blue: 0.98))
                Text("Connect to your gateway")
                    .font(.footnote)
                    .foregroundColor(Color(red: 0.61, green: 0.57, blue: 0.70))

                TextField("https://agent.example.com", text: $address)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .padding(14)
                    .background(Color.white.opacity(0.06))
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .foregroundColor(.white)
                    .padding(.top, 8)

                if let errorText {
                    Text(errorText)
                        .font(.caption)
                        .foregroundColor(Color(red: 0.94, green: 0.47, blue: 0.54))
                        .frame(maxWidth: .infinity, alignment: .leading)
                }

                Button {
                    onConnect(address)
                } label: {
                    Text("Connect")
                        .font(.headline)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 13)
                }
                .background(Color(red: 0.76, green: 0.70, blue: 1.0))
                .foregroundColor(Color(red: 0.07, green: 0.05, blue: 0.12))
                .clipShape(RoundedRectangle(cornerRadius: 12))

                Text("Use the address printed by `hadal serve`. Pairing happens inside the app. HTTP is allowed for LAN gateways; use HTTPS on the public internet.")
                    .font(.caption2)
                    .foregroundColor(Color(red: 0.48, green: 0.45, blue: 0.57))
                    .multilineTextAlignment(.center)
                    .padding(.top, 6)
                Spacer()
            }
            .padding(.horizontal, 28)
        }
    }
}
