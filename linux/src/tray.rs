//! Tray-Symbol (StatusNotifierItem). GNOME braucht dafür die AppIndicator-Erweiterung.

use crate::launch;
use crate::protocol::{b64, random};
use crate::shared::{Shared, Status};
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem, Submenu};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

struct Tray {
    shared: Arc<Shared>,
    status: Status,
}

/// Läuft, bis AirMic beendet wird. Ohne Tray (z. B. per SSH) arbeitet der Empfänger trotzdem.
pub fn run(shared: Arc<Shared>) {
    let tray = Tray { status: visible(&shared), shared: shared.clone() };
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("Kein Tray-Symbol möglich ({error}). Steuerung über: airmic --help");
            return;
        }
    };
    let mut last = visible(&shared);
    while !shared.quit.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        let now = visible(&shared);
        if now != last {
            last = now.clone();
            handle.update(move |tray| tray.status = now);
        }
    }
    handle.shutdown().wait();
}

/// Status ohne die ständig zappelnden Messwerte, damit das Menü nicht dauernd neu aufgebaut wird.
fn visible(shared: &Shared) -> Status {
    let mut status = shared.status();
    status.latency_ms = (status.latency_ms / 5.0).round() * 5.0;
    status.loss_percent = status.loss_percent.round();
    status.level_percent = 0.0;
    status.buffer_target_ms = 0.0;
    status.clock_drift_ppm = 0;
    status.packets_received = 0;
    status.packets_lost = 0;
    status.packets_late = 0;
    status
}

impl Tray {
    fn headline(&self) -> String {
        let status = &self.status;
        match &status.phone {
            _ if !status.enabled => "Empfänger ausgeschaltet".into(),
            _ if !status.microphone_ready => "PipeWire nicht erreichbar".into(),
            Some(name) if status.muted => format!("{name} – stumm"),
            Some(name) => format!("{name} – verbunden"),
            None if status.paired.is_empty() => "Noch kein Handy gekoppelt".into(),
            None => "Wartet auf Handy".into(),
        }
    }

    fn color(&self) -> [u8; 3] {
        let status = &self.status;
        if !status.enabled {
            [140, 140, 140]
        } else if !status.microphone_ready {
            [214, 48, 49]
        } else if status.phone.is_some() {
            [39, 174, 96]
        } else {
            [241, 180, 15]
        }
    }

    fn act(&mut self, change: impl FnOnce(&Shared)) {
        change(&self.shared);
        self.status = visible(&self.shared);
    }
}

impl ksni::Tray for Tray {
    const MENU_ON_ACTIVATE: bool = false;

    /// Linksklick. Das Menü liegt auf der rechten Maustaste.
    fn activate(&mut self, _x: i32, _y: i32, token: Option<String>) {
        open_window(&[], token);
    }

    fn id(&self) -> String {
        "airmic".into()
    }

