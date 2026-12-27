//! Netzwerkseite: Auffindbarkeit (mDNS), Steuerkanal (TLS) und Audioempfang (UDP).

use crate::engine::Packet;
use crate::protocol::*;
use crate::shared::{AudioSession, Phone, Shared, clean_name, host_name, now_ns};
use crate::store::{Paired, sha256};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

const MAX_LINE: usize = 8 * 1024;
const LOGIN_TIME: Duration = Duration::from_secs(8);
const PHONE_TIMEOUT: Duration = Duration::from_secs(7);
const MAX_CONNECTIONS: usize = 16;
/// So oft schaut eine Verbindung nach, ob sich am PC etwas geändert hat.
const POLL: Duration = Duration::from_millis(100);
/// Schneller, solange das Handymikrofon auf ein Programm wartet: Diese Zeit fehlt am Satzanfang.
const POLL_IDLE: Duration = Duration::from_millis(20);

pub fn start(shared: Arc<Shared>, packets: rtrb::Producer<Packet>) -> io::Result<()> {
    let port = shared.store.config().port;
    let in_use = |error: io::Error| io::Error::other(format!("Port {port}: {error}"));
    let udp = UdpSocket::bind(("0.0.0.0", port)).map_err(in_use)?;
    let tcp = TcpListener::bind(("0.0.0.0", port)).map_err(in_use)?;
    let tls = tls_config(&shared)?;

    let state = shared.clone();
    thread::Builder::new().name("audio-udp".into()).spawn(move || receive(state, udp, packets))?;
    let state = shared.clone();
    thread::Builder::new().name("control".into()).spawn(move || accept(state, tcp, tls))?;
    thread::Builder::new().name("mdns".into()).spawn(move || announce(shared, port))?;
    Ok(())
}

fn tls_config(shared: &Shared) -> io::Result<Arc<ServerConfig>> {
    let identity = &shared.store.identity;
    let cert = CertificateDer::from(identity.cert.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
    let provider = crypto_provider();
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .and_then(|builder| builder.with_no_client_auth().with_single_cert(vec![cert], key))
        .map_err(io::Error::other)?;
    Ok(Arc::new(config))
}

/// Container- und VM-Netze, in denen kein Handy sein kann.
fn is_virtual(interface: &str) -> bool {
    ["docker", "br-", "veth", "virbr", "lxc", "podman", "vmnet"].iter().any(|p| interface.starts_with(p))
}

pub fn local_addresses() -> Vec<String> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.is_loopback() && !is_virtual(&interface.name))
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !ip.is_link_local() => Some(ip.to_string()),
            _ => None,
        })
        .take(4)
        .collect()
}

/// Hält den mDNS-Eintrag passend zum Ein-/Ausschalter.
fn announce(shared: Arc<Shared>, port: u16) {
    let mut daemon: Option<ServiceDaemon> = None;
    loop {
        let wanted = shared.enabled() && !shared.quit.load(Relaxed);
        if wanted && daemon.is_none() {
            daemon = register(&shared, port)
                .inspect_err(|error| eprintln!("Automatische Erkennung nicht verfügbar: {error}"))
                .ok();
        } else if !wanted && let Some(running) = daemon.take() {
            let _ = running.shutdown();
        }
        thread::sleep(Duration::from_millis(if wanted && daemon.is_none() { 5000 } else { 500 }));
    }
}

fn register(shared: &Shared, port: u16) -> mdns_sd::Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    daemon.disable_interface(IfKind::IPv6)?;
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if is_virtual(&interface.name) {
            daemon.disable_interface(interface.name.as_str())?;
        }
    }
    let id = shared.store.identity.id();
    let name = host_name();
    // Die Kennung im Namen verhindert Kollisionen gleichnamiger Rechner.
    let instance = format!("{name} {}", &id[..4]);
    let host = format!("airmic-{}.local.", id.to_lowercase().replace('_', "-"));
    let info = ServiceInfo::new(SERVICE, &instance, &host, "", port, &[("id", id.as_str()), ("v", "1")][..])?
        .enable_addr_auto();
    daemon.register(info)?;
    Ok(daemon)
}

