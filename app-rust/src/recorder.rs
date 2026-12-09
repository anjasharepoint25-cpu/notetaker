//! Live recording.
//!
//! Modes:
//!   offline - microphone only (everyone is in the room)
//!   online  - microphone (you) + computer sound (people on the call)
//!   hybrid  - microphone (people in the room) + computer sound (people online)
//!
//! Mac: runs the small Swift recorder (the only way to get the computer's sound).
//! Windows: records with cpal; the computer's sound comes from WASAPI loopback.

use crate::pipeline;
use crate::store::{self, Meta};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Debug)]
pub struct RecordingError(pub String);

impl std::fmt::Display for RecordingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(target_os = "windows")]
const EXT: &str = "wav";
#[cfg(not(target_os = "windows"))]
const EXT: &str = "caf";

/// (kind, file stem, source label) per mode
pub fn tracks(mode: &str) -> Option<Vec<(&'static str, String, &'static str)>> {
    let t = |kind: &'static str, label: &'static str| (kind, format!("{kind}.{EXT}"), label);
    Some(match mode {
        "offline" => vec![t("mic", "")],
        "online" => vec![t("mic", "Me"), t("system", "Online")],
        "hybrid" => vec![t("mic", "Room"), t("system", "Online")],
        _ => return None,
    })
}

fn message(code: &str) -> Option<String> {
    let (settings, mic_pane, sys_pane) = if cfg!(target_os = "windows") {
        ("Settings → Privacy & security", "Microphone", "")
    } else {
        ("System Settings → Privacy & Security", "Microphone", "Screen & System Audio Recording")
    };
    Some(match code {
        "mic_permission" => format!(
            "The app is not allowed to use the microphone. Open {settings} → {mic_pane}, turn on Notetaker, then quit Notetaker and open it again."
        ),
        "system_permission" => format!(
            "The app is not allowed to record the computer's sound yet. Open {settings} → {sys_pane}, turn on Notetaker, then quit Notetaker and open it again."
        ),
        "no_mic" => "No microphone was found. Plug one in or check the sound settings.".into(),
        "no_output" => "No speaker or headphone output was found to record the computer's sound from.".into(),
        _ => return None,
    })
}

const START_TIMEOUT: Duration = Duration::from_secs(90); // a permission prompt may be showing

#[derive(Default)]
struct State {
    started: bool,
    finished: bool,
    levels: Map<String, Value>,
    seconds: f64,
    error: Option<String>,
    warnings: Vec<String>,
}

type Shared = Arc<(Mutex<State>, Condvar)>;

fn with<R>(s: &Shared, f: impl FnOnce(&mut State) -> R) -> R {
    let r = f(&mut s.0.lock().unwrap_or_else(|e| e.into_inner()));
    s.1.notify_all();
    r
}

/// Report an error event: before the start it fails the start, after it is a warning.
fn report(s: &Shared, code: &str, fallback: &str) {
    let text = message(code).unwrap_or_else(|| fallback.to_string());
    with(s, |st| if st.started { st.warnings.push(text) } else { st.error = Some(text) });
}

struct Recording {
    meeting_id: String,
    mode: String,
    language: String,
    state: Shared,
    stop: Box<dyn FnOnce() + Send>,
}

static CURRENT: Mutex<Option<Recording>> = Mutex::new(None);

