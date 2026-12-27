//! Lokale Steuerung des laufenden Empfängers über einen Unix-Socket.

use crate::shared::Shared;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

fn socket_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("airmic.sock"),
        _ => crate::store::config_home().join("airmic/airmic.sock"),
    }
}

/// Startet die Steuerung. Fehler, wenn schon ein Empfänger läuft.
pub fn serve(shared: Arc<Shared>) -> io::Result<()> {
    let path = socket_path();
    if UnixStream::connect(&path).is_ok() {
        return Err(io::Error::other("AirMic läuft bereits"));
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new().name("ipc".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(&shared, stream);
        }
    })?;
    Ok(())
}

fn answer(shared: &Shared, stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(256)).read_line(&mut line)?;
    let (command, argument) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
    let reply = match command {
        "status" => serde_json::to_string(&shared.status())?,
        "pair" => shared.start_pairing(),
        "mute" | "unmute" => {
            shared.muted.store(command == "mute", Relaxed);
            "ok".into()
        }
        "on" | "off" => {
            shared.store.update(|config| config.enabled = command == "on");
            "ok".into()
        }
        "pair-cancel" => {
            shared.cancel_pairing();
            "ok".into()
        }
        "on-demand" => {
            shared.store.update(|config| config.on_demand = argument == "on");
            "ok".into()
        }
        "autostart" => match crate::launch::set_autostart(argument == "on") {
            Ok(()) => "ok".into(),
            Err(error) => format!("Autostart nicht geändert: {error}"),
        },
        "unpair" => {
            shared.unpair(argument);
            "ok".into()
        }
        "rename" => {
            let (id, name) = argument.split_once(' ').unwrap_or((argument, ""));
            shared.rename(id, name);
            "ok".into()
        }
        "gain" => match argument.split_once(' ').and_then(|(id, db)| Some((id, db.parse().ok()?))) {
            Some((id, db)) => {
                shared.set_gain(id, db);
                "ok".into()
            }
            None => "Aufruf: gain ID DEZIBEL".into(),
        },
        "quit" => {
            shared.quit.store(true, Relaxed);
            "ok".into()
        }
        _ => "unbekannter Befehl".into(),
    };
    writeln!(&stream, "{reply}")
}

pub fn ask(command: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket_path())
        .map_err(|_| io::Error::other("AirMic läuft nicht. Starten mit: airmic run"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    writeln!(stream, "{command}")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_string())
}
