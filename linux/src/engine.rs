//! Macht aus unregelmäßig eintreffenden Paketen einen gleichmäßigen 48-kHz-Strom.
//!
//! Läuft vollständig im Echtzeit-Callback des Audioservers: keine Allokation, keine Locks.
//! Die Zeit kommt immer als Parameter herein, dadurch lassen sich Stunden in Sekunden simulieren.
//!
//! Idee: Statt den Füllstand zu regeln (der mit jedem Paket springt), wird aus den Ankunftszeiten
//! der schnellsten Pakete eine Zeitachse des Handys geschätzt. Der Leseabstand zu dieser Achse
//! ist die Pufferlatenz. Ein sehr träger Regler hält ihn per Resampling auf dem Ziel und gleicht
//! damit auch auseinanderlaufende Audiotakte aus.

use crate::protocol::{FRAME, RATE};
use rtrb::Consumer;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

const FRAME_NS: i64 = FRAME as i64 * 1_000_000_000 / RATE as i64;
const SAMPLES_PER_MS: f64 = RATE as f64 / 1000.0;
/// 1,28 s Paketspeicher.
const SLOTS: usize = 256;
const HISTORY: usize = 512;
/// Überblendung nach einer Lücke.
const BLEND: usize = 96;
const CONCEAL_HOLD: usize = FRAME;
const CONCEAL_FADE: usize = 4 * FRAME;
const TAPS: usize = 16;
const PHASES: usize = 256;

/// Nach so langer Funkstille wird die Zeitachse neu aufgebaut.
const GAP_RESET_NS: i64 = 300_000_000;
/// Wurde so lange nichts abgeholt, ist Aufgestautes veraltet und darf nicht mehr erklingen.
const IDLE_RESET_NS: i64 = 200_000_000;
const MIN_BUCKETS: usize = 10;
const MIN_BUCKET_NS: i64 = 1_000_000_000;
/// 1-ms-Klassen der Ankunftsverzögerung.
const HIST_BINS: usize = 200;
const HIST_QUANTILE: f32 = 0.995;
/// Gedächtnis des Histogramms: rund 3000 Pakete, also 15 s.
const HIST_GROWTH: f32 = 1.0 + 1.0 / 3000.0;
const SAFETY_MS: f64 = 3.0;
const DEFAULT_JITTER_MS: usize = 15;

/// Regler: Abweichungen klingen mit etwa 3 s ab.
const TAU_S: f64 = 3.0;
const MAX_ADJUST: f64 = 0.004;
const MAX_DRIFT: f64 = 0.001;
/// Ab hier wird gesprungen, statt minutenlang schneller abzuspielen.
const JUMP_MS: f64 = 60.0;
/// Nach einem Neubeginn ist die Zeitachse erst grob bekannt. Dann lieber gleich nachrücken,
/// als sekundenlang mit unnötiger Verzögerung zu laufen.
const SETTLE_JUMP_MS: f64 = 8.0;
const SETTLE_NS: i64 = 1_500_000_000;

#[derive(Clone, Copy)]
pub struct Packet {
    pub session: u32,
    pub seq: u64,
    pub arrival_ns: i64,
    pub samples: [i16; FRAME],
}

/// Messwerte für Anzeige und Diagnose, vom Echtzeit-Thread geschrieben.
#[derive(Default)]
pub struct EngineStats {
    /// Geschätzte Verzögerung vom Eintreffen bis zur Übergabe, in Mikrosekunden.
    pub delay_us: AtomicU32,
    pub target_us: AtomicU32,
    /// Resampling-Abweichung in ppm + 1_000_000.
    pub ratio_ppm: AtomicU32,
    pub played: AtomicU64,
    pub lost: AtomicU64,
    pub late: AtomicU64,
    pub jumps: AtomicU64,
}

pub struct Engine {
    input: Consumer<Packet>,
    stats: Arc<EngineStats>,
    muted: Arc<AtomicBool>,
    /// Lautstärke als Faktor, als Bits eines f32.
    volume: Arc<AtomicU32>,
    gain: f32,