pub fn start(title: &str, mode: &str, language: &str) -> Result<String, RecordingError> {
    let mut current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if current.is_some() {
        return Err(RecordingError("A recording is already running.".into()));
    }
    let tracks = tracks(mode).ok_or_else(|| RecordingError("Unknown recording mode.".into()))?;
    let title = match title.trim() {
        "" => "Meeting",
        t => t,
    };
    let fail = |e: anyhow::Error| RecordingError(format!("The recording could not start: {e}"));
    let meeting_id = store::new_meeting_id(title);
    let folder = store::meeting_dir(&meeting_id).map_err(fail)?;
    std::fs::create_dir_all(&folder).map_err(|e| fail(e.into()))?;
    let mut meta = Meta::new();
    for (k, v) in [
        ("id", json!(meeting_id)),
        ("title", json!(title)),
        ("date", json!(store::now_string())),
        ("source_file", Value::Null),
        ("mode", json!(mode)),
        ("tracks", json!(tracks.iter().map(|(_, f, l)| json!({"file": f, "label": l})).collect::<Vec<_>>())),
        ("language", json!(language)),
        ("glossary", json!(store::read_glossary())),
        ("status", json!("recording")),
        ("progress", json!(0.0)),
        ("message", json!("Recording…")),
        ("error", Value::Null),
    ] {
        meta.insert(k.into(), v);
    }
    store::write_meta(&meeting_id, &meta).map_err(fail)?;

    let state: Shared = Arc::default();
    let files: Vec<(&str, PathBuf)> = tracks.iter().map(|(k, f, _)| (*k, folder.join(f))).collect();
    let stop = match backend::launch(&files, state.clone()) {
        Ok(stop) => stop,
        Err(e) => {
            let _ = store::update_meta(&meeting_id, &[("status", json!("error")), ("error", json!(e.0))]);
            return Err(e);
        }
    };
    // wait until it has started, failed or ended
    let (lock, cvar) = &*state;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (guard, _) = cvar
        .wait_timeout_while(guard, START_TIMEOUT, |st| !st.started && !st.finished && st.error.is_none())
        .unwrap_or_else(|e| e.into_inner());
    let problem = guard.error.clone().or_else(|| {
        (guard.finished || !guard.started).then(|| "The recording could not start.".to_string())
    });
    drop(guard);
    if let Some(problem) = problem {
        stop();
        let _ = store::update_meta(&meeting_id, &[("status", json!("error")), ("error", json!(problem))]);
        return Err(RecordingError(problem));
    }
    *current = Some(Recording {
        meeting_id: meeting_id.clone(),
        mode: mode.into(),
        language: language.into(),
        state,
        stop,
    });
    Ok(meeting_id)
}

/// Stop the recording, save the files, and start writing the minutes.
pub fn stop() -> Result<String, RecordingError> {
    let rec = CURRENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .ok_or_else(|| RecordingError("Nothing is being recorded.".into()))?;
    (rec.stop)();
    let seconds = with(&rec.state, |st| st.seconds);
    let folder = store::meeting_dir(&rec.meeting_id).map_err(|e| RecordingError(e.to_string()))?;
    let tracks = tracks(&rec.mode)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, f, l)| (folder.join(f), l.to_string()))
        .collect();
    let _ = store::update_meta(&rec.meeting_id, &[("duration", json!(seconds))]);
    pipeline::start_processing(&rec.meeting_id, tracks, &rec.language);
    Ok(rec.meeting_id)
}

pub fn status() -> Value {
    let info = {
        let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        current.as_ref().map(|rec| {
            let st = rec.state.0.lock().unwrap_or_else(|e| e.into_inner());
            (rec.meeting_id.clone(), rec.mode.clone(), st.finished, st.seconds, st.levels.clone(), st.warnings.clone())
        })
    };
    let Some((id, mode, finished, seconds, levels, warnings)) = info else {
        return json!({"active": false});
    };
    if finished {
        // the recorder stopped by itself: keep what was saved
        let _ = stop();
        return json!({"active": false});
    }
    let title = store::read_meta(&id).ok().and_then(|m| m.get("title").cloned()).unwrap_or(json!("Meeting"));
    json!({"active": true, "id": id, "title": title, "mode": mode, "seconds": seconds, "levels": levels, "warnings": warnings})
}

pub fn is_active() -> bool {
    CURRENT.lock().map(|c| c.is_some()).unwrap_or(false)
}

