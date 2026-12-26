//! Audioausgabe. Unter Linux ein virtuelles PipeWire-Mikrofon, sonst Ersatz zum Testen.

use crate::engine::Engine;
use crate::protocol::RATE;
use crate::shared::{Shared, now_ns};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Holt das Audio im Takt der Systemuhr ab und schreibt es optional in eine WAV-Datei.
pub fn run_test_sink(shared: Arc<Shared>, engine: Arc<Mutex<Engine>>, wav: Option<String>) -> Result<(), String> {
    const BLOCK: usize = 256;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = match wav {
        Some(path) => Some(hound::WavWriter::create(&path, spec).map_err(|e| format!("{path}: {e}"))?),
        None => None,
    };
    shared.sink_ready.store(true, Relaxed);
    let start = now_ns();
    let mut blocks = 0i64;
    while !shared.quit.load(Relaxed) {
        blocks += 1;
        let due = start + blocks * BLOCK as i64 * 1_000_000_000 / RATE as i64;
        let wait = due - now_ns();
        if wait > 0 {
            std::thread::sleep(Duration::from_nanos(wait as u64));
        }
        let mut out = [0.0f32; BLOCK];
        let mut engine = engine.lock().unwrap();
        engine.begin(now_ns(), BLOCK);
        engine.fill(&mut out);
        drop(engine);
        if let Some(writer) = writer.as_mut() {
            for sample in out {
                writer.write_sample((sample * 32767.0) as i16).map_err(|e| e.to_string())?;
            }
        }
    }
    writer.map_or(Ok(()), |writer| writer.finalize().map_err(|e| e.to_string()))
}

/// Meldet das virtuelle Mikrofon an und hält es am Leben, auch über Neustarts von PipeWire hinweg.
#[cfg(target_os = "linux")]
pub fn run_pipewire(shared: Arc<Shared>, engine: Arc<Mutex<Engine>>) {
    pipewire::init();
    let mut last_error = String::new();
    while !shared.quit.load(Relaxed) {
        let result = pipewire_session(&shared, &engine);
        shared.sink_ready.store(false, Relaxed);
        shared.in_use.store(false, Relaxed);
        if let Err(error) = result {
            let error = error.to_string();
            if error != last_error {
                eprintln!("PipeWire nicht erreichbar, neuer Versuch läuft: {error}");
                last_error = error;
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(target_os = "linux")]
fn pipewire_session(shared: &Arc<Shared>, engine: &Arc<Mutex<Engine>>) -> Result<(), pipewire::Error> {
    use pipewire as pw;
    use pw::properties::properties;
    use pw::spa;
    use pw::stream::{StreamFlags, StreamState};

    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let mut props = properties! {
        *pw::keys::MEDIA_CLASS => "Audio/Source",
        *pw::keys::NODE_NAME => "airmic",
        *pw::keys::NODE_DESCRIPTION => "AirMic (Handy)",
        *pw::keys::NODE_NICK => "AirMic",
        *pw::keys::NODE_VIRTUAL => "true",
        *pw::keys::MEDIA_NAME => "AirMic",
        "device.icon-name" => "audio-input-microphone",
        // Weit unter echten Mikrofonen: AirMic wird nie ungefragt zum Standard.
        "priority.session" => "50",
        "priority.driver" => "1",
    };
    let latency = shared.store.config().node_latency.clone();
    if !latency.is_empty() {
        props.insert(*pw::keys::NODE_LATENCY, latency);
    }

    let stream = pw::stream::StreamBox::new(&core, "AirMic", props)?;
    let quit_loop = mainloop.downgrade();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, _res, message| {
            // Fehler am Core selbst heißen: Verbindung weg. Neu aufbauen.
            if id == pw::core::PW_ID_CORE {
                eprintln!("PipeWire-Verbindung beendet: {message}");
                if let Some(mainloop) = quit_loop.upgrade() {
                    mainloop.quit();
                }
            }
        })
        .register();

    let state_shared = shared.clone();
    let process_engine = engine.clone();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, _, new| {
            state_shared.sink_ready.store(matches!(new, StreamState::Paused | StreamState::Streaming), Relaxed);
            state_shared.in_use.store(new == StreamState::Streaming, Relaxed);
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let requested = buffer.requested() as usize;
            let Some(data) = buffer.datas_mut().first_mut() else { return };
            let Some(bytes) = data.data() else { return };
            let capacity = bytes.len() / 4;
            let frames = if requested == 0 { capacity.min(1024) } else { requested.min(capacity) };
            // Nur dieser Thread benutzt die Engine, das Lock ist also immer frei.
            if let Ok(mut engine) = process_engine.try_lock() {
                let mut block = [0.0f32; 256];
                let mut done = 0;
                engine.begin(now_ns(), frames);
                while done < frames {
                    let count = (frames - done).min(block.len());
                    engine.fill(&mut block[..count]);
                    for (dst, sample) in bytes[done * 4..].chunks_exact_mut(4).zip(&block[..count]) {
                        dst.copy_from_slice(&sample.to_le_bytes());
                    }
                    done += count;
                }
            } else {
                bytes[..frames * 4].fill(0);
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = 4;
            *chunk.size_mut() = (frames * 4) as u32;
        })
        .register()?;

    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let format = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: info.into(),
        }),
    )
    .expect("festes Audioformat")
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&format).expect("festes Audioformat")];

    // Bewusst ohne AUTOCONNECT: AirMic verdrahtet nichts selbst.
    stream.connect(
        spa::utils::Direction::Output,
        None,
        StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut params,
    )?;

    let quit_loop = mainloop.downgrade();
    let quit_shared = shared.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if quit_shared.quit.load(Relaxed)
            && let Some(mainloop) = quit_loop.upgrade()
        {
            mainloop.quit();
        }
    });
    let tick = Some(Duration::from_millis(250));
    timer.update_timer(tick, tick).into_result()?;
    mainloop.run();
    Ok(())
}