    slot_seq: Box<[u64; SLOTS]>,
    slots: Box<[[f32; FRAME]; SLOTS]>,

    session: Option<u32>,
    /// Höchste empfangene Paketnummer.
    head: u64,
    last_arrival: i64,
    last_begin: i64,
    /// Nächstes zu lesendes Sample auf der Achse des Handys.
    read: i64,
    needs_align: bool,
    settled_at: i64,

    min_delay: [i64; MIN_BUCKETS],
    min_index: usize,
    min_bucket_start: i64,
    hist: [f32; HIST_BINS],
    hist_weight: f32,
    hist_total: f32,

    level: Option<f64>,
    drift: f64,
    ratio: f64,

    history: [f32; HISTORY],
    history_pos: usize,
    concealing: bool,
    conceal_pos: usize,
    conceal_src: [f32; FRAME],
    blend: usize,

    coeffs: Box<[[f32; TAPS]; PHASES + 1]>,
    window: [f32; TAPS],
    window_pos: usize,
    frac: f64,
}

impl Engine {
    pub fn new(
        input: Consumer<Packet>,
        stats: Arc<EngineStats>,
        muted: Arc<AtomicBool>,
        volume: Arc<AtomicU32>,
    ) -> Self {
        let mut engine = Engine {
            input,
            stats,
            muted,
            volume,
            gain: 1.0,
            slot_seq: Box::new([u64::MAX; SLOTS]),
            slots: Box::new([[0.0; FRAME]; SLOTS]),
            session: None,
            head: 0,
            last_arrival: 0,
            last_begin: 0,
            read: 0,
            needs_align: false,
            settled_at: 0,
            min_delay: [i64::MAX; MIN_BUCKETS],
            min_index: 0,
            min_bucket_start: 0,
            hist: [0.0; HIST_BINS],
            hist_weight: 1.0,
            hist_total: 0.0,
            level: None,
            drift: 0.0,
            ratio: 1.0,
            history: [0.0; HISTORY],
            history_pos: 0,
            concealing: true,
            conceal_pos: CONCEAL_HOLD + CONCEAL_FADE,
            conceal_src: [0.0; FRAME],
            blend: BLEND,
            coeffs: sinc_table(),
            window: [0.0; TAPS],
            window_pos: 0,
            frac: 0.0,
        };
        // Vernünftiger Startwert, bis echte Messwerte da sind.
        engine.hist[DEFAULT_JITTER_MS] = 20.0;
        engine.hist_total = 20.0;
        engine
    }

    /// Einmal je Audio-Callback aufzurufen, vor [`Engine::fill`]. `frames` ist die Länge des ganzen
    /// Blocks: Alles darin muss jetzt schon da sein, auch wenn es erst später erklingt.
    pub fn begin(&mut self, now_ns: i64, frames: usize) {
        let block_ns = frames as i64 * 1_000_000_000 / RATE as i64;
        if now_ns - self.last_begin > IDLE_RESET_NS.max(3 * block_ns) {
            self.needs_align = true;
            self.history.fill(0.0);
            self.window.fill(0.0);
        }
        self.last_begin = now_ns;
        while let Ok(packet) = self.input.pop() {
            self.accept(&packet);
        }
        self.control(now_ns, frames);
    }

    /// Füllt `out` mit dem nächsten Stück Mono-Audio. Liefert ohne Handy Stille.
    pub fn fill(&mut self, out: &mut [f32]) {
        let volume = f32::from_bits(self.volume.load(Relaxed));
        let target = if self.muted.load(Relaxed) { 0.0 } else { volume };
        // Rampe über 5 ms, damit Stummschalten und Lautstärke nicht knacken.
        let step = volume.max(1.0) / FRAME as f32;
        for sample in out.iter_mut() {
            let value = self.next_resampled();
            self.gain += (target - self.gain).clamp(-step, step);
            *sample = soft_limit(value * self.gain);
        }
    }

