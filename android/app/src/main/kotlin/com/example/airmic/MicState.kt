package com.example.airmic

import kotlinx.coroutines.flow.MutableStateFlow

enum class Link { Off, Searching, Connected }

data class MicState(
    val link: Link = Link.Off,
    val pcName: String? = null,
    val muted: Boolean = false,
    val latencyMs: Float? = null,
    val lossPercent: Float = 0f,
    val inUse: Boolean = false,
    /** Grund, warum AirMic nicht weiterkommt; für die Anzeige. */
    val problem: String? = null,
)

/** Verbindet Dienst und Oberfläche, die im selben Prozess laufen. */
object Mic {
    val state = MutableStateFlow(MicState())

    /** Spitzenpegel 0..1, getrennt vom Rest, weil er sich ständig ändert. */
    val level = MutableStateFlow(0f)

    @Volatile var gainDb = 0f
    @Volatile var mode = MicMode.Natural
}
