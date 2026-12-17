//! Live recording.
//!
//! Modes:
//!   offline - microphone only (everyone is in the room)
//!   online  - microphone (you) + computer sound (people on the call)
//!   hybrid  - microphone (people in the room) + computer sound (people online)
//!
//! Mac: runs the small Swift recorder (the only way to get the computer's sound).
//! Windows: records with cpal; the computer's sound comes from WASAPI loopback.
//! The parts that don't need a sound device are in `capture.rs`, with their tests.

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
        "mic_silent" => format!(
            "Notetaker is getting only silence from the microphone. Check that it isn't muted, and that {settings} → {mic_pane} lets desktop apps use it."
        ),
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
    with(s, |st| {
        if !st.started {
            st.error = Some(text);
        } else if !st.warnings.contains(&text) {
            st.warnings.push(text);
        }
    });
}

struct Recording {
    meeting_id: String,
    mode: String,
    language: String,
    state: Shared,
    stop: Box<dyn FnOnce() + Send>,
}

static CURRENT: Mutex<Option<Recording>> = Mutex::new(None);

/// `mic` is the name of the microphone to use (Windows); `None` uses the default.
pub fn start(title: &str, mode: &str, language: &str, mic: Option<&str>) -> Result<String, RecordingError> {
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
        ("mic_device", json!(mic)),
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
    let stop = match backend::launch(&files, mic, state.clone()) {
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

/// The microphones that can be chosen (Windows), and which one is the default.
pub fn devices() -> Value {
    backend::devices()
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

    /// The Swift recorder always uses the default microphone.
    pub fn launch(
        files: &[(&str, PathBuf)],
        _mic: Option<&str>,
        state: Shared,
    ) -> Result<Box<dyn FnOnce() + Send>, RecordingError> {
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

    pub fn devices() -> Value {
        json!({"inputs": [], "default": null})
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
    use crate::capture::{self, notice_text, SilenceWatch, Sink};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SizedSample};
    use std::sync::mpsc;
    use std::time::Instant;

    /// How often to look for a new default device (e.g. headphones plugged in).
    const CHECK_DEVICES: Duration = Duration::from_secs(2);
    /// How long to wait before trying a lost device again.
    const RETRY: Duration = Duration::from_secs(3);
    /// How often to bring the files' headers up to date.
    const CHECKPOINT: Duration = Duration::from_secs(5);

    fn name_of(d: &cpal::Device) -> String {
        d.name().unwrap_or_default()
    }

    fn label(kind: &str) -> &'static str {
        if kind == "mic" { "microphone" } else { "computer sound" }
    }

    /// The device a track records from. The microphone is the one the user chose
    /// if it is plugged in, otherwise the default; the computer's sound always comes
    /// from the default output (speakers or headphones), through WASAPI loopback.
    fn find(host: &cpal::Host, kind: &str, wanted: Option<&str>) -> Option<cpal::Device> {
        if kind != "mic" {
            return host.default_output_device();
        }
        if wanted.is_some() {
            if let Ok(devices) = host.input_devices() {
                let devices: Vec<cpal::Device> = devices.collect();
                let names: Vec<String> = devices.iter().map(name_of).collect();
                if let Some(i) = capture::pick_device(&names, wanted) {
                    return devices.into_iter().nth(i);
                }
            }
        }
        host.default_input_device()
    }

    fn config_of(device: &cpal::Device, loopback: bool) -> Result<cpal::SupportedStreamConfig, String> {
        if loopback { device.default_output_config() } else { device.default_input_config() }.map_err(|e| e.to_string())
    }

    /// An input stream that hands every buffer to `on_data` as f32, whatever the
    /// device's own sample format.
    fn build<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        mut on_data: impl FnMut(&[f32]) + Send + 'static,
        on_err: impl FnMut(cpal::StreamError) + Send + 'static,
    ) -> Result<cpal::Stream, cpal::BuildStreamError>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let mut buf: Vec<f32> = Vec::new();
        device.build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                buf.clear();
                buf.extend(data.iter().map(|x| <f32 as FromSample<T>>::from_sample_(*x)));
                on_data(&buf);
            },
            on_err,
            None,
        )
    }

    /// Start sending one device's sound into `sink`. A lost device is reported on
    /// `lost` (by track number) so the recording thread can switch to another one.
    fn open_stream(
        device: &cpal::Device,
        config: &cpal::SupportedStreamConfig,
        kind: &'static str,
        index: usize,
        sink: Arc<Sink>,
        state: &Shared,
        lost: mpsc::Sender<usize>,
    ) -> Result<cpal::Stream, String> {
        let channels = config.channels().max(1) as usize;
        let rate = config.sample_rate().0;
        crate::store::log(&format!(
            "{kind}: \"{}\", {rate} Hz, {channels} channel(s), {:?}",
            name_of(device),
            config.sample_format()
        ));
        sink.attach(rate);
        let s = state.clone();
        let mut silence = SilenceWatch::default();
        let on_data = move |data: &[f32]| {
            let mono = capture::to_mono(data, channels);
            let (mut sum, mut peak) = (0.0f32, 0.0f32);
            for x in &mono {
                sum += x * x;
                peak = peak.max(x.abs());
            }
            let rms = (sum / mono.len().max(1) as f32).sqrt();
            let notice = sink.push(&mono);
            // the computer's sound is often silent; only a silent microphone is odd
            let silent = kind == "mic" && silence.update(peak, mono.len() as f64 / rate.max(1) as f64);
            with(&s, |st| {
                st.levels.insert(kind.into(), json!(rms));
            });
            if let Some(n) = notice {
                report(&s, "", &notice_text(&n));
            }
            if silent {
                report(&s, "mic_silent", "");
            }
        };
        let err_state = state.clone();
        let on_err = move |e: cpal::StreamError| match e {
            cpal::StreamError::DeviceNotAvailable => {
                let _ = lost.send(index);
            }
            other => {
                crate::store::log(&format!("{kind}: stream error: {other}"));
                report(&err_state, "", &format!("Recording problem with the {}: {other}", label(kind)));
            }
        };
        let cfg: cpal::StreamConfig = config.config();
        use cpal::SampleFormat as F;
        let stream = match config.sample_format() {
            F::F32 => build::<f32>(device, &cfg, on_data, on_err),
            F::F64 => build::<f64>(device, &cfg, on_data, on_err),
            F::I8 => build::<i8>(device, &cfg, on_data, on_err),
            F::I16 => build::<i16>(device, &cfg, on_data, on_err),
            F::I24 => build::<cpal::I24>(device, &cfg, on_data, on_err),
            F::I32 => build::<i32>(device, &cfg, on_data, on_err),
            F::I64 => build::<i64>(device, &cfg, on_data, on_err),
            F::U8 => build::<u8>(device, &cfg, on_data, on_err),
            F::U16 => build::<u16>(device, &cfg, on_data, on_err),
            F::U32 => build::<u32>(device, &cfg, on_data, on_err),
            F::U64 => build::<u64>(device, &cfg, on_data, on_err),
            other => return Err(format!("Unsupported sound format {other:?}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(stream)
    }

    struct Track {
        kind: &'static str,
        sink: Arc<Sink>,
        stream: Option<cpal::Stream>,
        device: String,
        next_try: Instant,
    }

    fn lost_text(kind: &str) -> String {
        format!(
            "The {} was disconnected. Notetaker keeps recording and switches to another one as soon as it can.",
            label(kind)
        )
    }

    /// Open (or reopen) a track on the device it should use now.
    fn reopen(host: &cpal::Host, t: &mut Track, index: usize, mic: Option<&str>, state: &Shared, lost: &mpsc::Sender<usize>) -> Result<(), String> {
        let loopback = t.kind != "mic";
        let device = find(host, t.kind, mic).ok_or_else(|| format!("no {} found", label(t.kind)))?;
        let config = config_of(&device, loopback)?;
        let stream = open_stream(&device, &config, t.kind, index, t.sink.clone(), state, lost.clone())?;
        t.stream = Some(stream);
        t.device = name_of(&device);
        Ok(())
    }

    pub fn launch(
        files: &[(&str, PathBuf)],
        mic: Option<&str>,
        state: Shared,
    ) -> Result<Box<dyn FnOnce() + Send>, RecordingError> {
        let files: Vec<(&'static str, PathBuf)> =
            files.iter().map(|(k, p)| (if *k == "mic" { "mic" } else { "system" }, p.clone())).collect();
        let mic: Option<String> = mic.map(str::trim).filter(|m| !m.is_empty()).map(String::from);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let thread_state = state.clone();
        // cpal streams can't move between threads, so one thread owns them
        std::thread::spawn(move || {
            let state = thread_state;
            let host = cpal::default_host();
            let (lost_tx, lost_rx) = mpsc::channel::<usize>();
            let mut tracks: Vec<Track> = vec![];
            for (index, (kind, path)) in files.iter().enumerate() {
                let kind: &'static str = kind;
                let Some(device) = find(&host, kind, mic.as_deref()) else {
                    report(&state, if kind == "mic" { "no_mic" } else { "no_output" }, "");
                    break;
                };
                if kind == "mic" {
                    if let Some(wanted) = &mic {
                        let got = name_of(&device);
                        if &got != wanted {
                            with(&state, |st| st.warnings.push(format!(
                                "The microphone you chose ({wanted}) was not found, so Notetaker is recording from {got}."
                            )));
                        }
                    }
                }
                let opened = config_of(&device, kind != "mic").and_then(|config| {
                    let sink = Arc::new(Sink::create(path, config.sample_rate().0)?);
                    let stream = open_stream(&device, &config, kind, index, sink.clone(), &state, lost_tx.clone())?;
                    Ok(Track { kind, sink, stream: Some(stream), device: name_of(&device), next_try: Instant::now() })
                });
                match opened {
                    Ok(track) => tracks.push(track),
                    Err(e) => {
                        crate::store::log(&format!("{kind}: could not start: {e}"));
                        let lower = e.to_lowercase();
                        let code = if kind == "mic" && (lower.contains("access") || lower.contains("denied")) {
                            "mic_permission"
                        } else {
                            ""
                        };
                        report(&state, code, &format!("The recording could not start: {e}"));
                        break;
                    }
                }
            }
            if tracks.len() == files.len() {
                with(&state, |st| st.started = true);
                let began = Instant::now();
                let (mut last_check, mut last_checkpoint) = (began, began);
                loop {
                    match stop_rx.recv_timeout(Duration::from_millis(250)) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                    let now = Instant::now();
                    with(&state, |st| st.seconds = began.elapsed().as_secs_f64());

                    // a device was unplugged: drop its stream and try again soon
                    while let Ok(i) = lost_rx.try_recv() {
                        if let Some(t) = tracks.get_mut(i) {
                            if t.stream.take().is_some() {
                                crate::store::log(&format!("{}: \"{}\" was disconnected", t.kind, t.device));
                                with(&state, |st| st.levels.insert(t.kind.into(), json!(0.0)));
                                report(&state, "", &lost_text(t.kind));
                            }
                            t.next_try = now;
                        }
                    }

                    // the device to use changed (new default, or the chosen mic is back)
                    if now.duration_since(last_check) >= CHECK_DEVICES {
                        last_check = now;
                        for t in tracks.iter_mut().filter(|t| t.stream.is_some()) {
                            let want = find(&host, t.kind, mic.as_deref()).map(|d| name_of(&d));
                            if let Some(want) = want.filter(|w| !w.is_empty() && *w != t.device) {
                                crate::store::log(&format!("{}: switching from \"{}\" to \"{want}\"", t.kind, t.device));
                                t.stream = None;
                                t.next_try = now;
                            }
                        }
                    }

                    for (i, t) in tracks.iter_mut().enumerate() {
                        if t.stream.is_some() || now < t.next_try {
                            continue;
                        }
                        let before = t.device.clone();
                        match reopen(&host, t, i, mic.as_deref(), &state, &lost_tx) {
                            Ok(()) => {
                                with(&state, |st| st.warnings.retain(|w| *w != lost_text(t.kind)));
                                if t.device != before {
                                    report(&state, "", &format!("Now recording the {} from {}.", label(t.kind), t.device));
                                }
                            }
                            Err(e) => {
                                crate::store::log(&format!("{}: reopen failed: {e}", t.kind));
                                t.next_try = now + RETRY;
                            }
                        }
                    }

                    // fill gaps (nothing playing, or a device missing) so tracks stay in step
                    for t in &tracks {
                        if let Some(n) = t.sink.pad_to_now() {
                            report(&state, "", &notice_text(&n));
                        }
                    }

                    if now.duration_since(last_checkpoint) >= CHECKPOINT {
                        last_checkpoint = now;
                        for t in &tracks {
                            if let Some(n) = t.sink.checkpoint() {
                                report(&state, "", &notice_text(&n));
                            }
                        }
                    }
                }
            }
            for t in tracks.iter_mut() {
                t.stream = None;
            }
            for t in &tracks {
                if let Err(e) = t.sink.finish() {
                    crate::store::log(&format!("{}: could not close the file: {e}", t.kind));
                }
            }
            with(&state, |st| st.finished = true);
            let _ = done_tx.send(());
        });
        Ok(Box::new(move || {
            let _ = stop_tx.send(());
            // closing a long file can take a moment; the minutes must not start before
            if done_rx.recv_timeout(Duration::from_secs(30)).is_err() {
                crate::store::log("recorder: the recording thread did not finish in 30 s");
            }
        }))
    }

    pub fn devices() -> Value {
        let host = cpal::default_host();
        let inputs: Vec<String> = host
            .input_devices()
            .map(|ds| ds.map(|d| name_of(&d)).filter(|n| !n.is_empty()).collect())
            .unwrap_or_default();
        let default = host.default_input_device().map(|d| name_of(&d));
        json!({"inputs": inputs, "default": default})
    }

    pub fn permission_check() -> Value {
        let host = cpal::default_host();
        let mic = if host.default_input_device().is_some() { "granted" } else { "missing" };
        let system = if host.default_output_device().is_some() { "granted" } else { "missing" };
        json!({"mic": mic, "system": system})
    }
}

/// The app is quitting: close the files properly but leave the meeting marked as
/// recording, so the next start processes whatever was saved.
pub fn shutdown() {
    if let Some(rec) = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).take() {
        (rec.stop)();
    }
}