    fn accept(&mut self, packet: &Packet) {
        let new_session = self.session != Some(packet.session);
        if new_session || packet.arrival_ns - self.last_arrival > GAP_RESET_NS {
            self.session = Some(packet.session);
            self.slot_seq.fill(u64::MAX);
            self.min_delay = [i64::MAX; MIN_BUCKETS];
            self.min_bucket_start = packet.arrival_ns;
            self.head = packet.seq;
            self.level = None;
            self.needs_align = true;
            if new_session {
                self.drift = 0.0;
            }
        }
        self.last_arrival = self.last_arrival.max(packet.arrival_ns);
        self.head = self.head.max(packet.seq);

        let delay = packet.arrival_ns - packet.seq as i64 * FRAME_NS;
        while packet.arrival_ns - self.min_bucket_start >= MIN_BUCKET_NS {
            self.min_bucket_start += MIN_BUCKET_NS;
            self.min_index = (self.min_index + 1) % MIN_BUCKETS;
            self.min_delay[self.min_index] = i64::MAX;
        }
        let bucket = &mut self.min_delay[self.min_index];
        *bucket = (*bucket).min(delay);
        self.count_jitter((delay - self.fastest()) / 1_000_000);

        if !self.needs_align && ((packet.seq + 1) * FRAME as u64) as i64 <= self.read {
            self.stats.late.fetch_add(1, Relaxed);
            return;
        }
        let slot = packet.seq as usize % SLOTS;
        self.slot_seq[slot] = packet.seq;
        for (dst, src) in self.slots[slot].iter_mut().zip(&packet.samples) {
            *dst = *src as f32 / 32768.0;
        }
    }

    fn fastest(&self) -> i64 {
        self.min_delay.iter().copied().min().unwrap_or(i64::MAX)
    }

    fn count_jitter(&mut self, ms: i64) {
        // Wachsendes Gewicht statt Abwerten aller Klassen: gleiche Wirkung, ein Bruchteil der Arbeit.
        self.hist_weight *= HIST_GROWTH;
        self.hist[ms.clamp(0, HIST_BINS as i64 - 1) as usize] += self.hist_weight;
        self.hist_total += self.hist_weight;
        if self.hist_weight > 1e6 {
            let scale = 1.0 / self.hist_weight;
            self.hist.iter_mut().for_each(|bin| *bin *= scale);
            self.hist_total = self.hist.iter().sum();
            self.hist_weight = 1.0;
        }
    }

    /// Gewünschter Leseabstand in Samples.
    fn target(&self) -> f64 {
        let limit = self.hist_total * (1.0 - HIST_QUANTILE);
        let mut above = 0.0;
        let mut ms = 0;
        for bin in (0..HIST_BINS).rev() {
            above += self.hist[bin];
            if above > limit {
                ms = bin + 1;
                break;
            }
        }
        (ms as f64 + SAFETY_MS) * SAMPLES_PER_MS
    }

    fn control(&mut self, now_ns: i64, frames: usize) {
        let fastest = self.fastest();
        if self.session.is_none() || fastest == i64::MAX {
            return;
        }
        let target = self.target();
        let available = (now_ns - fastest) as f64 * RATE as f64 / 1e9;
        let measured = available - (self.read + frames as i64) as f64;
        if self.needs_align {
            self.read += (measured - target) as i64;
            self.needs_align = false;
            self.settled_at = now_ns + SETTLE_NS;
            self.level = Some(target);
            self.start_blend();
        } else {
            let dt = frames as f64 / RATE as f64;
            let level = self.level.unwrap_or(measured);
            let level = level + (measured - level) * (dt / (0.3 + dt));
            let error = level - target;
            self.level = Some(level);
            let jump = if now_ns < self.settled_at { SETTLE_JUMP_MS } else { JUMP_MS };
            if error > jump * SAMPLES_PER_MS {
                self.read += error as i64;
                self.level = Some(target);
                self.stats.jumps.fetch_add(1, Relaxed);
                self.start_blend();
            } else {
                let gain = 1.0 / (RATE as f64 * TAU_S);
                let wanted = error * gain + self.drift;
                if wanted.abs() < MAX_ADJUST {
                    let integral = error * gain / (4.0 * TAU_S) * dt;
                    self.drift = (self.drift + integral).clamp(-MAX_DRIFT, MAX_DRIFT);
                }
                self.ratio = 1.0 + wanted.clamp(-MAX_ADJUST, MAX_ADJUST);
            }
        }
        let delay = self.level.unwrap_or(0.0) + frames as f64;
        let to_us = 1e6 / RATE as f64;
        self.stats.delay_us.store((delay * to_us).max(0.0) as u32, Relaxed);
        self.stats.target_us.store((target * to_us) as u32, Relaxed);
        self.stats.ratio_ppm.store((self.ratio * 1e6) as u32, Relaxed);
    }