fn receive(shared: Arc<Shared>, socket: UdpSocket, mut packets: rtrb::Producer<Packet>) {
    let mut buffer = [0u8; 2048];
    loop {
        let length = match socket.recv(&mut buffer) {
            Ok(length) => length,
            Err(_) => {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
        };
        let arrival_ns = now_ns();
        let mut audio = shared.audio.lock().unwrap();
        let Some(session) = audio.as_mut() else { continue };
        let Some((seq, samples)) = session.cipher.open(&mut buffer[..length]) else { continue };
        if !session.replay.accept(seq) {
            continue;
        }
        shared.received.fetch_add(1, Relaxed);
        let peak = samples.iter().map(|s| s.unsigned_abs() as u32).max().unwrap_or(0);
        shared.meter(peak as f32 / 32768.0);
        // Voll ist die Schlange nur, wenn gerade niemand aufnimmt.
        let _ = packets.push(Packet { session: session.cipher.session, seq, arrival_ns, samples });
    }
}

fn accept(shared: Arc<Shared>, listener: TcpListener, tls: Arc<ServerConfig>) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            thread::sleep(Duration::from_millis(50));
            continue;
        };
        if !shared.enabled() || open.load(Relaxed) >= MAX_CONNECTIONS {
            continue;
        }
        open.fetch_add(1, Relaxed);
        let (shared, tls, guard) = (shared.clone(), tls.clone(), CountGuard(open.clone()));
        let _ = thread::Builder::new().name("phone".into()).spawn(move || {
            let _guard = guard;
            // Abbrüche sind im WLAN normal, das Handy verbindet sich selbst neu.
            let _ = Connection::new(stream, tls).and_then(|connection| serve(&shared, connection));
        });
    }
}

struct CountGuard(Arc<AtomicUsize>);

impl Drop for CountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

struct Connection {
    tls: StreamOwned<ServerConnection, TcpStream>,
    pending: Vec<u8>,
}

impl Connection {
    fn new(stream: TcpStream, config: Arc<ServerConfig>) -> io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(POLL))?;
        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
        let session = ServerConnection::new(config).map_err(io::Error::other)?;
        Ok(Connection { tls: StreamOwned::new(session, stream), pending: Vec::new() })
    }

    /// Nächste Nachricht, oder `None`, wenn innerhalb der Wartezeit keine kam.
    fn receive(&mut self) -> io::Result<Option<FromPhone>> {
        loop {
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                return Ok(Some(serde_json::from_slice(&line)?));
            }
            if self.pending.len() > MAX_LINE {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut chunk = [0u8; 1024];
            match self.tls.read(&mut chunk) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(length) => self.pending.extend_from_slice(&chunk[..length]),
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn send(&mut self, message: &FromPc) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.tls.write_all(&line)?;
        self.tls.flush()
    }

    fn refuse(&mut self, code: &str) -> io::Result<()> {
        self.send(&FromPc::Error { code: code.into() })
    }
}

fn serve(shared: &Shared, mut connection: Connection) -> io::Result<()> {
    let started = Instant::now();
    let hello = loop {
        if let Some(message) = connection.receive()? {
            break message;
        }
        if started.elapsed() > LOGIN_TIME {
            return Err(ErrorKind::TimedOut.into());
        }
    };
    let FromPhone::Hello { proto, device_id, name, pair_token, secret, muted, standby } = hello else {
        return connection.refuse("bad_request");
    };
    if proto != PROTO {
        return connection.refuse("version");
    }
    if device_id.is_empty() || device_id.len() > 64 {
        return connection.refuse("bad_request");
    }
    let name = clean_name(&name);

    let new_secret = if let Some(token) = pair_token {
        if !shared.redeem_pairing(&token) {
            return connection.refuse("pairing_invalid");
        }
        let secret = b64(&random::<32>());
        let secret_sha256 = sha256(secret.as_bytes());
        shared.store.update(|config| match config.paired.iter_mut().find(|p| p.id == device_id) {
            // Neu gekoppelt: Name und Lautstärke behalten, das alte Geheimnis gilt nicht mehr.
            Some(known) => known.secret_sha256 = secret_sha256,
            None => {
                let (id, name) = (device_id.clone(), name.clone());
                config.paired.push(Paired { id, name, secret_sha256, gain_db: 0.0 });
            }
        });
        Some(secret)
    } else {
        let hash = sha256(secret.unwrap_or_default().as_bytes());
        let known = shared.store.config().paired.iter().any(|p| p.id == device_id && p.secret_sha256 == hash);
        if !known {
            return connection.refuse("unpaired");
        }
        // Ein Ersatzmikrofon nimmt niemandem den Platz weg, es fragt später wieder.
        if standby && shared.phone.lock().unwrap().as_ref().is_some_and(|phone| phone.id != device_id) {
            return connection.refuse("busy");
        }
        None
    };

    let key = random::<32>();
    let session = u32::from_be_bytes(random());
    // Springt ein Ersatzmikrofon von selbst ein, bleibt eine Stummschaltung am PC bestehen.
    if muted || !standby {
        shared.muted.store(muted, Relaxed);
    }
    *shared.audio.lock().unwrap() =
        Some(AudioSession { cipher: AudioCipher::new(session, &key), replay: ReplayFilter::new() });
    // Ersetzt eine etwaige alte Sitzung; deren Thread bemerkt das und beendet sich.
    *shared.phone.lock().unwrap() = Some(Phone { session, id: device_id, name });
    shared.apply_volume();
    let listen = shared.listening();
    let result = connection
        .send(&FromPc::Welcome {
            name: host_name(),
            udp_port: shared.store.config().port,
            session,
            key: b64(&key),
            secret: new_secret,
            listen,
        })
        .and_then(|()| talk(shared, &mut connection, session, muted, listen));

    let mut phone = shared.phone.lock().unwrap();
    if phone.as_ref().is_some_and(|phone| phone.session == session) {
        *phone = None;
        *shared.audio.lock().unwrap() = None;
        shared.loss_permille.store(0, Relaxed);
    }
    result
}

