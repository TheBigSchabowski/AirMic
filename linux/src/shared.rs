//! Zustand, den sich Netzwerk, Audio, Tray und Kommandozeile teilen.

use crate::engine::EngineStats;
use crate::protocol::{AudioCipher, FRAME, RATE, ReplayFilter, b64, random};
use crate::store::{Store, sha256};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const PAIRING_TIME: Duration = Duration::from_secs(300);

pub struct AudioSession {
    pub cipher: AudioCipher,
    pub replay: ReplayFilter,
}

#[derive(Clone)]
pub struct Phone {
    pub session: u32,
    pub id: String,
    pub name: String,
}

pub struct Shared {
    pub store: Store,
    pub muted: Arc<AtomicBool>,
    /// Nimmt gerade ein Programm vom virtuellen Mikrofon auf?
    pub in_use: AtomicBool,
    /// Ist das virtuelle Mikrofon beim Audioserver angemeldet?
    pub sink_ready: AtomicBool,
    pub quit: AtomicBool,
    pub peak: AtomicU32,
    pub received: AtomicU64,
    pub rtt_us: AtomicU32,
    pub loss_permille: AtomicU32,
    pub engine: Arc<EngineStats>,
    pub audio: Mutex<Option<AudioSession>>,
    pub phone: Mutex<Option<Phone>>,
    pairing: Mutex<Option<(String, Instant)>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub enabled: bool,
    pub phone: Option<String>,
    pub muted: bool,
    pub microphone_ready: bool,
    pub in_use: bool,
    pub level_percent: u32,
    pub latency_ms: f32,
    pub buffer_target_ms: f32,
    pub loss_percent: f32,
    pub clock_drift_ppm: i32,
    pub packets_received: u64,
    pub packets_lost: u64,
    pub packets_late: u64,
    pub paired: Vec<(String, String)>,
}

impl Shared {
    pub fn new(store: Store) -> Shared {
        Shared {
            store,
            muted: Arc::default(),
            in_use: AtomicBool::new(false),
            sink_ready: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            peak: AtomicU32::new(0),
            received: AtomicU64::new(0),
            rtt_us: AtomicU32::new(0),
            loss_permille: AtomicU32::new(0),
            engine: Arc::default(),
            audio: Mutex::new(None),
            phone: Mutex::new(None),
            pairing: Mutex::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        self.store.config().enabled
    }

    /// Paketdauer + Netz + Puffer + Audioblock. Die Aufnahmeverzögerung im Handy ist nicht enthalten.
    pub fn latency_ms(&self) -> f32 {
        let frame = FRAME as f32 * 1000.0 / RATE as f32;
        let network = self.rtt_us.load(Relaxed) as f32 / 2000.0;
        frame + network + self.engine.delay_us.load(Relaxed) as f32 / 1000.0
    }

    pub fn status(&self) -> Status {
        let config = self.store.config();
        let phone = self.phone.lock().unwrap().as_ref().map(|phone| phone.name.clone());
        let live = phone.is_some();
        let ratio = self.engine.ratio_ppm.load(Relaxed) as i32;
        Status {
            enabled: config.enabled,
            muted: self.muted.load(Relaxed),
            microphone_ready: self.sink_ready.load(Relaxed),
            in_use: self.in_use.load(Relaxed),
            level_percent: self.peak.swap(0, Relaxed) * 100 / 32768,
            latency_ms: if live { self.latency_ms() } else { 0.0 },
            buffer_target_ms: self.engine.target_us.load(Relaxed) as f32 / 1000.0,
            loss_percent: self.loss_permille.load(Relaxed) as f32 / 10.0,
            clock_drift_ppm: if live && ratio > 0 { ratio - 1_000_000 } else { 0 },
            packets_received: self.received.load(Relaxed),
            packets_lost: self.engine.lost.load(Relaxed),
            packets_late: self.engine.late.load(Relaxed),
            paired: config.paired.into_iter().map(|p| (p.id, p.name)).collect(),
            phone,
        }
    }

    /// Öffnet das Kopplungsfenster und liefert den Inhalt des QR-Codes.
    pub fn start_pairing(&self) -> String {
        let token = b64(&random::<16>());
        *self.pairing.lock().unwrap() =
            Some((sha256(token.as_bytes()), Instant::now() + PAIRING_TIME));
        format!(
            "airmic://pair?v=1&fp={}&t={token}&p={}&h={}&n={}",
            self.store.identity.fingerprint(),
            self.store.config().port,
            crate::server::local_addresses().join(","),
            host_name(),
        )
    }

    /// Prüft den Einmal-Code und verbraucht ihn bei Erfolg.
    pub fn redeem_pairing(&self, token: &str) -> bool {
        let mut pairing = self.pairing.lock().unwrap();
        let valid = pairing.as_ref().is_some_and(|(hash, until)| {
            Instant::now() < *until && *hash == sha256(token.as_bytes())
        });
        if valid {
            *pairing = None;
        }
        valid
    }

    pub fn unpair(&self, id: &str) {
        self.store.update(|config| config.paired.retain(|p| p.id != id));
    }
}

/// Rechnername, beschränkt auf Zeichen, die in Adresse und Anzeige unproblematisch sind.
pub fn host_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    let name = name.split('.').next().unwrap_or_default();
    let name: String =
        name.chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(40).collect();
    if name.is_empty() { "Linux-PC".to_string() } else { name }
}

/// Monotone Uhr, gemeinsam für Paketankunft und Audio-Callback.
pub fn now_ns() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as i64
}
