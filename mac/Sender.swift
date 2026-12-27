// Hält die Verbindung zum PC und entscheidet, wann das Mikrofon offen ist. Alles auf dem Hauptthread.

import AVFoundation
import AppKit
import IOKit.ps
import Network

final class Sender: ObservableObject {
    enum Link { case off, unpaired, searching, standby, connected }

    @Published private(set) var link = Link.off
    @Published private(set) var pcName: String?
    @Published private(set) var muted = false
    /// Ein Programm am PC hört zu.
    @Published private(set) var listening = false
    @Published private(set) var latency: Double?
    @Published private(set) var level: Float = 0
    @Published private(set) var problem: String?
    @Published private(set) var microphoneDenied = false
    /// Vor der Freigabe geöffnet, lieferte das Mikrofon nur Stille.
    private var microphoneAllowed = false

    var recording: Bool { link == .connected && listening && !muted && microphoneAllowed }
    var enabled: Bool { settings.enabled }

    /// Abstand der Nachfragen, solange ein anderes Gerät dran ist.
    private static let standbyPause = 4.0
    private static let timeout = 7.0

    private var settings = Settings.load()
    private let recorder = Recorder()
    private var browser: NWBrowser?
    private var found: NWEndpoint?
    private var connection: PcConnection?
    private var channel: AudioChannel?
    private var waiting: [NWEndpoint] = []
    private var retry: Timer?
    private var pause = 1.0
    private var takeOver = false
    private var lastSeen = Date.distantPast
    private var roundTrip: Int64 = 0
    private var ticks: Timer?
    private var meter: Timer?
    private var activity: (token: NSObjectProtocol, awake: Bool)?