fn talk(
    shared: &Shared,
    connection: &mut Connection,
    session: u32,
    muted: bool,
    mut listen: bool,
) -> io::Result<()> {
    connection.tls.sock.set_read_timeout(Some(if listen { POLL } else { POLL_IDLE }))?;
    let mut phone_muted = muted;
    let mut last_seen = Instant::now();
    let mut counted = (shared.engine.played.load(Relaxed), shared.engine.lost.load(Relaxed));
    loop {
        match connection.receive()? {
            Some(FromPhone::Ping { t, rtt_us }) => {
                last_seen = Instant::now();
                shared.rtt_us.store(rtt_us.min(2_000_000), Relaxed);
                let now = (shared.engine.played.load(Relaxed), shared.engine.lost.load(Relaxed));
                let (played, lost) = (now.0 - counted.0, now.1 - counted.1);
                counted = now;
                let permille = lost * 1000 / (played + lost).max(1);
                shared.loss_permille.store(permille as u32, Relaxed);
                connection.send(&FromPc::Pong {
                    t,
                    latency_ms: shared.latency_ms(),
                    loss_percent: permille as f32 / 10.0,
                    in_use: shared.in_use.load(Relaxed),
                })?;
            }
            Some(FromPhone::Muted { muted }) => {
                phone_muted = muted;
                shared.muted.store(muted, Relaxed);
            }
            Some(FromPhone::Bye) => return Ok(()),
            Some(FromPhone::Hello { .. }) => return Err(ErrorKind::InvalidData.into()),
            None => {}
        }
        // Ab hier: Änderungen, die vom PC ausgehen.
        let (current, id) = match shared.phone.lock().unwrap().as_ref() {
            Some(phone) => (phone.session, phone.id.clone()),
            None => return Ok(()),
        };
        if current != session {
            return connection.send(&FromPc::Bye { code: "replaced".into() });
        }
        if !shared.enabled() || shared.quit.load(Relaxed) {
            return connection.send(&FromPc::Bye { code: "disabled".into() });
        }
        if !shared.store.config().paired.iter().any(|p| p.id == id) {
            return connection.send(&FromPc::Bye { code: "unpaired".into() });
        }
        let wanted = shared.listening();
        if wanted != listen {
            listen = wanted;
            connection.send(&FromPc::Listen { active: listen })?;
            connection.tls.sock.set_read_timeout(Some(if listen { POLL } else { POLL_IDLE }))?;
        }
        let muted = shared.muted.load(Relaxed);
        if muted != phone_muted {
            phone_muted = muted;
            connection.send(&FromPc::SetMuted { muted })?;
        }
        if last_seen.elapsed() > PHONE_TIMEOUT {
            return Err(ErrorKind::TimedOut.into());
        }
    }
}
