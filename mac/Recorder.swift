// Aufnahme direkt über CoreAudio. AVAudioEngine liefert am Mac nur Blöcke ab 100 ms, das wäre zu träge.

import AVFoundation
import CoreAudio

/// Nimmt vom Standardmikrofon des Mac auf und reicht 5-ms-Blöcke weiter. Außerhalb der Aufnahme ist
/// das Gerät wirklich zu, dann erlischt auch der orange Punkt in der Menüleiste.
final class Recorder {
    /// Fehlertext oder nil, sobald es läuft. Kommt auf der Hauptwarteschlange.
    var onProblem: (String?) -> Void = { _ in }

    /// Starten und Stoppen dauert und darf weder die Oberfläche noch den Ton aufhalten.
    private let control = DispatchQueue(label: "airmic.recorder", qos: .userInitiated)
    private let audio = DispatchQueue(label: "airmic.audio", qos: .userInteractive)
    private var target: AudioChannel?
    private var running: Running?
    private var system: AudioObjectPropertyListenerBlock?

    private let lock = NSLock()
    private var peak: Float = 0

    init() {
        // Kopfhörer eingesteckt oder in den Systemeinstellungen umgestellt: mit dem neuen Gerät weiter.
        let changed: AudioObjectPropertyListenerBlock = { [weak self] _, _ in self?.restart() }
        var address = Self.address(kAudioHardwarePropertyDefaultInputDevice)
        AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &address, control, changed)
        system = changed
    }

    /// `nil` schließt das Mikrofon.
    func record(to channel: AudioChannel?) {
        control.async {
            guard channel !== self.target else { return }
            self.target = channel
            self.restart()
        }
    }

    /// Spitzenpegel seit der letzten Abfrage, 0…1.
    func takePeak() -> Float {
        lock.withLock {
            defer { peak = 0 }
            return peak
        }
    }

    private func restart() {
        running?.stop()
        running = nil
        guard let target else { return }
        do {
            running = try Running(queue: audio, control: control, changed: { [weak self] in self?.restart() }) { samples in
                let loudest = samples.reduce(0) { max($0, abs(Float($1))) } / 32768
                self.lock.withLock { self.peak = max(self.peak, loudest) }
                target.send(samples)
            }
            DispatchQueue.main.async { self.onProblem(nil) }
        } catch {
            DispatchQueue.main.async { self.onProblem("Mikrofon nicht verfügbar. Neuer Versuch läuft.") }
            control.asyncAfter(deadline: .now() + 1) { [weak self] in
                guard let self, self.running == nil, self.target === target else { return }
                self.restart()
            }
        }
    }

    fileprivate static func address(
        _ selector: AudioObjectPropertySelector, _ scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal
    ) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    }
}

struct AudioError: Error { let status: OSStatus }

private func check(_ status: OSStatus) throws {
    if status != noErr { throw AudioError(status: status) }
}

/// Eine laufende Aufnahme von einem bestimmten Gerät.
private final class Running {
    private let device: AudioDeviceID
    private var proc: AudioDeviceIOProcID?
    private let control: DispatchQueue
    private let changed: AudioObjectPropertyListenerBlock

