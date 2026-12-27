// Steuerkanal (TLS) und Audioweg (UDP) zum PC.

import CryptoKit
import Foundation
import Network

/// Ein Verbindungsversuch und, wenn er klappt, die Verbindung. Läuft ganz auf der Hauptwarteschlange.
final class PcConnection {
    enum Event {
        case message(FromPc)
        case closed
    }

    private let connection: NWConnection
    private let onEvent: (PcConnection, Event) -> Void
    private var pending = Data()
    private var closed = false

    init(to endpoint: NWEndpoint, fingerprint: String, hello: [String: Any],
         onEvent: @escaping (PcConnection, Event) -> Void) {
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        // Vertraut genau einem Zertifikat: dem aus dem Kopplungscode. Aussteller und Name spielen keine Rolle.
        sec_protocol_options_set_verify_block(tls.securityProtocolOptions, { _, trust, done in
            let chain = SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue())
            let own = (chain as? [SecCertificate])?.first
            done(own.map { Wire.sha256(SecCertificateCopyData($0) as Data) == fingerprint } ?? false)
        }, .main)
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        tcp.connectionTimeout = 3
        connection = NWConnection(to: endpoint, using: NWParameters(tls: tls, tcp: tcp))
        self.onEvent = onEvent
        connection.stateUpdateHandler = { [weak self] state in
            switch state {
            case .ready:
                self?.send(hello)
                self?.receive()
            // „waiting“ hieße, auf bessere Zeiten zu warten. Der nächste Versuch kommt ohnehin.
            case .failed, .waiting: self?.close()
            default: break
            }
        }
        connection.start(queue: .main)
    }

    /// Adresse der Gegenstelle, auch wenn per mDNS verbunden wurde.
    var remote: (host: NWEndpoint.Host, port: UInt16)? {
        guard case .hostPort(let host, let port)? = connection.currentPath?.remoteEndpoint else { return nil }
        return (host, port.rawValue)
    }

    func send(_ message: [String: Any], then: (() -> Void)? = nil) {
        guard var line = try? JSONSerialization.data(withJSONObject: message) else { return }
        line.append(UInt8(ascii: "\n"))
        connection.send(content: line, completion: .contentProcessed { _ in then?() })
    }

    /// Meldet `closed` höchstens einmal, danach kommt nichts mehr.
    func close() {
        guard !closed else { return }
        closed = true
        connection.cancel()
        onEvent(self, .closed)
    }

    private func receive() {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4096) { [weak self] data, _, end, error in
            guard let self, !self.closed else { return }
            self.pending.append(data ?? Data())
            while let newline = self.pending.firstIndex(of: UInt8(ascii: "\n")) {
                let line = self.pending[..<newline]
                self.pending = Data(self.pending[(newline + 1)...])
                guard let message = try? JSONDecoder().decode(FromPc.self, from: line) else { return self.close() }
                self.onEvent(self, .message(message))
                if self.closed { return }
            }
            if end || error != nil || self.pending.count > 8192 { self.close() } else { self.receive() }
        }
    }
}

/// Verschlüsselter Audioweg einer Sitzung. `send` nur vom Audio-Thread aufrufen.
final class AudioChannel {
    private let connection: NWConnection
    private let sealer: PacketSealer
    private var seq: UInt64 = 0

    init(host: NWEndpoint.Host, port: UInt16, session: UInt32, key: Data) {
        let parameters = NWParameters.udp
        parameters.serviceClass = .interactiveVoice
        connection = NWConnection(host: host, port: NWEndpoint.Port(rawValue: port) ?? .any, using: parameters)
        connection.start(queue: DispatchQueue(label: "airmic.udp", qos: .userInteractive))
        sealer = PacketSealer(session: session, key: SymmetricKey(data: key))
    }

    /// Verluste sind eingeplant, Fehler meldet der Steuerkanal.
    func send(_ samples: [Int16]) {
        guard let packet = try? sealer.seal(seq, samples) else { return }
        seq += 1
        connection.send(content: packet, completion: .idempotent)
    }

    func close() { connection.cancel() }
}
