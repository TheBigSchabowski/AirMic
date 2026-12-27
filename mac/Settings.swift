// Was zwischen zwei Starts erhalten bleibt.

import Foundation

struct Pc: Codable, Equatable {
    var fingerprint: String
    var name: String
    var port: UInt16
    var hosts: [String]

    /// Kennung im mDNS-Eintrag. Nur ein Hinweis, echt ist der PC erst nach der Zertifikatsprüfung.
    var id: String { String(fingerprint.prefix(16)) }
}

struct Settings: Codable {
    var deviceId = UUID().uuidString.lowercased()
    var enabled = true
    var pc: Pc?
    /// Einmal-Code, bis die Kopplung geklappt hat. Danach gilt `secret`.
    var pairToken: String?
    var secret: String?

    private static var file: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("AirMic/config.json")
    }

    static func load() -> Settings {
        guard let data = try? Data(contentsOf: file),
              let settings = try? JSONDecoder().decode(Settings.self, from: data) else { return Settings() }
        return settings
    }

    /// Nur für den eigenen Benutzer lesbar, denn darin steht das Geheimnis der Kopplung.
    func save() {
        let file = Self.file
        let folder = file.deletingLastPathComponent()
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        do {
            try FileManager.default.createDirectory(
                at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try encoder.encode(self).write(to: file, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
        } catch {
            NSLog("AirMic: Einstellungen nicht gespeichert: \(error)")
        }
    }

    mutating func forgetPc() {
        pc = nil
        pairToken = nil
        secret = nil
    }
}
