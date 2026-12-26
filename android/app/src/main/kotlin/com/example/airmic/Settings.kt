package com.example.airmic

import android.content.Context
import android.media.MediaRecorder
import android.net.Uri
import android.os.Build
import androidx.core.content.edit
import java.util.UUID

/** Der gekoppelte PC. Erkannt wird er am Fingerabdruck seines Zertifikats, nie an der IP-Adresse. */
data class Pc(val name: String, val fingerprint: String, val port: Int, val hosts: List<String>) {
    /** Kennung in der mDNS-Anzeige. */
    val id get() = fingerprint.take(16)
}

/** Inhalt des QR-Codes. */
data class PairingCode(val pc: Pc, val token: String) {
    companion object {
        fun parse(text: String): PairingCode? {
            val uri = Uri.parse(text.trim())
            if (uri.scheme != "airmic" || uri.host != "pair" || uri.isOpaque) return null
            if (uri.getQueryParameter("v") != "1") return null
            val fingerprint = uri.getQueryParameter("fp")?.takeIf { it.length == 43 } ?: return null
            val token = uri.getQueryParameter("t")?.takeIf { it.isNotEmpty() } ?: return null
            val port = uri.getQueryParameter("p")?.toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
            val hosts = uri.getQueryParameter("h").orEmpty().split(",").filter { it.isNotEmpty() }
            val name = uri.getQueryParameter("n")?.takeIf { it.isNotBlank() } ?: "Linux-PC"
            return PairingCode(Pc(name, fingerprint, port, hosts), token)
        }
    }
}

enum class MicMode(val label: String, val hint: String, val source: Int) {
    Natural("Natürlich", "Wenig Bearbeitung, gut für Aufnahmen", MediaRecorder.AudioSource.VOICE_RECOGNITION),
    Call("Gespräch", "Mit Echo- und Rauschunterdrückung", MediaRecorder.AudioSource.VOICE_COMMUNICATION),
    Raw("Roh", "Unbearbeitet, falls das Handy es kann", MediaRecorder.AudioSource.UNPROCESSED),
}

class Settings(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences("airmic", Context.MODE_PRIVATE)

    val deviceId: String
        get() = prefs.getString("device_id", null)
            ?: UUID.randomUUID().toString().also { prefs.edit { putString("device_id", it) } }

    val deviceName: String get() = Build.MODEL ?: "Android"

    var pc: Pc?
        get() {
            val fingerprint = prefs.getString("pc_fingerprint", null) ?: return null
            return Pc(
                name = prefs.getString("pc_name", null) ?: "Linux-PC",
                fingerprint = fingerprint,
                port = prefs.getInt("pc_port", 0),
                hosts = prefs.getString("pc_hosts", null).orEmpty().split(",").filter { it.isNotEmpty() },
            )
        }
        set(value) = prefs.edit {
            putString("pc_name", value?.name)
            putString("pc_fingerprint", value?.fingerprint)
            putInt("pc_port", value?.port ?: 0)
            putString("pc_hosts", value?.hosts?.joinToString(","))
        }

    var secret: String?
        get() = prefs.getString("secret", null)
        set(value) = prefs.edit { putString("secret", value) }

    /** Einmal-Code, solange die Kopplung noch nicht abgeschlossen ist. */
    var pairToken: String?
        get() = prefs.getString("pair_token", null)
        set(value) = prefs.edit { putString("pair_token", value) }

    var gainDb: Float
        get() = prefs.getFloat("gain_db", 0f)
        set(value) = prefs.edit { putFloat("gain_db", value) }

    var mode: MicMode
        get() = MicMode.entries.find { it.name == prefs.getString("mode", null) } ?: MicMode.Natural
        set(value) = prefs.edit { putString("mode", value.name) }

    fun startPairing(code: PairingCode) {
        pc = code.pc
        secret = null
        pairToken = code.token
    }

    fun forgetPc() {
        pc = null
        secret = null
        pairToken = null
    }
}