/// Recordings cut off when the app closed: process whatever was saved.
pub fn recover_interrupted() {
    for meta in store::list_meetings() {
        if meta.get("status").and_then(|s| s.as_str()) != Some("recording") {
            continue;
        }
        let Some(id) = meta.get("id").and_then(|i| i.as_str()) else { continue };
        let Ok(folder) = store::meeting_dir(id) else { continue };
        let tracks = meta
            .get("tracks")
            .and_then(|t| t.as_array())
            .map(|ts| {
                ts.iter()
                    .filter_map(|t| {
                        Some((folder.join(t.get("file")?.as_str()?), t.get("label")?.as_str()?.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let lang = meta.get("language").and_then(|l| l.as_str()).unwrap_or("id").to_string();
        pipeline::start_processing(id, tracks, &lang);
    }
}

pub fn permission_check() -> Value {
    backend::permission_check()
}

// ---------------------------------------------------------------- Mac

#[cfg(not(target_os = "windows"))]
mod backend {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    pub fn recorder_path() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("NOTETAKER_RECORDER") {
            return Some(PathBuf::from(p));
        }
        let mut candidates = vec![];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("notetaker-recorder"));
                candidates.push(dir.join("../Resources/notetaker-recorder"));
            }
        }
        candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bin/notetaker-recorder"));
        candidates.into_iter().find(|p| p.exists())
    }

    pub fn launch(files: &[(&str, PathBuf)], state: Shared) -> Result<Box<dyn FnOnce() + Send>, RecordingError> {
        let exe = recorder_path().ok_or_else(|| {
            RecordingError("The recorder is missing from the app. Please reinstall Notetaker.".into())
        })?;
        let mut cmd = Command::new(exe);
        for (kind, path) in files {
            cmd.arg(format!("--{kind}")).arg(path);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| RecordingError(format!("The recorder could not start: {e}")))?;
        let stdout = child.stdout.take().expect("piped");
        let reader_state = state.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                match event.get("event").and_then(|e| e.as_str()) {
                    Some("started") => with(&reader_state, |st| st.started = true),
                    Some("level") => with(&reader_state, |st| {
                        st.seconds = event.get("seconds").and_then(|s| s.as_f64()).unwrap_or(0.0);
                        st.levels = ["mic", "system"]
                            .iter()
                            .filter_map(|k| Some((k.to_string(), event.get(*k)?.clone())))
                            .collect();
                    }),
                    Some("error") => report(
                        &reader_state,
                        event.get("code").and_then(|c| c.as_str()).unwrap_or(""),
                        event.get("message").and_then(|m| m.as_str()).unwrap_or("Recording failed"),
                    ),
                    _ => {}
                }
            }
            with(&reader_state, |st| st.finished = true);
        });
        Ok(Box::new(move || {
            if matches!(child.try_wait(), Ok(None)) {
                // SIGINT lets the recorder close the files properly
                let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                }
            }
            let _ = child.wait();
            let (lock, cvar) = &*state;
            let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let _ = cvar.wait_timeout_while(guard, Duration::from_secs(5), |st| !st.finished);
        }))
    }

    pub fn permission_check() -> Value {
        let Some(exe) = recorder_path() else {
            return json!({"mic": "missing", "system": "missing"});
        };
        let out = Command::new(exe).arg("--check").stderr(Stdio::null()).output();
        let parsed = out.ok().and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            serde_json::from_str::<Value>(text.trim().lines().last()?).ok()
        });
        match parsed {
            Some(d) if d.get("mic").is_some() && d.get("system").is_some() => {
                json!({"mic": d["mic"].as_str().unwrap_or("unknown"), "system": d["system"].as_str().unwrap_or("unknown")})
            }
            _ => json!({"mic": "unknown", "system": "unknown"}),
        }
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(target_os = "windows")]
mod backend {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::mpsc;
    use std::time::Instant;

    type Writer = Arc<Mutex<Option<hound::WavWriter<std::io::BufWriter<std::fs::File>>>>>;

