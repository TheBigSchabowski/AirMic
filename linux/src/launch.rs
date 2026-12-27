//! Fenster öffnen und Autostart ein- oder ausschalten.

use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Startet das Fenster (`airmic-window`), am liebsten das neben diesem Programm.
/// Mit `token` darf es unter Wayland auch nach vorne kommen.
pub fn open_window(arguments: &[&str], token: Option<String>) -> io::Result<()> {
    let sibling = std::env::current_exe().ok().map(|own| own.with_file_name("airmic-window"));
    let program = sibling.filter(|path| path.exists()).unwrap_or_else(|| "airmic-window".into());
    let token = token.map(|token| ("XDG_ACTIVATION_TOKEN", token));
    let mut child = Command::new(program).args(arguments).envs(token).stdin(Stdio::null()).spawn()?;
    // Abholen, sonst bleibt nach dem Schließen ein Zombie zurück.
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn autostart_file() -> PathBuf {
    crate::store::config_home().join("autostart/airmic.desktop")
}

pub fn autostart() -> bool {
    autostart_file().exists()
}

pub fn set_autostart(wanted: bool) -> io::Result<()> {
    let path = autostart_file();
    if !wanted {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(path.parent().expect("hat einen Ordner"))?;
    let program = std::env::current_exe()?;
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=AirMic\nComment=Handy als kabelloses Mikrofon\nExec=\"{}\" run\nIcon=audio-input-microphone\nX-GNOME-Autostart-enabled=true\n",
        program.display()
    );
    std::fs::write(path, entry)
}
