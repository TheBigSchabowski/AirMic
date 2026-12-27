package de.privat.airmic

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlin.math.log10
import kotlin.math.roundToInt

private val Green = Color(0xFF2FBF7F)
private val Amber = Color(0xFFE5B23C)
private val Ready = Color(0xFF3E9BBF)
private val Idle = Color(0xFF2A3138)

private val Colors = darkColorScheme(
    primary = Green,
    onPrimary = Color(0xFF06281A),
    secondaryContainer = Color(0xFF1F4A38),
    background = Color(0xFF101418),
    surface = Color(0xFF101418),
    error = Color(0xFFFF8A80),
)

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val dark = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(dark, dark)
        setContent {
            MaterialTheme(colorScheme = Colors) {
                Surface(Modifier.fillMaxSize()) { AirMic() }
            }
        }
    }
}

@Composable
private fun AirMic() {
    val context = LocalContext.current
    val settings = remember { Settings(context) }
    val state by Mic.state.collectAsState()
    // Der Dienst kann die Kopplung aufheben, darum bei jedem Zustandswechsel neu lesen.
    var revision by remember { mutableStateOf(0) }
    val pc = remember(state.link, state.problem, revision) { settings.pc }
    var message by remember { mutableStateOf<String?>(null) }

    val permissions = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { granted ->
        if (granted[Manifest.permission.RECORD_AUDIO] == true) {
            message = null
            MicService.start(context)
        } else {
            message = "Ohne Mikrofon-Berechtigung geht es nicht. Du kannst sie in den App-Einstellungen erteilen."
        }
    }
    fun switchOn() {
        val microphone = Manifest.permission.RECORD_AUDIO
        if (ContextCompat.checkSelfPermission(context, microphone) == PackageManager.PERMISSION_GRANTED) {
            message = null
            MicService.start(context)
        } else {
            val wanted = mutableListOf(microphone)
            if (Build.VERSION.SDK_INT >= 33) wanted += Manifest.permission.POST_NOTIFICATIONS
            permissions.launch(wanted.toTypedArray())
        }
    }
    fun pairWith(text: String) {
        val code = PairingCode.parse(text)
        if (code == null) {
            message = "Das ist kein AirMic-Code."
            return
        }
        settings.startPairing(code)
        revision++
        switchOn()
    }

    Column(
        Modifier.fillMaxSize().safeDrawingPadding().verticalScroll(rememberScrollState()).padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        Text("AirMic", style = MaterialTheme.typography.titleLarge)
        val problem = message ?: state.problem
        if (problem != null) {
            Text(problem, color = MaterialTheme.colorScheme.error, textAlign = TextAlign.Center)
        }
        if (pc == null) {
            Pairing(onCode = ::pairWith)
        } else {
            Text(
                when (state.link) {
                    Link.Off -> "Aus"
                    Link.Searching -> "Sucht ${pc.name} …"
                    Link.Connected -> "Verbunden mit ${state.pcName}"
                },
                style = MaterialTheme.typography.bodyLarge,
            )
            if (state.link == Link.Connected && !state.listening && !state.muted) {
                Text(
                    "Das Mikrofon ist aus, bis am PC ein Programm zuhört.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
            PowerButton(state) { if (state.link == Link.Off) switchOn() else MicService.stop(context) }
            LevelBar()
            if (state.link != Link.Off) {
                OutlinedButton(onClick = { MicService.toggleMute(context) }) {
                    Text(if (state.muted) "Ton wieder an" else "Stummschalten")
                }
            }
            if (state.link == Link.Connected) Measurements(state)
            Sound(settings)
            if (state.link == Link.Off) {
                TextButton(onClick = {
                    settings.forgetPc()
                    message = null
                    revision++
                }) { Text("Kopplung mit ${pc.name} aufheben") }
            }
        }
    }
}

@Composable
private fun Pairing(onCode: (String) -> Unit) {
    var typing by remember { mutableStateOf(false) }
    val scanner = rememberLauncherForActivityResult(ScanContract()) { result ->
        result.contents?.let(onCode)
    }
    Spacer(Modifier.height(24.dp))
    Text(
        "Öffne AirMic am Linux-PC, klicke auf „Koppeln“ und scanne den angezeigten Code.",
        textAlign = TextAlign.Center,
        modifier = Modifier.widthIn(max = 360.dp),
    )
    Button(onClick = {
        scanner.launch(
            ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                .setPrompt("Code vom PC-Bildschirm scannen").setBeepEnabled(false).setOrientationLocked(false),
        )
    }) { Text("Mit PC koppeln") }
    TextButton(onClick = { typing = true }) { Text("Code als Text eingeben") }
    if (typing) {
        var text by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { typing = false },
            title = { Text("Kopplungscode") },
            text = {
                OutlinedTextField(text, { text = it }, placeholder = { Text("airmic://pair?…") }, maxLines = 4)
            },
            confirmButton = {
                TextButton(enabled = text.isNotBlank(), onClick = {
                    typing = false
                    onCode(text)
                }) { Text("Koppeln") }
            },
            dismissButton = { TextButton(onClick = { typing = false }) { Text("Abbrechen") } },
        )
    }
}

@Composable
private fun PowerButton(state: MicState, onClick: () -> Unit) {
    val color by animateColorAsState(
        when {
            state.link == Link.Off -> Idle
            state.link == Link.Searching || state.muted -> Amber
            state.recording -> Green
            else -> Ready
        },
        label = "Farbe",
    )
    val label = if (state.link == Link.Off) "Einschalten" else "Ausschalten"
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = color,
        modifier = Modifier.size(190.dp).semantics { contentDescription = label },
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            val content = if (state.link == Link.Off) Color.White else Color(0xFF0B1A13)
            Icon(painterResource(R.drawable.ic_mic), null, Modifier.size(76.dp), tint = content)
            Text(
                when {
                    state.link == Link.Off -> "AUS"
                    state.muted -> "STUMM"
                    state.recording || state.link == Link.Searching -> "AN"
                    else -> "BEREIT"
                },
                color = content,
                style = MaterialTheme.typography.titleMedium,
            )
        }
    }
}

