package de.privat.airmic

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.runInterruptible
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.IOException

/** Hält Aufnahme und Verbindung am Leben, auch bei gesperrtem Display. */
class MicService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private lateinit var settings: Settings
    private var recorder: Recorder? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLocks = emptyList<WifiManager.WifiLock>()

    @Volatile private var connection: PcConnection? = null
    @Volatile private var wifi: Network? = null
    private val retryNow = Channel<Unit>(Channel.CONFLATED)

    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            wifi = network
            retryNow.trySend(Unit)
        }
        override fun onLost(network: Network) {
            if (wifi == network) wifi = null
            // Nicht auf den Timeout warten: Diese Verbindung ist tot.
            connection?.close()
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> stopSelf()
            ACTION_MUTE -> if (recorder != null) setMuted(!Mic.state.value.muted, tellPc = true) else stopSelf()
            else -> if (recorder == null) begin()
        }
        // Nach einem Absturz darf Android das Mikrofon nicht ohne den Nutzer wieder öffnen.
        return START_NOT_STICKY
    }

    private fun begin() {
        settings = Settings(this)
        val pc = settings.pc
        val started = pc != null && runCatching {
            ServiceCompat.startForeground(this, NOTIFICATION, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE)
        }.isSuccess
        if (!started) {
            stopSelf()
            return
        }
        Mic.gainDb = settings.gainDb
        Mic.mode = settings.mode
        Mic.state.value = MicState(link = Link.Searching, pcName = pc?.name)

        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "airmic:stream").apply { acquire() }
        val wifiManager = getSystemService(WifiManager::class.java)
        @Suppress("DEPRECATION") // Vor Android 14 hält nur HIGH_PERF das WLAN bei dunklem Display wach.
        wifiLocks = listOf(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, WifiManager.WIFI_MODE_FULL_HIGH_PERF)
            .map { mode -> wifiManager.createWifiLock(mode, "airmic:stream").apply { acquire() } }

        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            // Auch Netze ohne Internet sind recht.
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        getSystemService(ConnectivityManager::class.java).registerNetworkCallback(request, networkCallback)

        recorder = Recorder(
            onFrame = { samples -> connection?.sendAudio(samples) },
            onError = { problem -> Mic.state.update { it.copy(problem = problem) } },
        )
        // Eine Stelle entscheidet, ob das Mikrofon offen ist.
        scope.launch {
            Mic.state.map { it.recording }.distinctUntilChanged().collect { recorder?.setPaused(!it) }
        }
        scope.launch { stayConnected() }
        scope.launch {
            Mic.state.map { listOf(it.link, it.muted, it.listening, it.pcName) }.distinctUntilChanged().collect {
                getSystemService(NotificationManager::class.java).notify(NOTIFICATION, notification())
            }
        }
    }

    private suspend fun stayConnected() {
        val pc = settings.pc ?: return stopSelf()
        val finder = runCatching { PcFinder(this, pc.id) }.getOrNull()
        try {
            var known = pc.hosts.map { Address(it, pc.port) }
            var pause = 500L
            while (currentCoroutineContext().isActive) {
                val fresh = finder?.found?.tryReceive()?.getOrNull()
                if (fresh != null) known = listOf(fresh) + known.filter { it != fresh }
                for (address in known) {
                    try {
                        // Nicht abbrechbar, sonst bliebe eine gerade fertige Verbindung offen zurück.
                        val open = withContext(NonCancellable) {
                            PcConnection.open(address, pc, settings, Mic.state.value.muted, wifi)
                        }
                        if (!currentCoroutineContext().isActive) open.close()
                        // Beim nächsten Mal zuerst hier versuchen.
                        known = listOf(address) + known.filter { it != address }
                        remember(pc, open, known)
                        pause = 500L
                        talk(open)
                    } catch (refused: Refused) {
                        if (giveUp(refused.code)) return
                        break
                    } catch (_: IOException) {
                    }
                    currentCoroutineContext().ensureActive()
                }
                Mic.state.update { it.copy(link = Link.Searching, latencyMs = null, inUse = false, listening = false) }
                // Weiter, sobald WLAN oder PC auftauchen, spätestens nach der Pause.
                withTimeoutOrNull(pause) {
                    coroutineScope {
                        val wait = launch { retryNow.receive() }
                        val look = launch {
                            finder?.found?.receive()?.let { known = listOf(it) + known.filter { old -> old != it } }
                                ?: delay(Long.MAX_VALUE)
                        }
                        while (wait.isActive && look.isActive) delay(50)
                        wait.cancel()
                        look.cancel()
                    }
                }
                pause = (pause * 2).coerceAtMost(4000)
            }
        } finally {
            finder?.close()
        }
    }

    private fun remember(pc: Pc, open: PcConnection, known: List<Address>) {
        open.newSecret?.let {
            settings.secret = it
            settings.pairToken = null
        }
        settings.pc = pc.copy(name = open.pcName, port = known[0].port, hosts = known.map { it.host }.distinct().take(4))
    }

    /** Ablehnungen, bei denen neue Versuche sinnlos sind. */
    private fun giveUp(code: String): Boolean {
        val problem = when (code) {
            "unpaired" -> "Der PC kennt dieses Handy nicht mehr. Bitte neu koppeln."
            "pairing_invalid" -> "Der Kopplungscode ist abgelaufen. Bitte neu scannen."
            "version" -> "App und PC-Programm passen nicht zusammen. Bitte beide aktualisieren."
            "replaced" -> "Ein anderes Handy hat die Verbindung übernommen."
            else -> return false
        }
        if (code == "unpaired" || code == "pairing_invalid") settings.forgetPc()
        lastProblem = problem
        stopSelf()
        return true
    }

    private suspend fun talk(open: PcConnection) = coroutineScope {
        connection = open
        Mic.state.update { it.copy(link = Link.Connected, pcName = open.pcName, problem = null, listening = open.listen) }
        val pings = launch {
            var rtt = 0L
            launch {
                for (value in roundTrips) rtt = value
            }
            while (isActive) {
                val ping = JSONObject().put("type", "ping").put("t", SystemClock.elapsedRealtimeNanos() / 1000)
                runCatching { open.send(ping.put("rtt_us", rtt)) }
                delay(2000)
            }
        }
        try {
            while (true) {
                val message = runInterruptible { open.receive() }
                when (message.getString("type")) {
                    "pong" -> {
                        roundTrips.trySend(SystemClock.elapsedRealtimeNanos() / 1000 - message.getLong("t"))
                        Mic.state.update {
                            it.copy(
                                latencyMs = message.getDouble("latency_ms").toFloat(),
                                lossPercent = message.getDouble("loss_percent").toFloat(),
                                inUse = message.getBoolean("in_use"),
                            )
                        }
                    }
                    "listen" -> {
                        val active = message.getBoolean("active")
                        Mic.state.update { it.copy(listening = active) }
                    }
                    "set_muted" -> setMuted(message.getBoolean("muted"), tellPc = false)
                    "bye" -> throw Refused(message.getString("code"))
                }
            }
        } finally {
            connection = null
            pings.cancel()
            open.close()
        }
    }

    private val roundTrips = Channel<Long>(Channel.CONFLATED)

    private fun setMuted(muted: Boolean, tellPc: Boolean) {
        Mic.state.update { it.copy(muted = muted) }
        if (tellPc) {
            scope.launch {
                runCatching { connection?.send(JSONObject().put("type", "muted").put("muted", muted)) }
            }
        }
    }

    private var lastProblem: String? = null

    override fun onDestroy() {
        val open = connection
        connection = null
        recorder?.stop()
        if (recorder != null) {
            runCatching { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(networkCallback) }
        }
        recorder = null
        scope.cancel()
        // Netzwerk ist auf dem Hauptthread verboten.
        Thread {
            runCatching { open?.send(JSONObject().put("type", "bye")) }
            open?.close()
        }.start()
        wifiLocks.forEach { if (it.isHeld) it.release() }
        wakeLock?.let { if (it.isHeld) it.release() }
        Mic.state.value = MicState(problem = lastProblem)
        super.onDestroy()
    }

    private fun notification() = Mic.state.value.let { state ->
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Mikrofon aktiv", NotificationManager.IMPORTANCE_LOW),
        )
        fun service(action: String) = PendingIntent.getService(
            this, 0, Intent(this, MicService::class.java).setAction(action), PendingIntent.FLAG_IMMUTABLE,
        )
        val app = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val title = when {
            state.muted -> "Stummgeschaltet"
            state.recording -> "Mikrofon an"
            state.link == Link.Connected -> "Bereit, Mikrofon aus"
            else -> "Sucht den PC"
        }
        NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_mic)
            .setContentTitle(title)
            .setContentText(state.pcName ?: "AirMic")
            .setContentIntent(app)
            .setOngoing(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(0, if (state.muted) "Ton an" else "Stumm", service(ACTION_MUTE))
            .addAction(0, "Ausschalten", service(ACTION_STOP))
            .build()
    }

    companion object {
        private const val CHANNEL = "mic"
        private const val NOTIFICATION = 1
        private const val ACTION_STOP = "stop"
        private const val ACTION_MUTE = "mute"

        fun start(context: Context) =
            ContextCompat.startForegroundService(context, Intent(context, MicService::class.java))

        fun stop(context: Context) {
            context.stopService(Intent(context, MicService::class.java))
        }

        fun toggleMute(context: Context) {
            context.startService(Intent(context, MicService::class.java).setAction(ACTION_MUTE))
        }
    }
}
