package com.example.airmic

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import kotlinx.coroutines.channels.Channel
import java.net.Inet4Address

data class Address(val host: String, val port: Int)

/** Sucht per mDNS nach dem gekoppelten PC, auch wenn der eine neue IP-Adresse hat. */
@Suppress("DEPRECATION") // resolveService ist der einzige Weg, der ab Android 10 überall geht.
class PcFinder(context: Context, private val pcId: String) {
    private val nsd = context.getSystemService(NsdManager::class.java)
    private val multicast = context.getSystemService(WifiManager::class.java)
        .createMulticastLock("airmic").apply { setReferenceCounted(false) }

    /** Zuletzt gefundene Adresse. */
    val found = Channel<Address>(Channel.CONFLATED)

    private val waiting = ArrayDeque<NsdServiceInfo>()
    private var resolving = false
    private var closed = false

    private val listener = object : NsdManager.DiscoveryListener {
        override fun onServiceFound(info: NsdServiceInfo) {
            synchronized(waiting) { waiting.add(info) }
            resolveNext()
        }
        override fun onServiceLost(info: NsdServiceInfo) {}
        override fun onDiscoveryStarted(type: String) {}
        override fun onDiscoveryStopped(type: String) {}
        override fun onStartDiscoveryFailed(type: String, code: Int) {}
        override fun onStopDiscoveryFailed(type: String, code: Int) {}
    }

    init {
        multicast.acquire()
        nsd.discoverServices(Protocol.SERVICE, NsdManager.PROTOCOL_DNS_SD, listener)
    }

    /** Ältere Android-Versionen lösen immer nur einen Dienst gleichzeitig auf. */
    private fun resolveNext() {
        val next = synchronized(waiting) {
            if (resolving || closed) return
            waiting.removeFirstOrNull()?.also { resolving = true } ?: return
        }
        nsd.resolveService(next, object : NsdManager.ResolveListener {
            override fun onServiceResolved(info: NsdServiceInfo) {
                val id = info.attributes["id"]?.decodeToString()
                val host = info.host as? Inet4Address
                if (id == pcId && host != null) {
                    found.trySend(Address(host.hostAddress!!, info.port))
                }
                done()
            }
            override fun onResolveFailed(info: NsdServiceInfo, code: Int) = done()
            private fun done() {
                synchronized(waiting) { resolving = false }
                resolveNext()
            }
        })
    }

    fun close() {
        synchronized(waiting) { closed = true }
        runCatching { nsd.stopServiceDiscovery(listener) }
        multicast.release()
    }
}