@Composable
private fun LevelBar() {
    val level by Mic.level.collectAsState()
    // Dezibel statt linear, sonst rührt sich der Balken bei normaler Sprache kaum.
    val shown = if (level > 0.001f) (1 + log10(level) / 3).coerceIn(0f, 1f) else 0f
    val width by animateFloatAsState(shown, label = "Pegel")
    Canvas(Modifier.fillMaxWidth().widthIn(max = 420.dp).height(12.dp)) {
        val radius = CornerRadius(size.height / 2)
        drawRoundRect(Idle, cornerRadius = radius)
        if (width > 0.02f) {
            drawRoundRect(
                if (level > 0.9f) Amber else Green,
                size = Size(size.width * width, size.height),
                cornerRadius = radius,
            )
        }
    }
}

@Composable
private fun Measurements(state: MicState) {
    Column(Modifier.fillMaxWidth().widthIn(max = 420.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Measurement("Übertragung und Puffer", state.latencyMs?.let { "ca. ${it.roundToInt()} ms" } ?: "…")
        Measurement("Paketverlust", "%.1f %%".format(state.lossPercent))
        Measurement("Am PC", if (state.inUse) "wird aufgenommen" else "bereit")
    }
}

@Composable
private fun Measurement(name: String, value: String) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
        Text(name, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Text(value)
    }
}

@Composable
private fun Sound(settings: Settings) {
    var gain by remember { mutableFloatStateOf(settings.gainDb) }
    var mode by remember { mutableStateOf(settings.mode) }
    Column(Modifier.fillMaxWidth().widthIn(max = 420.dp)) {
        Measurement("Verstärkung", "%+d dB".format(gain.roundToInt()))
        Slider(
            value = gain,
            onValueChange = {
                gain = it
                Mic.gainDb = it
            },
            onValueChangeFinished = { settings.gainDb = gain },
            valueRange = -12f..24f,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            MicMode.entries.forEach { entry ->
                FilterChip(
                    selected = entry == mode,
                    onClick = {
                        mode = entry
                        settings.mode = entry
                        Mic.mode = entry
                    },
                    label = { Text(entry.label) },
                )
            }
        }
        Text(
            mode.hint,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}
