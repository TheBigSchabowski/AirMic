//! Verbindung zum laufenden Empfänger über dessen Unix-Socket. Alles in einem eigenen Thread,
//! damit das Fenster nie auf den Empfänger wartet.

use serde::Deserialize;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(100);

#[derive(Clone, PartialEq, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub gain_db: f32,
}

/// Der Teil von `airmic status --json`, den das Fenster zeigt.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Status {
    pub enabled: bool,
    pub phone: Option<String>,
    pub phone_id: Option<String>,
    pub pairing: bool,
    pub on_demand: bool,
    pub autostart: bool,
    pub listening: bool,
    pub muted: bool,
    pub microphone_ready: bool,
    pub in_use: bool,
    pub level_percent: f32,
    pub latency_ms: f32,
    pub loss_percent: f32,
    pub paired: Vec<Device>,
}

pub enum Event {
    /// Stand, nachdem so viele Befehle ausgeführt waren.
    Status(u64, Status),
    /// Kopplungscode für das Handy.
    Code(String),
    /// Ein Befehl wurde abgelehnt.
    Problem(String),
    NotRunning,
    /// Es läuft noch ein Empfänger einer anderen Version, etwa nach einem Update.
    Outdated,
}

enum Order {
    Send(String),
    Start,
    Restart,
}

pub struct Client {
    orders: Sender<Order>,
    sent: std::cell::Cell<u64>,
}

impl Client {
    pub fn start() -> (Client, async_channel::Receiver<Event>) {
        let (orders, inbox) = channel();
        let (events, outbox) = async_channel::unbounded();
        std::thread::spawn(move || work(inbox, events));
        (Client { orders, sent: Default::default() }, outbox)
    }

    pub fn send(&self, command: impl Into<String>) {
        self.order(Order::Send(command.into()));
    }

    pub fn launch(&self) {
        self.order(Order::Start);
    }

    pub fn restart(&self) {
        self.order(Order::Restart);
    }

    /// Kennt dieser Stand schon alle abgeschickten Befehle? Sonst spränge ein eben
    /// umgelegter Schalter kurz zurück.
    pub fn is_current(&self, done: u64) -> bool {
        done >= self.sent.get()
    }

    fn order(&self, order: Order) {
        self.sent.set(self.sent.get() + 1);
        let _ = self.orders.send(order);
    }
}

fn work(inbox: Receiver<Order>, events: async_channel::Sender<Event>) {
    let mut done = 0;
    loop {
        match inbox.recv_timeout(POLL) {
            Ok(order) => {
                if let Some(event) = execute(order) {
                    let _ = events.send_blocking(event);
                }
                done += 1;
                // Erst alles Aufgelaufene abarbeiten, dann den Stand holen.
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let event = match ask("status") {
            Ok(reply) => match serde_json::from_str(&reply) {
                Ok(status) => Event::Status(done, status),
                Err(_) => Event::Outdated,
            },
            Err(_) => Event::NotRunning,
        };
        if events.send_blocking(event).is_err() {
            return;
        }
    }
}

fn execute(order: Order) -> Option<Event> {
    let command = match order {
        Order::Send(command) => command,
        Order::Start => return start().err().map(Event::Problem),
        Order::Restart => {
            let _ = ask("quit");
            let until = Instant::now() + Duration::from_secs(3);
            while ask("status").is_ok() && Instant::now() < until {
                std::thread::sleep(POLL);
            }
            // Der alte Prozess gibt den Port erst kurz nach dem Socket frei.
            std::thread::sleep(Duration::from_secs(1));
            return start().err().map(Event::Problem);
        }
    };
    match ask(&command) {
        Ok(code) if command == "pair" => Some(Event::Code(code)),
        Ok(reply) if reply == "ok" => None,
        Ok(problem) => Some(Event::Problem(problem)),
        Err(error) => Some(Event::Problem(error.to_string())),
    }
}

fn socket_path() -> PathBuf {
    let dir = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty()).map(PathBuf::from);
    if let Some(runtime) = dir("XDG_RUNTIME_DIR") {
        return runtime.join("airmic.sock");
    }
    let config = dir("XDG_CONFIG_HOME").or_else(|| Some(dir("HOME")?.join(".config")));
    config.unwrap_or_default().join("airmic/airmic.sock")
}

fn ask(command: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket_path())?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    writeln!(stream, "{command}")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_string())
}

/// Startet den Empfänger und wartet, bis er antwortet.
fn start() -> Result<(), String> {
    if ask("status").is_ok() {
        return Ok(());
    }
    let sibling = std::env::current_exe().ok().map(|own| own.with_file_name("airmic"));
    let program = sibling.filter(|path| path.exists()).unwrap_or_else(|| "airmic".into());
    let problem = |error: io::Error| format!("AirMic startet nicht: {error}");
    // Eine Datei statt einer Pipe: Die wäre zu, sobald das Fenster zugeht, und der Empfänger
    // würde an seiner nächsten Meldung scheitern.
    let log = socket_path().with_extension("log");
    let mut child = Command::new(program)
        .arg("run")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&log).map_err(problem)?)
        // Eigene Gruppe: Der Empfänger läuft weiter, wenn das Fenster zugeht.
        .process_group(0)
        .spawn()
        .map_err(problem)?;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if ask("status").is_ok() {
            std::thread::spawn(move || child.wait());
            return Ok(());
        }
        if let Ok(Some(_)) = child.try_wait() {
            let reason = std::fs::read_to_string(&log).unwrap_or_default();
            return Err(format!("AirMic startet nicht: {}", reason.lines().next().unwrap_or("unbekannter Grund")));
        }
        std::thread::sleep(POLL);
    }
    Err("AirMic antwortet nicht.".into())
}
