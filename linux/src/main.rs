mod engine;
mod ipc;
mod launch;
mod protocol;
mod server;
mod shared;
mod sim;
mod sink;
mod store;
#[cfg(target_os = "linux")]
mod tray;

use shared::{Shared, Status};
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

const HELP: &str = "\
AirMic – das Android-Handy als kabelloses Mikrofon

  airmic [run]          Empfänger starten (Tray-Symbol und virtuelles Mikrofon)
  airmic window         Fenster öffnen
  airmic pair           QR-Code zum Koppeln eines Handys anzeigen
  airmic status         Zustand und Messwerte (--json für Skripte)
  airmic mute|unmute    Mikrofon stummschalten
  airmic on|off         Empfänger ein- oder ausschalten
  airmic on-demand on|off     Handymikrofon nur öffnen, wenn ein Programm zuhört
  airmic rename <ID> <NAME>   Handy umbenennen (IDs stehen in 'airmic status')
  airmic gain <ID> <DEZIBEL>  Lautstärke eines Handys, -20 bis 20
  airmic unpair <ID>    Kopplung aufheben
  airmic quit           Laufenden Empfänger beenden

Fehlersuche:
  airmic run --sink null|wav:DATEI   ohne PipeWire laufen lassen
  airmic sim CODE [SEKUNDEN]         Handy mit Testton simulieren";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // Rust ignoriert SIGPIPE; `airmic status | head` würde deshalb mit einer Panik enden. Der
    // Empfänger selbst braucht das Ignorieren, er darf an einer toten Verbindung nicht sterben.
    #[cfg(target_os = "linux")]
    if !matches!(args.as_slice(), [] | ["run", ..] | ["sim", ..]) {
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    let result = match args.as_slice() {
        [] | ["run"] => run(None),
        ["run", "--sink", sink] => run(Some(sink)),
        ["pair"] => pair(),
        ["status"] => status(),
        ["status", "--json"] => ipc::ask("status").map(|reply| println!("{reply}")).map_err(text),
        ["mute" | "unmute" | "on" | "off" | "quit"] => ipc::ask(args[0]).map(|_| ()).map_err(text),
        ["window"] => launch::open_window(&[], None).map_err(|error| format!("Fenster nicht verfügbar: {error}")),
        ["on-demand", state @ ("on" | "off")] => tell(&format!("on-demand {state}")),
        ["rename", id, name @ ..] if !name.is_empty() => tell(&format!("rename {id} {}", name.join(" "))),
        ["gain", id, db] => tell(&format!("gain {id} {db}")),
        ["unpair", id] => ipc::ask(&format!("unpair {id}")).map(|_| ()).map_err(text),
        ["sim", code] => sim::run(code, 10).map_err(text),
        ["sim", code, seconds] => match seconds.parse() {
            Ok(seconds) => sim::run(code, seconds).map_err(text),
            Err(_) => Err(HELP.into()),
        },
        ["--version" | "-V"] => {
            println!("airmic {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => Err(HELP.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// Befehl ohne Ergebnis: alles außer „ok“ ist eine Fehlermeldung.
fn tell(command: &str) -> Result<(), String> {
    match ipc::ask(command).map_err(text)?.as_str() {
        "ok" => Ok(()),
        problem => Err(problem.into()),
    }
}

fn text(error: std::io::Error) -> String {
    error.to_string()
}

fn run(sink: Option<&str>) -> Result<(), String> {
    let store = store::Store::open(store::config_home().join("airmic")).map_err(text)?;
    let shared = Arc::new(Shared::new(store));
    ipc::serve(shared.clone()).map_err(text)?;
    let (packets, input) = rtrb::RingBuffer::new(512);
    let engine = engine::Engine::new(input, shared.engine.clone(), shared.muted.clone(), shared.volume.clone());
    let engine = Arc::new(Mutex::new(engine));
    server::start(shared.clone(), packets).map_err(text)?;

    let state = shared.clone();
    let audio: Box<dyn FnOnce() -> Result<(), String> + Send> = match sink {
        Some("null") => Box::new(|| sink::run_test_sink(state, engine, None)),
        Some(other) => match other.strip_prefix("wav:") {
            Some(path) => {
                let path = path.to_string();
                Box::new(|| sink::run_test_sink(state, engine, Some(path)))
            }
            None => return Err(HELP.into()),
        },
        #[cfg(target_os = "linux")]
        None => Box::new(|| {
            sink::run_pipewire(state, engine);
            Ok(())
        }),
        #[cfg(not(target_os = "linux"))]
        None => return Err("Ein virtuelles Mikrofon gibt es bisher nur unter Linux. Zum Testen: --sink".into()),
    };
    let state = shared.clone();
    let audio = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let result = audio();
            state.quit.store(true, Relaxed);
            result
        })
        .map_err(text)?;

    #[cfg(target_os = "linux")]
    if sink.is_none() {
        tray::run(shared.clone());
    }
    let result = audio.join().map_err(|_| "Audio-Thread abgestürzt".to_string())?;
    // Dem Handy noch Bescheid geben, bevor der Prozess endet.
    std::thread::sleep(std::time::Duration::from_millis(400));
    result
}

fn pair() -> Result<(), String> {
    let code = ipc::ask("pair").map_err(text)?;
    let qr = qrcode::QrCode::new(&code).map_err(|error| error.to_string())?;
    let image = qr
        .render::<qrcode::render::unicode::Dense1x2>()
        .dark_color(qrcode::render::unicode::Dense1x2::Light)
        .light_color(qrcode::render::unicode::Dense1x2::Dark)
        .build();
    println!("{image}\n\nIn der AirMic-App „Mit PC koppeln“ wählen und scannen (5 Minuten gültig).\n\n{code}");
    Ok(())
}

fn status() -> Result<(), String> {
    let reply = ipc::ask("status").map_err(text)?;
    let status: Status = serde_json::from_str(&reply)
        .map_err(|_| "Im Hintergrund läuft noch eine andere Version. Neu starten: airmic quit, dann airmic run")?;
    let yes = |value: bool| if value { "ja" } else { "nein" };
    println!("Empfänger aktiv:      {}", yes(status.enabled));
    println!("Virtuelles Mikrofon:  {}", if status.microphone_ready { "bereit" } else { "nicht angemeldet" });
    println!("Wird aufgenommen:     {}", yes(status.in_use));
    println!("Handy:                {}", status.phone.as_deref().unwrap_or("nicht verbunden"));
    println!("Mikrofon bei Bedarf:  {}", yes(status.on_demand));
    if status.phone.is_some() {
        println!("Handy nimmt auf:      {}", yes(status.listening && !status.muted));
        println!("Stumm:                {}", yes(status.muted));
        println!("Pegel:                {:.0} %", status.level_percent);
        println!("Latenz (geschätzt):   {:.0} ms, ohne Aufnahmeweg im Handy", status.latency_ms);
        println!("Pufferziel:           {:.0} ms", status.buffer_target_ms);
        println!("Paketverlust:         {:.1} %", status.loss_percent);
        println!("Taktausgleich:        {} ppm", status.clock_drift_ppm);
    }
    for device in status.paired {
        println!("Gekoppelt:            {} ({}), {:+.0} dB", device.name, device.id, device.gain_db);
    }
    Ok(())
}
