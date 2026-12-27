package de.privat.airmic

import android.annotation.SuppressLint
import android.net.Network
import org.json.JSONObject
import java.io.BufferedReader
import java.io.Closeable
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.Socket
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager

/** Der PC hat die Verbindung abgelehnt oder beendet. */
class Refused(val code: String) : IOException(code)

/** Eine bestehende, angemeldete Verbindung. */
class PcConnection private constructor(
    private val socket: SSLSocket,
    private val reader: BufferedReader,
    welcome: JSONObject,
    network: Network?,
) : Closeable {
    val pcName: String = welcome.getString("name")
    /** Nur nach einer Kopplung gesetzt. */
    val newSecret: String? = welcome.optString("secret").takeIf { it.isNotEmpty() }

    /** Soll gleich aufgenommen werden? PCs vor 0.2 schicken das nicht und wollen immer Ton. */
    val listen: Boolean = welcome.optBoolean("listen", true)

    private val sealer = PacketSealer(welcome.getLong("session").toInt(), Protocol.decode(welcome.getString("key")))
    private val udp = DatagramSocket().also { network?.bindSocket(it) }
    private val buffer = ByteArray(Protocol.PACKET)
    private val packet = DatagramPacket(
        buffer, buffer.size, InetSocketAddress(socket.inetAddress, welcome.getInt("udp_port")),
    )
    private var seq = 0L

    /** Nur vom Audio-Thread aufzurufen. Verluste sind eingeplant, Fehler meldet der Steuerkanal. */
    fun sendAudio(samples: ShortArray) {
        sealer.seal(seq++, samples, buffer)
        try {
            udp.send(packet)
        } catch (_: IOException) {
        }
    }

    fun send(message: JSONObject) = write(socket, message)

    /** Blockiert bis zur nächsten Nachricht. */
    fun receive(): JSONObject = read(reader)

    override fun close() {
        runCatching { socket.close() }
        udp.close()
    }

    companion object {
        /** Ein Handshake und eine Antwort dürfen im WLAN etwas dauern, danach gilt der PC als weg. */
        private const val TIMEOUT_MS = 7000

        fun open(address: Address, pc: Pc, settings: Settings, muted: Boolean, network: Network?): PcConnection {
            val plain = network?.socketFactory?.createSocket() ?: Socket()
            try {
                plain.tcpNoDelay = true
                plain.connect(InetSocketAddress(address.host, address.port), 2500)
                plain.soTimeout = TIMEOUT_MS
                val context = SSLContext.getInstance("TLSv1.3")
                context.init(null, arrayOf(Pinned(pc.fingerprint)), null)
                val socket = context.socketFactory
                    .createSocket(plain, address.host, address.port, true) as SSLSocket
                socket.enabledProtocols = arrayOf("TLSv1.3")
                socket.startHandshake()
                val hello = JSONObject()
                    .put("type", "hello")
                    .put("proto", Protocol.VERSION)
                    .put("device_id", settings.deviceId)
                    .put("name", settings.deviceName)
                    .put("muted", muted)
                val token = settings.pairToken
                if (token != null) hello.put("pair_token", token) else hello.put("secret", settings.secret)
                write(socket, hello)
                val reader = socket.inputStream.bufferedReader()
                val answer = read(reader)
                if (answer.getString("type") != "welcome") throw Refused(answer.optString("code"))
                return PcConnection(socket, reader, answer, network)
            } catch (error: Throwable) {
                runCatching { plain.close() }
                throw error
            }
        }

        private fun write(socket: SSLSocket, message: JSONObject) = synchronized(socket) {
            socket.outputStream.write((message.toString() + "\n").toByteArray())
            socket.outputStream.flush()
        }

        private fun read(reader: BufferedReader): JSONObject =
            JSONObject(reader.readLine() ?: throw IOException("Verbindung beendet"))
    }
}

/** Vertraut genau einem Zertifikat: dem aus dem QR-Code. Aussteller und Name spielen keine Rolle. */
@SuppressLint("CustomX509TrustManager")
private class Pinned(private val fingerprint: String) : X509TrustManager {
    override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
        if (Protocol.sha256(chain[0].encoded) != fingerprint) throw CertificateException("Fremder PC")
    }
    override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) =
        throw CertificateException("Nicht vorgesehen")
    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
}
