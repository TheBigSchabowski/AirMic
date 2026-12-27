//! AirMic-Protokoll, Version 1. Beschreibung in `docs/PROTOKOLL.md`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

pub const PROTO: u32 = 1;
pub const DEFAULT_PORT: u16 = 47130;
pub const SERVICE: &str = "_airmic._tcp.local.";
pub const RATE: u32 = 48_000;
/// Samples je Paket: 5 ms Mono.
pub const FRAME: usize = 240;

pub const HEADER: usize = 16;
const TAG: usize = 16;
pub const PACKET: usize = HEADER + FRAME * 2 + TAG;
const CODEC_PCM16: u8 = 1;

/// Handy an PC.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromPhone {
    Hello {
        proto: u32,
        device_id: String,
        name: String,
        /// Einmal-Code aus dem QR-Code, nur beim Koppeln.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pair_token: Option<String>,
        /// Dauerhaftes Geheimnis aus einer früheren Kopplung.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        #[serde(default)]
        muted: bool,
        /// Ersatzmikrofon: übernimmt nur, wenn gerade kein anderes Gerät verbunden ist.
        #[serde(default)]
        standby: bool,
    },
    Ping {
        t: i64,
        #[serde(default)]
        rtt_us: u32,
    },
    Muted {
        muted: bool,
    },
    Bye,
}

/// PC an Handy.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromPc {
    Welcome {
        name: String,
        udp_port: u16,
        session: u32,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secret: Option<String>,
        /// Soll das Handy gleich aufnehmen? Siehe `Listen`.
        #[serde(default = "yes")]
        listen: bool,
    },
    /// Ein Programm hört zu (oder nicht mehr): Mikrofon öffnen oder schließen.
    /// Handys vor 0.2 kennen das nicht und nehmen immer auf.
    Listen {
        active: bool,
    },
    Error {
        code: String,
    },
    Pong {
        t: i64,
        latency_ms: f32,
        loss_percent: f32,
        in_use: bool,
    },
    SetMuted {
        muted: bool,
    },
    Bye {
        code: String,
    },
}

fn yes() -> bool {
    true
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    SystemRandom::new().fill(&mut bytes).expect("Zufallsgenerator des Systems");
    bytes
}

/// `ring` statt des Standardanbieters, weil es ohne CMake und Assembler-Werkzeuge baut.
/// Als veraltet markiert ist es nur wegen fehlender Post-Quanten-Verfahren; Android kann die auch nicht.
#[allow(deprecated)]
pub fn crypto_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// Ver- und Entschlüsselung der Audiopakete einer Sitzung.
pub struct AudioCipher {
    pub session: u32,
    key: LessSafeKey,
}

impl AudioCipher {
    pub fn new(session: u32, key: &[u8; 32]) -> Self {
        let key = UnboundKey::new(&AES_256_GCM, key).expect("32-Byte-Schlüssel");
        AudioCipher { session, key: LessSafeKey::new(key) }
    }

    /// Jeder Schlüssel gilt nur für eine Sitzung, die Paketnummer wiederholt sich darin nie.
    fn nonce(seq: u64) -> Nonce {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&seq.to_be_bytes());
        Nonce::assume_unique_for_key(nonce)
    }

    pub fn seal(&self, seq: u64, samples: &[i16; FRAME]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(PACKET);
        packet.extend_from_slice(&[b'A', b'M', PROTO as u8, CODEC_PCM16]);
        packet.extend_from_slice(&self.session.to_be_bytes());
        packet.extend_from_slice(&seq.to_be_bytes());
        let mut body: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.key
            .seal_in_place_append_tag(Self::nonce(seq), Aad::from(&packet[..HEADER]), &mut body)
            .expect("Verschlüsseln");
        packet.extend_from_slice(&body);
        packet
    }

    /// Prüft und entschlüsselt ein Paket. `None` bei allem, was nicht zu dieser Sitzung gehört.
    pub fn open(&self, packet: &mut [u8]) -> Option<(u64, [i16; FRAME])> {
        if packet.len() != PACKET || packet[..4] != [b'A', b'M', PROTO as u8, CODEC_PCM16] {
            return None;
        }
        let (header, body) = packet.split_at_mut(HEADER);
        if header[4..8] != self.session.to_be_bytes() {
            return None;
        }
        let seq = u64::from_be_bytes(header[8..16].try_into().ok()?);
        // Schützt die spätere Rechnung seq * FRAME_NS vor Überlauf (reicht für Jahrhunderte).
        if seq >= 1 << 40 {
            return None;
        }
        let plain = self.key.open_in_place(Self::nonce(seq), Aad::from(&*header), body).ok()?;
        let mut samples = [0i16; FRAME];
        for (dst, src) in samples.iter_mut().zip(plain.chunks_exact(2)) {
            *dst = i16::from_le_bytes([src[0], src[1]]);
        }
        Some((seq, samples))
    }
}

/// Lässt jede Paketnummer höchstens einmal durch.
pub struct ReplayFilter {
    seen: [u64; 1024],
    max: u64,
}

impl ReplayFilter {
    pub fn new() -> Self {
        ReplayFilter { seen: [u64::MAX; 1024], max: 0 }
    }

    pub fn accept(&mut self, seq: u64) -> bool {
        let slot = &mut self.seen[seq as usize % 1024];
        if seq + 1024 <= self.max || *slot == seq {
            return false;
        }
        *slot = seq;
        self.max = self.max.max(seq);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_roundtrip_and_tampering() {
        let cipher = AudioCipher::new(7, &[9; 32]);
        let samples = std::array::from_fn(|i| i as i16 * 100 - 12_000);
        let packet = cipher.seal(42, &samples);
        assert_eq!(packet.len(), PACKET);
        assert_eq!(cipher.open(&mut packet.clone()), Some((42, samples)));
        for index in [0, 5, 15, 20, PACKET - 1] {
            let mut bad = packet.clone();
            bad[index] ^= 1;
            assert!(cipher.open(&mut bad).is_none(), "Byte {index}");
        }
        assert!(AudioCipher::new(7, &[8; 32]).open(&mut packet.clone()).is_none());
        assert!(cipher.open(&mut packet[..100].to_vec()).is_none());
    }

    #[test]
    fn replays_are_dropped_reordering_is_not() {
        let mut filter = ReplayFilter::new();
        assert!(filter.accept(0));
        assert!(!filter.accept(0));
        assert!(filter.accept(5));
        assert!(filter.accept(3));
        assert!(!filter.accept(3));
        assert!(filter.accept(5000));
        assert!(!filter.accept(100));
    }
}