    fn next_resampled(&mut self) -> f32 {
        self.frac += self.ratio;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            let sample = self.next_sample();
            self.window[self.window_pos] = sample;
            self.window_pos = (self.window_pos + 1) % TAPS;
        }
        let phase = self.frac * PHASES as f64;
        let index = phase as usize;
        let mix = (phase - index as f64) as f32;
        let (a, b) = (&self.coeffs[index], &self.coeffs[index + 1]);
        let mut sum = 0.0;
        for tap in 0..TAPS {
            let sample = self.window[(self.window_pos + tap) % TAPS];
            sum += sample * (a[tap] + (b[tap] - a[tap]) * mix);
        }
        sum
    }

    /// Nächstes Sample im Takt des Handys, Lücken sind bereits überdeckt.
    fn next_sample(&mut self) -> f32 {
        if self.session.is_none() {
            return 0.0;
        }
        let packet = self.read.div_euclid(FRAME as i64);
        let offset = self.read.rem_euclid(FRAME as i64) as usize;
        let slot = packet.rem_euclid(SLOTS as i64) as usize;
        let present = packet >= 0 && self.slot_seq[slot] == packet as u64;

        let out = if present {
            self.concealing = false;
            self.read += 1;
            if offset == FRAME - 1 {
                self.stats.played.fetch_add(1, Relaxed);
            }
            let real = self.slots[slot][offset];
            if self.blend > 0 {
                let weight = self.blend as f32 / BLEND as f32;
                self.blend -= 1;
                real * (1.0 - weight) + self.conceal() * weight
            } else {
                real
            }
        } else {
            if !self.concealing {
                self.start_blend();
                self.concealing = true;
            }
            let lost = packet >= 0 && (packet as u64) < self.head;
            // Noch nicht da und der Puffer ist ohnehin zu knapp: warten statt überspringen.
            // So wächst er genau dann, wenn es sowieso schon eine Lücke gibt.
            let short = self.level.is_some_and(|level| level < self.target_cached());
            let active = self.conceal_pos < CONCEAL_HOLD + CONCEAL_FADE;
            if !lost && short && active {
                self.level = self.level.map(|level| level + 1.0);
            } else {
                self.read += 1;
                if lost && offset == FRAME - 1 {
                    self.stats.lost.fetch_add(1, Relaxed);
                }
            }
            self.conceal()
        };
        self.history[self.history_pos] = out;
        self.history_pos = (self.history_pos + 1) % HISTORY;
        out
    }

    fn target_cached(&self) -> f64 {
        self.stats.target_us.load(Relaxed) as f64 * RATE as f64 / 1e6
    }

    /// Merkt sich das zuletzt Gespielte; ab hier wird daraus weitergespielt bzw. übergeblendet.
    fn start_blend(&mut self) {
        for (age, dst) in self.conceal_src.iter_mut().enumerate() {
            *dst = self.history[(self.history_pos + HISTORY - 1 - age) % HISTORY];
        }
        self.conceal_pos = 0;
        self.blend = BLEND;
    }

    /// Ersatzton: die letzten 5 ms, vor und zurück gespiegelt (dadurch stetig), dann ausgeblendet.
    fn conceal(&mut self) -> f32 {
        let pos = self.conceal_pos;
        if pos >= CONCEAL_HOLD + CONCEAL_FADE {
            return 0.0;
        }
        self.conceal_pos += 1;
        let cycle = pos % (2 * FRAME);
        let index = if cycle < FRAME { cycle } else { 2 * FRAME - 1 - cycle };
        let fade = pos.saturating_sub(CONCEAL_HOLD) as f32 / CONCEAL_FADE as f32;
        self.conceal_src[index] * (1.0 - fade)
    }
}

