// Gegenstück zu `linux/src/protocol.rs`, beschrieben in `docs/PROTOKOLL.md`.

import CryptoKit
import Foundation

enum Wire {
    static let version = 1
    static let rate = 48_000.0
    /// Samples je Paket: 5 ms Mono.
    static let frame = 240
    static let service = "_airmic._tcp"

    static func encode(_ bytes: Data) -> String {
        bytes.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func decode(_ text: String) -> Data? {
        let plain = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        return Data(base64Encoded: plain + String(repeating: "=", count: (4 - plain.count % 4) % 4))
    }

    static func sha256(_ bytes: Data) -> String { encode(Data(SHA256.hash(data: bytes))) }
}

/// Alle Nachrichten vom PC in einem: Welche Felder gesetzt sind, bestimmt `type`.
struct FromPc: Decodable {
    let type: String
    var name: String?
    var udp_port: UInt16?
    var session: UInt32?
    var key: String?
    var secret: String?
    var listen: Bool?
    var active: Bool?
    var code: String?
    var t: Int64?
    var latency_ms: Double?
    var muted: Bool?
}

/// Inhalt des Kopplungscodes: `airmic://pair?v=1&fp=…&t=…&p=…&h=…&n=…`
struct PairingCode {
    let pc: Pc
    let token: String

    init?(_ text: String) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URLComponents(string: text), url.scheme == "airmic", url.host == "pair" else { return nil }
        let field = { (name: String) in url.queryItems?.first { $0.name == name }?.value }
        guard field("v") == "1", let print = field("fp"), Wire.decode(print)?.count == 32,
              let token = field("t"), let port = field("p").flatMap(UInt16.init), port > 0
        else { return nil }
        let hosts = (field("h") ?? "").split(separator: ",").map(String.init)
        pc = Pc(fingerprint: print, name: field("n") ?? "PC", port: port, hosts: hosts)
        self.token = token
    }
}

/// Verschlüsselt die Audiopakete einer Sitzung.
struct PacketSealer {
    let session: UInt32
    let key: SymmetricKey

    /// `seq` darf sich innerhalb einer Sitzung nie wiederholen.
    func seal(_ seq: UInt64, _ samples: [Int16]) throws -> Data {
        var header = Data([UInt8(ascii: "A"), UInt8(ascii: "M"), UInt8(Wire.version), 1])
        withUnsafeBytes(of: session.bigEndian) { header.append(contentsOf: $0) }
        withUnsafeBytes(of: seq.bigEndian) { header.append(contentsOf: $0) }
        let nonce = try AES.GCM.Nonce(data: Data(count: 4) + header.suffix(8))
        let plain = samples.map(\.littleEndian).withUnsafeBytes { Data($0) }
        let box = try AES.GCM.seal(plain, using: key, nonce: nonce, authenticating: header)
        return header + box.ciphertext + box.tag
    }
}
