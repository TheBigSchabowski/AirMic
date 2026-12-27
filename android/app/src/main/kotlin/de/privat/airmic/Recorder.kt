package de.privat.airmic

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.os.Process
import kotlin.concurrent.thread
import kotlin.math.abs
import kotlin.math.pow

/**
 * Nimmt auf und reicht 5-ms-Blöcke weiter. Beginnt pausiert. In der Pause ist die Aufnahme wirklich
 * angehalten, dann erlischt auch die Mikrofon-Anzeige von Android.
 */
class Recorder(private val onFrame: (ShortArray) -> Unit, private val onError: (String?) -> Unit) {
    @Volatile private var running = true
    private val lock = Object()
    @Volatile private var paused = true

    private val worker = thread(name = "airmic-audio") {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        while (running) {
            synchronized(lock) { while (paused && running) lock.wait() }
            if (!running) break
            val problem = runCatching { record() }.exceptionOrNull()
            if (problem != null && running) {
                onError("Mikrofon nicht verfügbar. Neuer Versuch läuft.")
                Thread.sleep(1000)
            }
        }
    }

    fun setPaused(value: Boolean) = synchronized(lock) {
        paused = value
        lock.notifyAll()
    }

    fun stop() {
        running = false
        synchronized(lock) { lock.notifyAll() }
        worker.join(1500)
    }

    /** Läuft bis zu Pause, Ende oder Wechsel des Aufnahmemodus. */
    @SuppressLint("MissingPermission") // Der Dienst startet nur mit erteilter Berechtigung.
    private fun record() {
        val mode = Mic.mode
        val format = AudioFormat.ENCODING_PCM_16BIT
        val minimum = AudioRecord.getMinBufferSize(Protocol.RATE, AudioFormat.CHANNEL_IN_MONO, format)
        check(minimum > 0) { "48 kHz nicht unterstützt" }
        // Der große Puffer kostet keine Latenz, er verhindert nur Verluste, wenn das System kurz hakt.
        val record = AudioRecord(
            mode.source, Protocol.RATE, AudioFormat.CHANNEL_IN_MONO, format, maxOf(minimum, 9600) * 2,
        )
        try {
            check(record.state == AudioRecord.STATE_INITIALIZED) { "Aufnahme nicht möglich" }
            record.startRecording()
            check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING) { "Mikrofon belegt" }
            onError(null)
            val frame = ShortArray(Protocol.FRAME)
            var gain = 10f.pow(Mic.gainDb / 20)
            while (running && !paused && mode == Mic.mode) {
                var filled = 0
                while (filled < frame.size) {
                    val count = record.read(frame, filled, frame.size - filled)
                    check(count > 0) { "Lesefehler $count" }
                    filled += count
                }
                val target = 10f.pow(Mic.gainDb / 20)
                var peak = 0
                for (i in frame.indices) {
                    // Gleitend statt sprunghaft, damit der Regler nicht knistert.
                    gain += (target - gain) * 0.002f
                    val sample = limit(frame[i] * gain)
                    frame[i] = sample.toShort()
                    peak = maxOf(peak, abs(sample))
                }
                val level = peak / 32768f
                Mic.level.value = maxOf(level, Mic.level.value * 0.97f)
                onFrame(frame)
            }
        } finally {
            Mic.level.value = 0f
            runCatching { record.stop() }
            record.release()
        }
    }

    /** Oberhalb von 80 % wird sanft begrenzt statt hart abgeschnitten. */
    private fun limit(value: Float): Int {
        val knee = 26_000f
        val size = abs(value)
        if (size <= knee) return value.toInt()
        val room = 32_767f - knee
        val over = (size - knee) / room
        val soft = knee + room * (over / (1 + over))
        return (if (value < 0) -soft else soft).toInt()
    }
}