    init() {
        recorder.onProblem = { [weak self] in self?.problem = $0 }
        ticks = Self.timer(every: 2) { [weak self] in self?.tick() }
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification, object: nil, queue: .main
        ) { [weak self] _ in
            // Nicht auf den Timeout warten: Über den Schlaf hinweg hält keine Verbindung.
            self?.restart()
        }
        restart()
    }

    // MARK: Bedienung

    func setEnabled(_ value: Bool) {
        settings.enabled = value
        settings.save()
        problem = nil
        restart()
    }

    func setMuted(_ value: Bool) {
        muted = value
        connection?.send(["type": "muted", "muted": value])
        update()
    }

    /// Verdrängt das Gerät, das gerade Mikrofon ist.
    func takeOverNow() {
        takeOver = true
        restart()
    }

    /// Liefert falsch, wenn der Text kein Kopplungscode ist.
    func pair(_ text: String) -> Bool {
        guard let code = PairingCode(text) else { return false }
        settings.forgetPc()
        settings.pc = code.pc
        settings.pairToken = code.token
        settings.enabled = true
        settings.save()
        problem = nil
        restart()
        return true
    }

    func unpair() {
        settings.forgetPc()
        settings.save()
        restart()
    }

    /// Meldet sich beim PC ab und ruft `done`, spätestens nach einer halben Sekunde.
    func quit(_ done: @escaping () -> Void) {
        recorder.record(to: nil)
        guard link == .connected, let connection else { return done() }
        var finished = false
        let finish = {
            if !finished { done() }
            finished = true
        }
        connection.send(["type": "bye"], then: finish)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: finish)
    }

    func askForMicrophone() {
        let status = AVCaptureDevice.authorizationStatus(for: .audio)
        microphoneAllowed = status == .authorized
        microphoneDenied = status == .denied || status == .restricted
        if status == .notDetermined {
            AVCaptureDevice.requestAccess(for: .audio) { granted in
                DispatchQueue.main.async {
                    self.microphoneAllowed = granted
                    self.microphoneDenied = !granted
                    self.update()
                }
            }
        }
        update()
    }

    // MARK: Verbinden

    /// Fängt von vorne an, passend zu Schalter und Kopplung.
    private func restart() {
        drop(sayBye: true)
        browser?.cancel()
        browser = nil
        found = nil
        pause = 1
        pcName = settings.pc?.name
        if settings.enabled, let pc = settings.pc {
            link = .searching
            askForMicrophone()
            search(for: pc)
            attempt()
        } else {
            link = settings.pc == nil ? .unpaired : .off
        }
        update()
    }

    private func search(for pc: Pc) {
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: Wire.service, domain: nil), using: .tcp)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            guard let self else { return }
            let match = results.first { result in
                if case .bonjour(let text) = result.metadata { return text["id"] == pc.id }
                return false
            }
            let isNew = match != nil && match?.endpoint != self.found
            self.found = match?.endpoint
            if isNew, self.link == .searching, self.connection == nil { self.attempt() }
        }
        browser.start(queue: .main)
        self.browser = browser
    }

    /// Probiert der Reihe nach alle bekannten Adressen, die per mDNS gefundene zuerst.
    private func attempt() {
        retry?.invalidate()
        guard connection == nil, let pc = settings.pc else { return }
        waiting = (found.map { [$0] } ?? []) + pc.hosts.compactMap { host in
            NWEndpoint.Port(rawValue: pc.port).map { .hostPort(host: NWEndpoint.Host(host), port: $0) }
        }
        next(pc)
    }

    private func next(_ pc: Pc) {
        guard !waiting.isEmpty else {
            link = .searching
            return again(after: pause)
        }
        var hello: [String: Any] = [
            "type": "hello", "proto": Wire.version, "device_id": settings.deviceId,
            "name": Host.current().localizedName ?? "Mac", "muted": muted,
        ]
        if let token = settings.pairToken {
            hello["pair_token"] = token
        } else {
            hello["secret"] = settings.secret ?? ""
            hello["standby"] = !takeOver
        }
        lastSeen = Date()
        connection = PcConnection(to: waiting.removeFirst(), fingerprint: pc.fingerprint, hello: hello) {
            [weak self] source, event in
            // Eine schon ersetzte Verbindung hat nichts mehr zu melden.
            guard let self, source === self.connection else { return }
            switch event {
            case .message(let message): self.handle(message)
            case .closed:
                let wasConnected = self.link == .connected
                self.drop(sayBye: false)
                if wasConnected {
                    self.link = .searching
                    self.pause = 1
                    self.again(after: 0.5)
                } else {
                    self.next(pc)
                }
                self.update()
            }
        }
    }

    private func again(after seconds: Double) {
        // Ist der PC nicht da, werden die Abstände länger. Taucht er per mDNS auf, geht es sofort weiter.
        if link == .searching { pause = min(pause * 2, 30) }
        retry?.invalidate()
        retry = Self.timer(every: seconds, repeats: false) { [weak self] in self?.attempt() }
    }

    private func drop(sayBye: Bool) {
        retry?.invalidate()
        recorder.record(to: nil)
        channel?.close()
        channel = nil
        listening = false
        latency = nil
        let old = connection
        connection = nil
        if sayBye, link == .connected, let old {
            old.send(["type": "bye"]) { old.close() }
        } else {
            old?.close()
        }
    }

    // MARK: Nachrichten

    private func handle(_ message: FromPc) {
        lastSeen = Date()
        switch message.type {
        case "welcome": welcome(message)
        case "error", "bye": refused(message.code ?? "")
        case "listen": listening = message.active ?? true
        case "set_muted": muted = message.muted ?? muted
        case "pong":
            roundTrip = Self.clock() - (message.t ?? Self.clock())
            latency = message.latency_ms
        default: break // Neuere PCs dürfen mehr sagen.
        }
        update()
    }

    private func welcome(_ message: FromPc) {
        guard let connection, let remote = connection.remote, let port = message.udp_port,
              let session = message.session, let key = message.key.flatMap(Wire.decode), key.count == 32
        else {
            self.connection?.close()
            return
        }
        channel = AudioChannel(host: remote.host, port: port, session: session, key: key)
        if let secret = message.secret {
            settings.secret = secret
            settings.pairToken = nil
        }
        // Beim nächsten Mal zuerst hier versuchen.
        if var pc = settings.pc {
            let address = String("\(remote.host)".prefix { $0 != "%" })
            pc.name = message.name ?? pc.name
            pc.port = remote.port
            pc.hosts = Array(([address] + pc.hosts.filter { $0 != address }).prefix(4))
            settings.pc = pc
            pcName = pc.name
        }
        settings.save()
        problem = nil
        takeOver = false
        listening = message.listen ?? true
        link = .connected
        ping()
    }

    private func refused(_ code: String) {
        drop(sayBye: false)
        switch code {
        // Ein anderes Gerät ist dran: warten, bis der Platz frei wird.
        case "busy", "replaced":
            link = .standby
            again(after: Self.standbyPause)
        case "unpaired", "pairing_invalid":
            problem = code == "unpaired"
                ? "Der PC kennt diesen Mac nicht mehr. Bitte neu koppeln."
                : "Der Kopplungscode ist abgelaufen. Bitte am PC einen neuen holen."
            settings.forgetPc()
            settings.save()
            restart()
        case "version":
            problem = "Mac- und PC-Programm passen nicht zusammen. Bitte beide aktualisieren."
            settings.enabled = false
            settings.save()
            restart()
        default:
            link = .searching
            again(after: pause)
        }
    }

    private static func clock() -> Int64 { Int64(DispatchTime.now().uptimeNanoseconds / 1000) }

    private func ping() {
        connection?.send(["type": "ping", "t": Self.clock(), "rtt_us": max(0, min(roundTrip, 2_000_000))])
    }

    private func tick() {
        if connection != nil, Date().timeIntervalSince(lastSeen) > Self.timeout {
            connection?.close()
        } else if link == .connected {
            ping()
        }
        update()
    }

    // MARK: Folgen des Zustands

    /// Die eine Stelle, die entscheidet, ob das Mikrofon offen ist und der Mac wach bleibt.
    private func update() {
        recorder.record(to: recording ? channel : nil)
        if recording, meter == nil {
            meter = Self.timer(every: 0.08) { [weak self] in
                guard let self else { return }
                self.level = max(self.recorder.takePeak(), self.level * 0.8)
            }
        } else if !recording {
            meter?.invalidate()
            meter = nil
            if level != 0 { level = 0 }
        }

        // Ohne Aktivität drosselt macOS die Timer, und der PC hielte die Verbindung für tot. Wach bleibt
        // der Mac bei einer Aufnahme und am Netzteil auch, solange er das Mikrofon des PCs ist.
        let awake = recording || (link == .connected && Self.onMains())
        let wanted = settings.enabled && settings.pc != nil ? awake : nil
        if activity?.awake != wanted {
            if let activity { ProcessInfo.processInfo.endActivity(activity.token) }
            activity = wanted.map { awake in
                let options: ProcessInfo.ActivityOptions = awake ? .userInitiated : .userInitiatedAllowingIdleSystemSleep
                return (ProcessInfo.processInfo.beginActivity(options: options, reason: "Mikrofon für den PC"), awake)
            }
        }
    }

    /// Läuft auch bei offenem Menü weiter. Sonst blieben die Lebenszeichen aus und der PC legte auf.
    private static func timer(every seconds: Double, repeats: Bool = true, _ action: @escaping () -> Void) -> Timer {
        let timer = Timer(timeInterval: seconds, repeats: repeats) { _ in action() }
        RunLoop.main.add(timer, forMode: .common)
        return timer
    }

    private static func onMains() -> Bool {
        let info = IOPSCopyPowerSourcesInfo().takeRetainedValue()
        return IOPSGetProvidingPowerSourceType(info).takeUnretainedValue() as String == kIOPSACPowerValue
    }
}