    init(queue: DispatchQueue, control: DispatchQueue, changed: @escaping () -> Void,
         onFrame: @escaping ([Int16]) -> Void) throws {
        device = try Self.read(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDefaultInputDevice,
                               initial: AudioDeviceID(kAudioObjectUnknown))
        guard device != kAudioObjectUnknown else { throw AudioError(status: kAudioHardwareBadDeviceError) }
        let format = try Self.read(device, kAudioDevicePropertyStreamFormat, kAudioObjectPropertyScopeInput,
                                   initial: AudioStreamBasicDescription())
        let floats = format.mFormatID == kAudioFormatLinearPCM && format.mFormatFlags & kAudioFormatFlagIsFloat != 0
        guard floats, format.mBitsPerChannel == 32, format.mSampleRate > 0 else {
            throw AudioError(status: kAudioDeviceUnsupportedFormatError)
        }
        self.control = control
        self.changed = { _, _ in changed() }

        // Kleine Blöcke für wenig Latenz. Das gilt nur für AirMic, andere Programme behalten ihre Größe.
        // Klappt es nicht, läuft es mit größeren Blöcken.
        var block = UInt32(256)
        var size = Recorder.address(kAudioDevicePropertyBufferFrameSize)
        AudioObjectSetPropertyData(device, &size, 0, nil, UInt32(MemoryLayout<UInt32>.size), &block)

        let packer = try Packer(rate: format.mSampleRate, onFrame: onFrame)
        try check(AudioDeviceCreateIOProcIDWithBlock(&proc, device, queue) { _, input, _, _, _ in
            packer.add(UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input)))
        })
        var rate = Recorder.address(kAudioDevicePropertyNominalSampleRate)
        AudioObjectAddPropertyListenerBlock(device, &rate, control, self.changed)
        do {
            try check(AudioDeviceStart(device, proc))
        } catch {
            stop()
            throw error
        }
    }

    func stop() {
        var rate = Recorder.address(kAudioDevicePropertyNominalSampleRate)
        AudioObjectRemovePropertyListenerBlock(device, &rate, control, changed)
        if let proc {
            AudioDeviceStop(device, proc)
            AudioDeviceDestroyIOProcID(device, proc)
        }
        proc = nil
    }

    private static func read<T>(
        _ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
        _ scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal, initial: T
    ) throws -> T {
        var address = Recorder.address(selector, scope)
        var value = initial
        var size = UInt32(MemoryLayout<T>.size)
        try check(withUnsafeMutablePointer(to: &value) {
            AudioObjectGetPropertyData(object, &address, 0, nil, &size, $0)
        })
        return value
    }
}

/// Macht aus Gerätepuffern beliebiger Rate und Kanalzahl Blöcke zu 240 Samples in 48 kHz Mono.
private final class Packer {
    private let onFrame: ([Int16]) -> Void
    private let source: AVAudioFormat
    private let converter: AVAudioConverter?
    private var ready: [Int16] = []

    init(rate: Double, onFrame: @escaping ([Int16]) -> Void) throws {
        self.onFrame = onFrame
        guard let source = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1),
              let target = AVAudioFormat(standardFormatWithSampleRate: Wire.rate, channels: 1)
        else { throw AudioError(status: kAudioDeviceUnsupportedFormatError) }
        self.source = source
        if rate == Wire.rate {
            converter = nil
        } else {
            guard let converter = AVAudioConverter(from: source, to: target) else {
                throw AudioError(status: kAudioDeviceUnsupportedFormatError)
            }
            converter.primeMethod = .none
            self.converter = converter
        }
    }

    func add(_ buffers: UnsafeMutableAudioBufferListPointer) {
        let channels = buffers.reduce(0) { $0 + Int($1.mNumberChannels) }
        guard let first = buffers.first, first.mNumberChannels > 0 else { return }
        let frames = Int(first.mDataByteSize) / 4 / Int(first.mNumberChannels)
        guard frames > 0, let mono = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: AVAudioFrameCount(frames)),
              let out = mono.floatChannelData?[0] else { return }
        mono.frameLength = AVAudioFrameCount(frames)
        out.update(repeating: 0, count: frames)
        for buffer in buffers {
            guard let data = buffer.mData?.assumingMemoryBound(to: Float.self) else { continue }
            let width = Int(buffer.mNumberChannels)
            for frame in 0..<min(frames, Int(buffer.mDataByteSize) / 4 / max(width, 1)) {
                for channel in 0..<width { out[frame] += data[frame * width + channel] / Float(channels) }
            }
        }
        guard let converter else { return pack(mono) }

        let capacity = AVAudioFrameCount(Double(frames) * Wire.rate / source.sampleRate) + 64
        guard let converted = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: capacity) else { return }
        var given = false
        converter.convert(to: converted, error: nil) { _, status in
            status.pointee = given ? .noDataNow : .haveData
            defer { given = true }
            return given ? nil : mono
        }
        pack(converted)
    }

    private func pack(_ buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0] else { return }
        for index in 0..<Int(buffer.frameLength) {
            ready.append(Int16(max(-1, min(1, samples[index])) * 32767))
            if ready.count == Wire.frame {
                onFrame(ready)
                ready.removeAll(keepingCapacity: true)
            }
        }
    }
}
