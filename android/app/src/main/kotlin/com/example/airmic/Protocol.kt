package com.example.airmic

import android.util.Base64
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** Gegenstück zu `linux/src/protocol.rs`, beschrieben in `docs/PROTOKOLL.md`. */
object Protocol {
    const val VERSION = 1
    const val RATE = 48_000
    const val FRAME = 240
    const val HEADER = 16
    const val TAG = 16
    const val PACKET = HEADER + FRAME * 2 + TAG
    const val SERVICE = "_airmic._tcp"

    private const val FLAGS = Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP

    fun encode(bytes: ByteArray): String = Base64.encodeToString(bytes, FLAGS)
    fun decode(text: String): ByteArray = Base64.decode(text, FLAGS)
    fun sha256(bytes: ByteArray): String = encode(MessageDigest.getInstance("SHA-256").digest(bytes))
}

/** Verschlüsselt die Audiopakete einer Sitzung. Nicht threadsicher. */
class PacketSealer(private val session: Int, key: ByteArray) {
    private val key = SecretKeySpec(key, "AES")
    private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    private val plain = ByteBuffer.allocate(Protocol.FRAME * 2).order(ByteOrder.LITTLE_ENDIAN)

    /** Schreibt das fertige Paket nach [out]. [seq] darf sich innerhalb einer Sitzung nie wiederholen. */
    fun seal(seq: Long, samples: ShortArray, out: ByteArray) {
        ByteBuffer.wrap(out)
            .put('A'.code.toByte()).put('M'.code.toByte())
            .put(Protocol.VERSION.toByte()).put(1)
            .putInt(session).putLong(seq)
        val nonce = ByteBuffer.allocate(12).putInt(0).putLong(seq).array()
        cipher.init(Cipher.ENCRYPT_MODE, key, GCMParameterSpec(Protocol.TAG * 8, nonce))
        cipher.updateAAD(out, 0, Protocol.HEADER)
        plain.clear()
        plain.asShortBuffer().put(samples)
        cipher.doFinal(plain.array(), 0, plain.capacity(), out, Protocol.HEADER)
    }
}
