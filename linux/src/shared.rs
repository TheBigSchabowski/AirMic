//! Zustand, den sich Netzwerk, Audio, Tray und Kommandozeile teilen.

use crate::engine::EngineStats;
use crate::protocol::{AudioCipher, FRAME, RATE, ReplayFilter, b64, random};
use crate::store::{Store, sha256};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const PAIRING_TIME: Duration = Duration::from_secs(300);
/// So lange bleibt das Handymikrofon nach dem letzten Zuhörer noch offen.
const LISTEN_AFTER_NS: i64 = 2_000_000_000;
pub const MAX_GAIN_DB: f32 = 20.0;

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
    /// Abklingender Spitzenpegel (Bits eines f32, 0..1) und wann er zuletzt stimmte.
    level: AtomicU32,
    level_at: AtomicI64,
    /// Lautstärkefaktor des verbundenen Handys, als Bits eines f32.
    pub volume: Arc<AtomicU32>,
    last_in_use: AtomicI64,
    pub received: AtomicU64,
    pub rtt_us: AtomicU32,
    pub loss_permille: AtomicU32,
    pub engine: Arc<EngineStats>,
    pub audio: Mutex<Option<AudioSession>>,
    pub phone: Mutex<Option<Phone>>,
    pairing: Mutex<Option<(String, Instant)>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub gain_db: f32,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub enabled: bool,
    pub phone: Option<String>,
    pub phone_id: Option<String>,
    /// Wartet gerade ein Kopplungscode auf ein Handy?
    pub pairing: bool,
    pub on_demand: bool,
    pub autostart: bool,
    /// Soll das Handy gerade aufnehmen?
    pub listening: bool,
    pub muted: bool,
    pub microphone_ready: bool,
    pub in_use: bool,
    pub level_percent: f32,
    pub latency_ms: f32,
    pub buffer_target_ms: f32,
    pub loss_percent: f32,
    pub clock_drift_ppm: i32,
    pub packets_received: u64,
    pub packets_lost: u64,
    pub packets_late: u64,
    pub paired: Vec<Device>,
}

impl Shared {
    pub fn new(store: Store) -> Shared {
        Shared {
            store,
            muted: Arc::default(),
            in_use: AtomicBool::new(false),
            sink_ready: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            level: AtomicU32::new(0),
            level_at: AtomicI64::new(i64::MIN / 2),
            volume: Arc::new(AtomicU32::new(1f32.to_bits())),
            last_in_use: AtomicI64::new(i64::MIN / 2),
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

    /// Pegel eines eingetroffenen Pakets, 0..1.
    pub fn meter(&self, peak: f32) {
        let old = f32::from_bits(self.level.load(Relaxed));
        self.level.store(peak.max(old * 0.97).to_bits(), Relaxed);
        self.level_at.store(now_ns(), Relaxed);
    }

    fn level(&self) -> f32 {
        let fresh = now_ns() - self.level_at.load(Relaxed) < 200_000_000;
        if fresh && !self.muted.load(Relaxed) { f32::from_bits(self.level.load(Relaxed)) } else { 0.0 }
    }

    /// Soll das Handy aufnehmen? Mit kurzem Nachlauf, damit Programme, die das Mikrofon
    /// rasch hintereinander öffnen, es nicht jedes Mal neu starten.
    pub fn listening(&self) -> bool {
        if self.in_use.load(Relaxed) {
            self.last_in_use.store(now_ns(), Relaxed);
            return true;
        }
        !self.store.config().on_demand || now_ns() - self.last_in_use.load(Relaxed) < LISTEN_AFTER_NS
    }

    /// Übernimmt die gespeicherte Lautstärke des verbundenen Handys.
    pub fn apply_volume(&self) {
        let id = self.phone.lock().unwrap().as_ref().map(|phone| phone.id.clone());
        let paired = self.store.config().paired;
        let db = paired.iter().find(|p| Some(&p.id) == id.as_ref()).map_or(0.0, |p| p.gain_db);
        self.volume.store(10f32.powf(db / 20.0).to_bits(), Relaxed);
    }

    pub fn set_gain(&self, id: &str, db: f32) {
        let db = if db.is_finite() { db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB) } else { 0.0 };
        self.store.update(|config| {
            config.paired.iter_mut().filter(|p| p.id == id).for_each(|p| p.gain_db = db);
        });
        self.apply_volume();
    }

    pub fn rename(&self, id: &str, name: &str) {
        let name = clean_name(name);
        if !name.is_empty() {
            self.store.update(|config| {
                config.paired.iter_mut().filter(|p| p.id == id).for_each(|p| p.name = name.clone());
            });
        }
    }

    /// Paketdauer + Netz + Puffer + Audioblock. Die Aufnahmeverzögerung im Handy ist nicht enthalten.
    pub fn latency_ms(&self) -> f32 {
        let frame = FRAME as f32 * 1000.0 / RATE as f32;
        let network = self.rtt_us.load(Relaxed) as f32 / 2000.0;
        frame + network + self.engine.delay_us.load(Relaxed) as f32 / 1000.0
    }

    pub fn status(&self) -> Status {
        let config = self.store.config();
        let connected = self.phone.lock().unwrap().clone();
        let live = connected.is_some();
        let (phone_id, name) = connected.map(|phone| (phone.id, phone.name)).unzip();
        // Der am PC vergebene Name geht vor.
        let given = config.paired.iter().find(|p| Some(&p.id) == phone_id.as_ref()).map(|p| p.name.clone());
        let phone = given.or(name);
        let ratio = self.engine.ratio_ppm.load(Relaxed) as i32;
        Status {
            enabled: config.enabled,
            muted: self.muted.load(Relaxed),
            microphone_ready: self.sink_ready.load(Relaxed),
            in_use: self.in_use.load(Relaxed),
            level_percent: self.level() * 100.0,
            latency_ms: if live { self.latency_ms() } else { 0.0 },
            buffer_target_ms: self.engine.target_us.load(Relaxed) as f32 / 1000.0,
            loss_percent: self.loss_permille.load(Relaxed) as f32 / 10.0,
            clock_drift_ppm: if live && ratio > 0 { ratio - 1_000_000 } else { 0 },
            packets_received: self.received.load(Relaxed),
            packets_lost: self.engine.lost.load(Relaxed),
            packets_late: self.engine.late.load(Relaxed),
            pairing: self.pairing.lock().unwrap().as_ref().is_some_and(|(_, until)| Instant::now() < *until),
            on_demand: config.on_demand,
            autostart: crate::launch::autostart(),
            listening: live && self.listening(),
            paired: config
                .paired
                .into_iter()
                .map(|p| Device { id: p.id, name: p.name, gain_db: p.gain_db })
                .collect(),
            phone,
            phone_id,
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

    /// Macht einen noch offenen Kopplungscode ungültig.
    pub fn cancel_pairing(&self) {
        *self.pairing.lock().unwrap() = None;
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

/// Gerätename ohne Steuerzeichen und in vernünftiger Länge.
pub fn clean_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(40).collect()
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
