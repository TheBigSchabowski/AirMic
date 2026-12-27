//! Simuliertes Handy: sendet einen Testton über das echte Protokoll. Für Tests und Fehlersuche.

use crate::protocol::*;
use crate::store::sha256;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme, StreamOwned};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpStream, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Pinned {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if sha256(cert) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::General("fremdes Zertifikat".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, signature, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, signature, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// `code` ist der Text aus `airmic pair`. Jedes hundertste Paket geht absichtlich verloren.
pub fn run(code: &str, seconds: u64) -> io::Result<()> {
    let field = |name: &str| {
        let query = code.split_once('?').map_or("", |(_, query)| query);
        let found = query.split('&').find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='));
        found.map(str::to_string).ok_or_else(|| io::Error::other(format!("Feld {name} fehlt im Code")))
    };
    let provider = crypto_provider();
    let verifier = Pinned { fingerprint: field("fp")?, provider: provider.clone() };
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let port: u16 = field("p")?.parse().map_err(io::Error::other)?;
    let tcp = TcpStream::connect(("127.0.0.1", port))?;
    tcp.set_read_timeout(Some(Duration::from_secs(5)))?;
    let name = ServerName::try_from("airmic").expect("gültiger Name");
    let session = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    let mut tls = BufReader::new(StreamOwned::new(session, tcp));

    let send = |tls: &mut BufReader<StreamOwned<_, _>>, message: FromPhone| -> io::Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        tls.get_mut().write_all(&line)
    };
    let hello = FromPhone::Hello {
        proto: PROTO,
        device_id: "simulator".into(),
        name: "Simulator".into(),
        pair_token: Some(field("t")?),
        secret: None,
        muted: false,
        standby: false,
    };
    send(&mut tls, hello)?;
    let mut line = String::new();
    tls.read_line(&mut line)?;
    let FromPc::Welcome { session, key, udp_port, mut listen, .. } = serde_json::from_str(&line)? else {
        return Err(io::Error::other(line));
    };
    line.clear();
    let key: [u8; 32] = unb64(&key).and_then(|k| k.try_into().ok()).ok_or(io::ErrorKind::InvalidData)?;
    let cipher = AudioCipher::new(session, &key);
    let udp = UdpSocket::bind("0.0.0.0:0")?;
    udp.connect(("127.0.0.1", udp_port))?;
    tls.get_ref().sock.set_nonblocking(true)?;

    let start = Instant::now();
    let mut seq = 0u64;
    for tick in 0..seconds * 200 {
        let due = Duration::from_millis(tick * 5);
        std::thread::sleep(due.saturating_sub(start.elapsed()));
        match tls.read_line(&mut line) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => {
                print!("{:.2} s: {line}", start.elapsed().as_secs_f32());
                match serde_json::from_str(&line)? {
                    FromPc::Listen { active } => listen = active,
                    FromPc::Bye { .. } => return Ok(()),
                    _ => {}
                }
                line.clear();
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
        // Wie die App: Hört niemand zu, bleibt das Mikrofon aus und es geht nichts übers Netz.
        if listen {
            let samples = std::array::from_fn(|i| {
                let t = (seq * FRAME as u64 + i as u64) as f64 / RATE as f64;
                ((std::f64::consts::TAU * 440.0 * t).sin() * 16000.0) as i16
            });
            if seq % 100 != 99 {
                udp.send(&cipher.seal(seq, &samples))?;
            }
            seq += 1;
        }
        if tick % 400 == 399 {
            let t = start.elapsed().as_micros() as i64;
            send(&mut tls, FromPhone::Ping { t, rtt_us: 0 })?;
        }
    }
    send(&mut tls, FromPhone::Bye)
}