    fn title(&self) -> String {
        "AirMic".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "AirMic".into(), description: self.headline(), ..Default::default() }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22, 44, 64].into_iter().map(|size| icon(size, self.color(), self.status.muted)).collect()
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let status = &self.status;
        let info = |label: String| StandardItem { label, enabled: false, ..Default::default() }.into();
        let mut items = vec![
            StandardItem {
                label: "AirMic öffnen".into(),
                activate: Box::new(|_: &mut Self, _| {
                    open_window(&[], None);
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            info(self.headline()),
        ];
        if status.phone.is_some() {
            items.push(info(format!(
                "Latenz ca. {:.0} ms · Verlust {:.0} %",
                status.latency_ms, status.loss_percent
            )));
        }
        items.push(ksni::MenuItem::Separator);
        items.push(
            CheckmarkItem {
                label: "Empfänger aktiv".into(),
                checked: status.enabled,
                activate: Box::new(|tray: &mut Self, _| {
                    tray.act(|shared| shared.store.update(|config| config.enabled = !config.enabled))
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "Stummschalten".into(),
                checked: status.muted,
                enabled: status.phone.is_some(),
                activate: Box::new(|tray: &mut Self, _| {
                    tray.act(|shared| {
                        shared.muted.fetch_xor(true, Relaxed);
                    })
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(ksni::MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Handy koppeln …".into(),
                enabled: status.enabled,
                activate: Box::new(|tray: &mut Self, _| {
                    if open_window(&["--pair"], None) {
                        return;
                    }
                    // Ohne Fenster (z. B. nur das Programm kopiert) hilft der Browser aus.
                    let code = tray.shared.start_pairing();
                    std::thread::spawn(move || {
                        if let Err(error) = show_code(&code) {
                            eprintln!("Kopplungsseite nicht angezeigt ({error}). Alternative: airmic pair");
                        }
                    });
                }),
                ..Default::default()
            }
            .into(),
        );
        if !status.paired.is_empty() {
            items.push(
                Submenu {
                    label: "Kopplung aufheben".into(),
                    submenu: status
                        .paired
                        .iter()
                        .map(|device| {
                            let id = device.id.clone();
                            StandardItem {
                                label: device.name.clone(),
                                activate: Box::new(move |tray: &mut Self, _| {
                                    tray.act(|shared| shared.unpair(&id))
                                }),
                                ..Default::default()
                            }
                            .into()
                        })
                        .collect(),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(
            CheckmarkItem {
                label: "Beim Anmelden starten".into(),
                checked: status.autostart,
                activate: Box::new(|tray: &mut Self, _| {
                    if let Err(error) = launch::set_autostart(!launch::autostart()) {
                        eprintln!("Autostart nicht geändert: {error}");
                    }
                    tray.act(|_| {});
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(ksni::MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Beenden".into(),
                activate: Box::new(|tray: &mut Self, _| tray.shared.quit.store(true, Relaxed)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

fn open_window(arguments: &[&str], token: Option<String>) -> bool {
    launch::open_window(arguments, token).inspect_err(|error| eprintln!("Fenster nicht geöffnet: {error}")).is_ok()
}

/// Zeigt den QR-Code im Browser. Der Umweg über 127.0.0.1 ist nötig, weil Snap- und
/// Flatpak-Browser temporäre Dateien nicht lesen dürfen; der zufällige Pfad schützt den Code.
fn show_code(code: &str) -> std::io::Result<()> {
    let svg = qrcode::QrCode::new(code)
        .map_err(|error| std::io::Error::other(error.to_string()))?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(360, 360)
        .build();
    let svg = svg.split_once("?>").map_or(svg.as_str(), |(_, body)| body);
    let text = code.replace('&', "&amp;");
    let page = format!(
        "<!doctype html><html lang=de><meta charset=utf-8><title>AirMic koppeln</title>\
         <style>body{{font:18px system-ui;text-align:center;margin:6vh auto;max-width:32em;padding:0 1em;\
         background:#fff;color:#222}}code{{font-size:13px;word-break:break-all}}</style>\
         <h1>AirMic koppeln</h1><p>In der Handy-App „Mit PC koppeln“ wählen und diesen Code scannen.</p>\
         {svg}<p>Fünf Minuten gültig, nur einmal verwendbar.</p>\
         <details><summary>Code als Text</summary><code>{text}</code></details></html>"
    );
    let path = format!("/{}", b64(&random::<16>()));
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}{path}", listener.local_addr()?);
    Command::new("xdg-open").arg(&url).spawn()?.wait()?;

    let until = Instant::now() + Duration::from_secs(300);
    while Instant::now() < until {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(1)))?;
        let mut request = [0u8; 2048];
        let length = stream.read(&mut request).unwrap_or(0);
        let wanted = format!("GET {path} ");
        let (status, body) = if request[..length].starts_with(wanted.as_bytes()) {
            ("200 OK", page.as_str())
        } else {
            ("404 Not Found", "")
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    Ok(())
}

/// Farbige Scheibe mit weißem Mikrofon, bei Stummschaltung durchgestrichen. ARGB, wie von SNI verlangt.
fn icon(size: i32, [r, g, b]: [u8; 3], muted: bool) -> ksni::Icon {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    let capsule = |x: f32, y: f32, top: f32, bottom: f32, radius: f32| {
        (x * x + (y - y.clamp(top, bottom)).powi(2)).sqrt() - radius
    };
    for row in 0..size {
        for column in 0..size {
            let scale = 2.0 / size as f32;
            let x = (column as f32 + 0.5) * scale - 1.0;
            let y = (row as f32 + 0.5) * scale - 1.0;
            let cover = |distance: f32| (0.5 - distance / scale).clamp(0.0, 1.0);
            let disc = cover((x * x + y * y).sqrt() - 0.98);
            let mut white = cover(capsule(x, y, -0.35, 0.0, 0.2));
            if y > 0.0 {
                white = white.max(cover((capsule(x, y, -0.35, 0.02, 0.36)).abs() - 0.05));
            }
            white = white.max(cover((x.abs() - 0.05).max((y - 0.5).abs() - 0.12)));
            white = white.max(cover((x.abs() - 0.25).max((y - 0.63).abs() - 0.05)));
            if muted {
                let line = ((x - y) / std::f32::consts::SQRT_2).abs();
                let inside = (x * x + y * y).sqrt() - 0.8;
                white *= 1.0 - cover((line - 0.17).max(inside));
                white = white.max(cover((line - 0.08).max(inside)));
            }
            let mix = |c: u8| (c as f32 + (255.0 - c as f32) * white) as u8;
            data.extend_from_slice(&[(disc * 255.0) as u8, mix(r), mix(g), mix(b)]);
        }
    }
    ksni::Icon { width: size, height: size, data }
}