/// Oberhalb von 80 % sanft begrenzen statt hart abschneiden, wie in der App.
fn soft_limit(value: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let size = value.abs();
    if size <= KNEE {
        return value;
    }
    let over = (size - KNEE) / (1.0 - KNEE);
    (KNEE + (1.0 - KNEE) * over / (1.0 + over)).copysign(value)
}

/// Fensterfunktion-gewichteter Sinc für Bruchteil-Verzögerungen zwischen zwei Samples.
fn sinc_table() -> Box<[[f32; TAPS]; PHASES + 1]> {
    let mut table = Box::new([[0.0f32; TAPS]; PHASES + 1]);
    let beta = 7.0;
    for (phase, row) in table.iter_mut().enumerate() {
        let frac = phase as f64 / PHASES as f64;
        let mut values = [0.0f64; TAPS];
        for (tap, value) in values.iter_mut().enumerate() {
            let x = tap as f64 - (TAPS as f64 / 2.0 - 1.0) - frac;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
            };
            let edge = (x / (TAPS as f64 / 2.0)).clamp(-1.0, 1.0);
            *value = sinc * bessel_i0(beta * (1.0 - edge * edge).sqrt()) / bessel_i0(beta);
        }
        let sum: f64 = values.iter().sum();
        for (dst, value) in row.iter_mut().zip(values) {
            *dst = (value / sum) as f32;
        }
    }
    table
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..30 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtrb::{Producer, RingBuffer};
    use std::collections::BinaryHeap;

    const QUANTUM: usize = 256;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    struct Sim {
        engine: Engine,
        stats: Arc<EngineStats>,
        muted: Arc<AtomicBool>,
        volume: Arc<AtomicU32>,
        tx: Producer<Packet>,
        rng: Rng,
        now: f64,
        next_seq: u64,
        queue: BinaryHeap<std::cmp::Reverse<(i64, u64)>>,
        /// Takt des Handys relativ zum PC.
        ppm: f64,
        jitter_ms: f64,
        loss: f64,
        silent: bool,
        phone_time: f64,
        tone_hz: f64,
        quantum: usize,
    }

    impl Sim {
        fn new() -> Self {
            let (tx, rx) = RingBuffer::new(512);
            let stats = Arc::new(EngineStats::default());
            let muted = Arc::new(AtomicBool::new(false));
            let volume = Arc::new(AtomicU32::new(1f32.to_bits()));
            Sim {
                engine: Engine::new(rx, stats.clone(), muted.clone(), volume.clone()),
                stats,
                muted,
                volume,
                tx,
                rng: Rng(0x1234_5678_9abc_def1),
                now: 1e9,
                next_seq: 0,
                queue: BinaryHeap::new(),
                ppm: 0.0,
                jitter_ms: 0.0,
                loss: 0.0,
                silent: false,
                phone_time: 1e9,
                tone_hz: 440.0,
                quantum: QUANTUM,
            }
        }

        fn step(&mut self) -> Vec<f32> {
            self.now += self.quantum as f64 * 1e9 / RATE as f64;
            while self.phone_time <= self.now {
                if !self.silent {
                    if self.rng.next() >= self.loss {
                        let delay = 2e6 + self.rng.next() * self.jitter_ms * 1e6;
                        let at = (self.phone_time + delay) as i64;
                        self.queue.push(std::cmp::Reverse((at, self.next_seq)));
                    }
                    self.next_seq += 1;
                }
                self.phone_time += FRAME_NS as f64 / (1.0 + self.ppm * 1e-6);
            }
            while let Some(&std::cmp::Reverse((at, seq))) = self.queue.peek() {
                if at as f64 > self.now {
                    break;
                }
                self.queue.pop();
                let mut samples = [0i16; FRAME];
                for (i, s) in samples.iter_mut().enumerate() {
                    let t = (seq * FRAME as u64 + i as u64) as f64 / RATE as f64;
                    *s = ((std::f64::consts::TAU * self.tone_hz * t).sin() * 16000.0) as i16;
                }
                let _ = self.tx.push(Packet { session: 1, seq, arrival_ns: at, samples });
            }
            let mut out = vec![0.0; self.quantum];
            self.engine.begin(self.now as i64, self.quantum);
            out.chunks_mut(QUANTUM).for_each(|part| self.engine.fill(part));
            out
        }

        fn run(&mut self, seconds: f64) -> Vec<f32> {
            let steps = (seconds * RATE as f64 / self.quantum as f64) as usize;
            (0..steps).flat_map(|_| self.step()).collect()
        }

        fn delay_ms(&self) -> f64 {
            self.stats.delay_us.load(Relaxed) as f64 / 1000.0
        }

        fn lost(&self) -> u64 {
            self.stats.lost.load(Relaxed)
        }
    }

    /// Größter Sprung zwischen Nachbarsamples; ein 440-Hz-Sinus dieser Lautstärke schafft ~0,028.
    fn max_step(audio: &[f32]) -> f32 {
        audio.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn silent_without_phone() {
        let mut sim = Sim::new();
        sim.silent = true;
        assert!(sim.run(1.0).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn clean_stream_is_clean() {
        let mut sim = Sim::new();
        sim.run(20.0);
        let audio = sim.run(5.0);
        assert!(max_step(&audio) < 0.030, "{}", max_step(&audio));
        assert!(audio.iter().fold(0.0f32, |a, b| a.max(b.abs())) > 0.45);
        assert!(sim.delay_ms() < 12.0, "{} ms", sim.delay_ms());
        assert_eq!(sim.lost(), 0);
    }

    #[test]
    fn large_audio_blocks_lose_nothing() {
        for quantum in [64, 1024, 2048, 8192] {
            let mut sim = Sim::new();
            sim.quantum = quantum;
            sim.jitter_ms = 5.0;
            sim.run(20.0);
            let late = sim.stats.late.load(Relaxed);
            let audio = sim.run(20.0);
            assert!(max_step(&audio) < 0.030, "Block {quantum}");
            assert_eq!(sim.stats.late.load(Relaxed), late, "Block {quantum}");
        }
    }

    fn eight_hours(ppm: f64) {
        let mut sim = Sim::new();
        sim.ppm = ppm;
        sim.jitter_ms = 8.0;
        sim.run(60.0);
        let before = sim.delay_ms();
        let jumps = sim.stats.jumps.load(Relaxed);
        for _ in 0..8 * 60 {
            let audio = sim.run(60.0);
            assert!(max_step(&audio) < 0.032, "Knacken");
        }
        let after = sim.delay_ms();
        assert!((after - before).abs() < 3.0, "{before} -> {after} ms");
        assert_eq!(sim.stats.jumps.load(Relaxed), jumps);
        assert_eq!(sim.lost(), 0);
    }

    // Zwei Tests statt einer Schleife, damit sie parallel laufen.
    #[test]
    fn eight_hours_with_slow_phone_clock() {
        eight_hours(-150.0);
    }

    #[test]
    fn eight_hours_with_fast_phone_clock() {
        eight_hours(150.0);
    }

    #[test]
    fn packet_loss_is_concealed_without_clicks() {
        let mut sim = Sim::new();
        sim.loss = 0.02;
        sim.run(10.0);
        let audio = sim.run(30.0);
        assert!(sim.lost() > 50);
        // Harte Lücken wären Sprünge bis 0,49.
        assert!(max_step(&audio) < 0.06, "{}", max_step(&audio));
    }

    #[test]
    fn buffer_grows_and_shrinks_with_jitter() {
        let mut sim = Sim::new();
        sim.run(30.0);
        let calm = sim.delay_ms();
        sim.jitter_ms = 40.0;
        sim.run(30.0);
        let rough = sim.delay_ms();
        assert!(rough > calm + 25.0, "{calm} -> {rough}");
        let missing = sim.stats.late.load(Relaxed);
        sim.run(30.0);
        assert!(sim.stats.late.load(Relaxed) - missing < 60);
        sim.jitter_ms = 0.0;
        sim.run(120.0);
        assert!(sim.delay_ms() < calm + 5.0, "bleibt bei {}", sim.delay_ms());
    }

    #[test]
    fn recovers_after_wifi_dropout() {
        let mut sim = Sim::new();
        sim.jitter_ms = 5.0;
        sim.run(20.0);
        let before = sim.delay_ms();
        sim.silent = true;
        let gap = sim.run(5.0);
        assert!(gap[RATE as usize..].iter().all(|s| *s == 0.0), "Lücke muss still sein");
        sim.silent = false;
        let audio = sim.run(1.0);
        assert!(max_step(&audio) < 0.06);
        assert!(audio[RATE as usize / 2..].iter().any(|s| s.abs() > 0.4));
        assert!((sim.delay_ms() - before).abs() < 5.0);
    }

    #[test]
    fn nothing_stale_after_a_recording_pause() {
        let mut sim = Sim::new();
        sim.run(5.0);
        // Niemand nimmt auf, das Handy sendet noch 1 s weiter und geht dann.
        for seq in 0..200 {
            let at = sim.now as i64 + seq * FRAME_NS;
            let seq = sim.next_seq + seq as u64;
            sim.tx.push(Packet { session: 1, seq, arrival_ns: at, samples: [16000; FRAME] }).unwrap();
        }
        sim.now += 2e9;
        sim.phone_time = sim.now;
        sim.silent = true;
        assert!(sim.run(2.0).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn backlog_after_unmute_does_not_linger() {
        let mut sim = Sim::new();
        sim.jitter_ms = 5.0;
        sim.run(20.0);
        let before = sim.delay_ms();
        sim.silent = true;
        sim.run(2.0);
        sim.silent = false;
        // Beim Anlaufen liefert das Handy die ersten 40 ms verspätet in einem Schwung.
        for _ in 0..8 {
            let at = sim.now as i64;
            let packet = Packet { session: 1, seq: sim.next_seq, arrival_ns: at, samples: [0; FRAME] };
            sim.tx.push(packet).unwrap();
            sim.next_seq += 1;
        }
        sim.run(2.0);
        assert!(sim.delay_ms() < before + 8.0, "{before} -> {}", sim.delay_ms());
    }

    #[test]
    fn mute_fades_to_silence() {
        let mut sim = Sim::new();
        sim.run(5.0);
        sim.muted.store(true, Relaxed);
        let audio = sim.run(1.0);
        assert!(max_step(&audio) < 0.035);
        assert!(audio[QUANTUM * 4..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn volume_scales_without_clipping() {
        let peak = |audio: &[f32]| audio.iter().fold(0f32, |peak, s| peak.max(s.abs()));
        let mut sim = Sim::new();
        sim.run(5.0);
        let normal = peak(&sim.run(1.0));
        sim.volume.store(0.5f32.to_bits(), Relaxed);
        sim.run(0.5);
        assert!((peak(&sim.run(1.0)) / normal - 0.5).abs() < 0.02);
        sim.volume.store(8f32.to_bits(), Relaxed);
        sim.run(0.5);
        let loud = peak(&sim.run(1.0));
        assert!(loud > 0.9 && loud < 1.0, "{loud}");
    }

    #[test]
    fn high_tones_survive_resampling() {
        let mut sim = Sim::new();
        sim.ppm = 100.0;
        sim.tone_hz = 12_000.0;
        sim.run(20.0);
        let audio = sim.run(2.0);
        let rms = (audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32).sqrt();
        let expected = 16000.0 / 32768.0 / 2f32.sqrt();
        assert!((rms / expected - 1.0).abs() < 0.03, "{}", rms / expected);
    }
}
