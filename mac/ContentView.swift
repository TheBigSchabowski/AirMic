// Das Fenster: Zustand, Schalter, Kopplung.

import ServiceManagement
import SwiftUI

extension Sender {
    var title: String {
        switch link {
        case .off: "Ausgeschaltet"
        case .unpaired: "Noch kein PC gekoppelt"
        case .searching: "Sucht den PC"
        case .standby: "In Bereitschaft"
        case .connected: muted ? "Stummgeschaltet" : recording ? "Mikrofon an" : "Bereit, Mikrofon aus"
        }
    }

    var detail: String {
        let pc = pcName ?? "PC"
        switch link {
        case .off: return "Dieser Mac ist kein Mikrofon."
        case .unpaired: return "Klicke in AirMic am PC auf „Koppeln“, dann „Code kopieren“, und füge ihn hier ein."
        case .searching: return "\(pc) ist gerade nicht erreichbar."
        case .standby: return "An \(pc) ist gerade ein anderes Gerät dran. Fällt es aus, übernimmt dieser Mac."
        case .connected:
            guard recording else {
                return muted ? "Verbunden mit \(pc)" : "Nimmt auf, sobald an \(pc) ein Programm zuhört."
            }
            return latency.map { "\(pc) · etwa \(Int($0.rounded())) ms" } ?? pc
        }
    }

    var symbol: String {
        switch link {
        case .connected: muted ? "mic.slash.fill" : recording ? "mic.fill" : "mic"
        case .standby, .searching: "mic"
        case .off, .unpaired: "mic.slash"
        }
    }
}

struct ContentView: View {
    @ObservedObject var sender: Sender
    @State private var code = ""
    @State private var wrongCode = false
    @State private var autostart = SMAppService.mainApp.status == .enabled
    @State private var confirmUnpair = false

    var body: some View {
        VStack(spacing: 18) {
            VStack(spacing: 10) {
                Image(systemName: sender.symbol)
                    .font(.system(size: 34))
                    .foregroundStyle(sender.recording ? .white : .secondary)
                    .frame(width: 84, height: 84)
                    .background(Circle().fill(sender.recording ? Color.airMic : Color.secondary.opacity(0.15)))
                    .accessibilityHidden(true)
                Text(sender.title).font(.title2.bold())
                Text(sender.detail).foregroundStyle(.secondary).monospacedDigit()
                    .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
                if sender.link == .connected {
                    ProgressView(value: Double(min(sender.level, 1))).tint(.airMic)
                        .accessibilityLabel("Pegel")
                }
                if sender.link == .standby {
                    Button("Jetzt übernehmen") { sender.takeOverNow() }
                }
            }
            if let problem = sender.problem { Text(problem).foregroundStyle(.red).multilineTextAlignment(.center) }
            if sender.microphoneDenied {
                VStack(spacing: 6) {
                    Text("AirMic darf das Mikrofon nicht benutzen.").foregroundStyle(.red)
                    Button("Systemeinstellungen öffnen") {
                        NSWorkspace.shared.open(URL(
                            string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")!)
                    }
                }
            }
            if sender.link == .unpaired { pairing } else { switches }
        }
        .padding(24)
        .frame(width: 360)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            autostart = SMAppService.mainApp.status == .enabled
            if sender.enabled, sender.link != .unpaired { sender.askForMicrophone() }
        }
    }

    private var pairing: some View {
        VStack(spacing: 10) {
            TextField("airmic://pair?…", text: $code).textFieldStyle(.roundedBorder).onSubmit(pair)
            if wrongCode { Text("Das ist kein AirMic-Code.").foregroundStyle(.red) }
            Button("Koppeln", action: pair).buttonStyle(.borderedProminent).tint(.airMic).disabled(code.isEmpty)
        }
    }

    private func pair() {
        wrongCode = !sender.pair(code)
        if !wrongCode { code = "" }
    }

    private var switches: some View {
        VStack(spacing: 12) {
            row("Eingeschaltet", Binding(get: { sender.enabled }, set: sender.setEnabled))
            row("Stumm", Binding(get: { sender.muted }, set: sender.setMuted)).disabled(!sender.enabled)
            row("Beim Anmelden starten", Binding(get: { autostart }, set: setAutostart))
            Button("Kopplung aufheben …") { confirmUnpair = true }
                .buttonStyle(.link)
                .confirmationDialog("Kopplung mit \(sender.pcName ?? "dem PC") aufheben?", isPresented: $confirmUnpair) {
                    Button("Aufheben", role: .destructive) { sender.unpair() }
                }
        }
    }

    private func row(_ title: String, _ value: Binding<Bool>) -> some View {
        Toggle(isOn: value) { Text(title).frame(maxWidth: .infinity, alignment: .leading) }
            .toggleStyle(.switch).tint(.airMic)
    }

    private func setAutostart(_ wanted: Bool) {
        do {
            if wanted { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
        } catch {
            NSLog("AirMic: Autostart nicht geändert: \(error)")
        }
        autostart = SMAppService.mainApp.status == .enabled
        // macOS verlangt nach früherem Ausschalten die Zustimmung in den Systemeinstellungen.
        if wanted, !autostart { SMAppService.openSystemSettingsLoginItems() }
    }
}

extension Color {
    static let airMic = Color(red: 0x1e / 255, green: 0x7f / 255, blue: 0x55 / 255)
}