    fn open(device: &cpal::Device, kind: &'static str, path: &PathBuf, state: &Shared, loopback: bool)
        -> Result<(cpal::Stream, Writer), String> {
        let config = if loopback { device.default_output_config() } else { device.default_input_config() }
            .map_err(|e| e.to_string())?;
        // Mono 16-bit at the device's own rate: small enough that the 4 GB a WAV
        // file can hold lasts about 12 hours at 48 kHz (the device's own
        // 32-bit multi-channel format filled it in about 1.5 hours).
        let channels = config.channels().max(1) as usize;
        let rate = config.sample_rate().0;
        crate::store::log(&format!("{kind}: {rate} Hz, {channels} channel(s), {:?}", config.sample_format()));
        let spec = hound::WavSpec { channels: 1, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let writer: Writer = Arc::new(Mutex::new(Some(hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?)));
        let (w, s) = (writer.clone(), state.clone());
        let full_state = state.clone();
        let err_state = state.clone();
        let mut written: u64 = 0;
        let mut full = false;
        let mut on_data = move |data: &[f32]| {
            let mono = super::to_mono_i16(data, channels);
            if !full && written + 2 * mono.len() as u64 > super::MAX_WAV_BYTES {
                full = true;
                let hours = super::MAX_WAV_BYTES as f64 / (2.0 * rate as f64 * 3600.0);
                report(&full_state, "", &format!(
                    "This recording reached the longest Notetaker can save in one go (about {hours:.0} hours); \
                     the rest was not recorded. Stop and start a new recording to go on."
                ));
            }
            if !full {
                if let Ok(mut guard) = w.lock() {
                    if let Some(wr) = guard.as_mut() {
                        for x in &mono {
                            let _ = wr.write_sample(*x);
                        }
                    }
                }
                written += 2 * mono.len() as u64;
            }
            let rms = (data.iter().map(|x| x * x).sum::<f32>() / data.len().max(1) as f32).sqrt();
            with(&s, |st| {
                st.levels.insert(kind.into(), json!(rms));
            });
        };
        let on_err = move |e: cpal::StreamError| report(&err_state, "", &format!("Recording problem: {e}"));
        let stream_config: cpal::StreamConfig = config.config();
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(&stream_config, move |d: &[f32], _: &_| on_data(d), on_err, None),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &stream_config,
                move |d: &[i16], _: &_| on_data(&d.iter().map(|x| *x as f32 / 32768.0).collect::<Vec<_>>()),
                on_err,
                None,
            ),
            other => return Err(format!("Unsupported sound format {other:?}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok((stream, writer))
    }

    pub fn launch(files: &[(&str, PathBuf)], state: Shared) -> Result<Box<dyn FnOnce() + Send>, RecordingError> {
        let files: Vec<(String, PathBuf)> = files.iter().map(|(k, p)| (k.to_string(), p.clone())).collect();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let thread_state = state.clone();
        // cpal streams can't move between threads, so one thread owns them
        std::thread::spawn(move || {
            let host = cpal::default_host();
            let mut held = vec![];
            for (kind, path) in &files {
                let kind: &'static str = if kind == "mic" { "mic" } else { "system" };
                let (device, loopback, missing) = if kind == "mic" {
                    (host.default_input_device(), false, "no_mic")
                } else {
                    (host.default_output_device(), true, "no_output")
                };
                let Some(device) = device else {
                    report(&thread_state, missing, "");
                    break;
                };
                match open(&device, kind, path, &thread_state, loopback) {
                    Ok(pair) => held.push(pair),
                    Err(e) => {
                        let code = if kind == "mic" && e.to_lowercase().contains("access") { "mic_permission" } else { "" };
                        report(&thread_state, code, &format!("The recording could not start: {e}"));
                        break;
                    }
                }
            }
            if held.len() == files.len() {
                with(&thread_state, |st| st.started = true);
                let began = Instant::now();
                while stop_rx.recv_timeout(Duration::from_millis(250)).is_err() {
                    with(&thread_state, |st| st.seconds = began.elapsed().as_secs_f64());
                }
            }
            for (stream, writer) in held {
                drop(stream);
                if let Some(w) = writer.lock().ok().and_then(|mut g| g.take()) {
                    let _ = w.finalize();
                }
            }
            with(&thread_state, |st| st.finished = true);
            let _ = done_tx.send(());
        });
        Ok(Box::new(move || {
            let _ = stop_tx.send(());
            let _ = done_rx.recv_timeout(Duration::from_secs(10));
        }))
    }

    pub fn permission_check() -> Value {
        let host = cpal::default_host();
        let mic = if host.default_input_device().is_some() { "granted" } else { "missing" };
        let system = if host.default_output_device().is_some() { "granted" } else { "missing" };
        json!({"mic": mic, "system": system})
    }
}

/// A WAV file can hold at most 4 GiB of sound; stop a little before that.
pub const MAX_WAV_BYTES: u64 = 4_000_000_000;

/// Interleaved samples from the device, averaged to one channel, as 16-bit.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn to_mono_i16(data: &[f32], channels: usize) -> Vec<i16> {
    data.chunks(channels.max(1))
        .map(|frame| {
            let v = frame.iter().sum::<f32>() / frame.len() as f32;
            (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
        })
        .collect()
}

/// The app is quitting: close the files properly but leave the meeting marked as
/// recording, so the next start processes whatever was saved.
pub fn shutdown() {
    if let Some(rec) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take() {
        (rec.stop)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_becomes_mono_16_bit() {
        assert_eq!(to_mono_i16(&[1.0, 0.0, -0.5, -0.5, 2.0, 2.0], 2), vec![16384, -16384, 32767]);
        assert_eq!(to_mono_i16(&[0.25, 0.25, 0.25, 0.25], 4), vec![8192]);
        assert_eq!(to_mono_i16(&[0.5], 1), vec![16384]);
    }
}
