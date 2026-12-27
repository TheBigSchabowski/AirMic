//! Dauerhafte Daten in `~/.config/airmic`: Einstellungen, gekoppelte Geräte, TLS-Identität.

use crate::protocol::{DEFAULT_PORT, b64, unb64};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Serialize, Deserialize)]
pub struct Paired {
    pub id: String,
    pub name: String,
    /// Nur der Hash: Wer diese Datei liest, kann sich damit nicht als Handy ausgeben.
    pub secret_sha256: String,
    /// Lautstärke am PC, zusätzlich zur Verstärkung in der App.
    #[serde(default)]
    pub gain_db: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub port: u16,
    /// Gewünschte PipeWire-Blockgröße, etwa "256/48000". Leer = AirMic redet nicht mit,
    /// damit das Audio-Interface seine Einstellung behält.
    pub node_latency: String,
    /// Das Handy nimmt nur auf, solange am PC ein Programm zuhört.
    pub on_demand: bool,
    pub paired: Vec<Paired>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            port: DEFAULT_PORT,
            node_latency: String::new(),
            on_demand: true,
            paired: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    cert: String,
    key: String,
}

pub struct Identity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}

impl Identity {
    pub fn fingerprint(&self) -> String {
        sha256(&self.cert)
    }

    /// Kurze, nicht geheime Kennung für die Suche im Netz.
    pub fn id(&self) -> String {
        self.fingerprint()[..16].to_string()
    }
}

pub struct Store {
    dir: PathBuf,
    config: Mutex<Config>,
    pub identity: Identity,
}

pub fn sha256(data: &[u8]) -> String {
    b64(digest(&SHA256, data).as_ref())
}

pub fn config_home() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => dir.into(),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"),
    }
}

impl Store {
    pub fn open(dir: PathBuf) -> io::Result<Store> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let config = read_json(&dir.join("config.json"))?.unwrap_or_default();
        let path = dir.join("identity.json");
        let identity = match read_json::<IdentityFile>(&path)? {
            Some(file) => match (unb64(&file.cert), unb64(&file.key)) {
                (Some(cert), Some(key)) => Identity { cert, key },
                _ => return Err(io::Error::other(format!("{} ist beschädigt", path.display()))),
            },
            None => {
                let made = rcgen::generate_simple_self_signed(vec!["airmic".to_string()])
                    .map_err(io::Error::other)?;
                let identity =
                    Identity { cert: made.cert.der().to_vec(), key: made.signing_key.serialize_der() };
                let file = IdentityFile { cert: b64(&identity.cert), key: b64(&identity.key) };
                write_json(&path, &file)?;
                identity
            }
        };
        Ok(Store { dir, config: Mutex::new(config), identity })
    }

    /// Kopie statt Lock, damit niemand es versehentlich über Netzwerkaufrufe hinweg hält.
    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut Config)) {
        let mut config = self.config.lock().unwrap();
        change(&mut config);
        if let Err(error) = write_json(&self.dir.join("config.json"), &*config) {
            eprintln!("Einstellungen nicht gespeichert: {error}");
        }
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map(Some)
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Schreibt erst daneben und benennt dann um, damit nie eine halbe Datei übrig bleibt.
fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temp)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.sync_all()?;
    std::fs::rename(temp, path)
}
