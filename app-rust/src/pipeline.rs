//! Run a meeting through: transcribe -> write the minutes -> export files.

use crate::minutes::{self, MinutesError};
use crate::store::{self, Meta};
use crate::transcribe::{self, Segment};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const BUSY: &[&str] = &["queued", "waiting", "transcribing", "minutes"];

/// One transcription at a time: it uses a lot of memory.
static TRANSCRIBING: Mutex<()> = Mutex::new(());

/// (audio file, source label such as "Room" or "")
pub type Track = (PathBuf, String);

fn set(id: &str, changes: &[(&str, Value)]) {
    let _ = store::update_meta(id, changes);
}

pub fn save_minutes(id: &str, markdown: &str) -> Result<()> {
    let folder = store::meeting_dir(id)?;
    fs::write(folder.join("minutes.md"), markdown)?;
    crate::export::to_docx(markdown, &folder.join("minutes.docx"))?;
    if let Err(e) = crate::export::to_pdf(markdown, &folder.join("minutes.pdf")) {
        crate::store::log(&format!("PDF export failed: {e}"));
    }
    Ok(())
}

pub fn write_minutes(id: &str, language: &str) -> Result<(), MinutesError> {
    let fail = |e: anyhow::Error| MinutesError(format!("Something went wrong: {e}"));
    let meta = store::read_meta(id).map_err(fail)?;
    let folder = store::meeting_dir(id).map_err(fail)?;
    let transcript = fs::read_to_string(folder.join("transcript.txt")).unwrap_or_default();
    // newly added Names & terms also fix older transcripts when rewriting
    let transcript = store::term_corrector(&meta).fix(&transcript);
    set(id, &[
        ("status", json!("minutes")),
        ("progress", json!(0.0)),
        ("message", json!("Writing the minutes…")),
        ("language", json!(language)),
        ("error", Value::Null),
    ]);
    // use the newest Names & terms too, so fixing a name and rewriting works
    let glossary = store::combined_glossary(&meta);
    let title = meta.get("title").and_then(|t| t.as_str()).unwrap_or("Meeting").to_string();
    let m = if store::read_engine() == "claude_code" {
        minutes::generate_with_claude_code(&transcript, &title, language, &glossary)?
    } else {
        minutes::generate_with_key(&transcript, &title, language, &glossary, &store::read_api_key())?
    };
    let _ = fs::write(folder.join("minutes.json"), serde_json::to_string_pretty(&m).unwrap_or_default());
    let date = meta.get("date").and_then(|d| d.as_str()).unwrap_or("").to_string();
    let duration = meta.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0);
    // uploads: the date is the upload time, so leave out clock times
    let exact = meta.get("source_file").map_or(true, |f| f.is_null());
    save_minutes(id, &minutes::to_markdown(&m, &date, language, duration, exact)).map_err(fail)?;
    set(id, &[("status", json!("done")), ("progress", json!(1.0)), ("message", json!("Ready"))]);
    Ok(())
}

pub fn save_transcript(id: &str, segments: &[Segment]) -> Result<()> {
    let folder = store::meeting_dir(id)?;
    fs::write(folder.join("transcript.json"), serde_json::to_string_pretty(segments)?)?;
    fs::write(folder.join("transcript.txt"), transcribe::transcript_text(segments, &speaker_names(id)))?;
    let duration = segments.last().map(|s| s.end).unwrap_or(0.0);
    let mut langs: Vec<String> = segments.iter().map(|s| s.language.clone()).filter(|l| !l.is_empty()).collect();
    langs.sort();
    langs.dedup();
    store::update_meta(id, &[("duration", json!(duration)), ("languages", json!(langs))])?;
    Ok(())
}

/// Whisper on this computer or one of the cloud services, as chosen in Settings. When Gemini fails (e.g. its free limit is reached), Deepgram takes
/// over if its key is saved, otherwise ElevenLabs if its key is.
fn speech_to_text(
    id: &str,
    path: &std::path::Path,
    glossary: &[String],
    progress: transcribe::Progress,
) -> Result<Vec<Segment>, MinutesError> {
    let deepgram = |progress: transcribe::Progress| {
        set(id, &[("transcribed_with", json!("deepgram"))]);
        crate::deepgram::transcribe(path, &store::read_deepgram_key(), glossary, progress)
            .map_err(|e| MinutesError(e.to_string()))
    };
    let elevenlabs = |progress: transcribe::Progress| {
        set(id, &[("transcribed_with", json!("elevenlabs"))]);
        crate::elevenlabs::transcribe(path, &store::read_elevenlabs_key(), glossary, progress)
            .map_err(|e| MinutesError(e.to_string()))
    };
    match store::read_transcriber().as_str() {
        "deepgram" => deepgram(progress),
        "elevenlabs" => elevenlabs(progress),
        "gladia" => {
            set(id, &[("transcribed_with", json!("gladia"))]);
            crate::gladia::transcribe(path, &store::read_gladia_key(), glossary, progress)
                .map_err(|e| MinutesError(e.to_string()))
        }
        "speechmatics" => {
            set(id, &[("transcribed_with", json!("speechmatics"))]);
            crate::speechmatics::transcribe(path, &store::read_speechmatics_key(), glossary, progress)
                .map_err(|e| MinutesError(e.to_string()))
        }
        "assemblyai" => {
            set(id, &[("transcribed_with", json!("assemblyai"))]);
            crate::assemblyai::transcribe(path, &store::read_assemblyai_key(), glossary, progress)
                .map_err(|e| MinutesError(e.to_string()))
        }
        "groq" => {
            set(id, &[("transcribed_with", json!("groq"))]);
            crate::groq::transcribe(path, &store::read_groq_key(), glossary, progress)
                .map_err(|e| MinutesError(e.to_string()))
        }
        "gemini" => match crate::gemini::transcribe(path, &store::read_gemini_key(), progress) {
            Ok(segs) => {
                set(id, &[("transcribed_with", json!("gemini"))]);
                Ok(segs)
            }
            Err(e) => {
                let backup = if !store::read_deepgram_key().is_empty() {
                    "Deepgram"
                } else if !store::read_elevenlabs_key().is_empty() {
                    "ElevenLabs"
                } else {
                    return Err(MinutesError(e.to_string()));
                };
                crate::store::log(&format!("{id}: Gemini failed, using {backup}: {e}"));
                set(id, &[
                    ("gemini_problem", json!(e.to_string())),
                    ("message", json!(format!("Gemini didn't work, so {backup} takes over…"))),
                ]);
                if backup == "Deepgram" { deepgram(progress) } else { elevenlabs(progress) }
            }
        },
        _ => {
            set(id, &[("transcribed_with", json!("local"))]);
            transcribe::transcribe(path, glossary, progress)
                .map_err(|e| MinutesError(format!("The recording could not be transcribed: {e}")))
        }
    }
}

fn process(id: &str, tracks: Vec<Track>, language: &str) {
    let result: Result<(), MinutesError> = (|| {
        set(id, &[("status", json!("waiting")), ("message", json!("Waiting for another meeting to finish…"))]);
        let tracks: Vec<Track> =
            tracks.into_iter().filter(|(p, _)| p.metadata().map(|m| m.len() > 4096).unwrap_or(false)).collect();
        if tracks.is_empty() {
            return Err(MinutesError("Nothing was recorded.".into()));
        }
        let meta = store::read_meta(id).map_err(|e| MinutesError(e.to_string()))?;
        let glossary = store::speech_glossary(&meta);
        let mut per_track: BTreeMap<String, Vec<Segment>> = BTreeMap::new();
        {
            let _one_at_a_time = TRANSCRIBING.lock().unwrap_or_else(|e| e.into_inner());
            crate::store::log(&format!("{id}: transcribing"));
            set(id, &[("status", json!("transcribing")), ("progress", json!(0.0)), ("message", json!("Preparing the audio…"))]);
            let n_tracks = tracks.len();
            for (n, (path, label)) in tracks.iter().enumerate() {
                let progress = |fraction: f32, message: &str| {
                    let overall = (n as f32 + fraction) / n_tracks as f32;
                    set(id, &[("progress", json!((overall as f64 * 1000.0).round() / 1000.0)), ("message", json!(message))]);
                };
                let mut segs = speech_to_text(id, path, &glossary, &progress)?;
                for s in &mut segs {
                    s.source = label.clone();
                }
                per_track.insert(label.clone(), segs);
            }
            // tell voices apart; "Me" is only the person recording
            set(id, &[("message", json!("Recognizing speakers…"))]);
            let mut first = 1;
            for (path, label) in &tracks {
                let Some(segs) = per_track.get_mut(label) else { continue };
                if label == "Me" {
                    segs.iter_mut().for_each(|s| s.speaker.clear());
                } else if segs.iter().any(|s| !s.speaker.is_empty()) {
                    // told apart in the cloud (ElevenLabs)
                    first += crate::speakers::renumber(segs, first);
                } else if let Ok(audio) = crate::audio::load(path) {
                    first += crate::speakers::label_track(&transcribe::normalize(&audio), segs, first);
                }
            }
        }
        if let Some(online) = per_track.get("Online").cloned() {
            for local in ["Room", "Me"] {
                if let Some(segs) = per_track.remove(local) {
                    per_track.insert(local.to_string(), transcribe::remove_echo(segs, &online));
                }
            }
        }
        let mut segments = transcribe::merge_tracks(per_track.into_values().collect());
        fix_terms(&mut segments, &store::term_corrector(&meta));
        save_transcript(id, &segments).map_err(|e| MinutesError(e.to_string()))?;
        if segments.is_empty() {
            return Err(MinutesError("No speech was found in this recording.".into()));
        }
        write_minutes(id, language)
    })();
    if let Err(e) = result {
        crate::store::log(&format!("{id}: failed: {}", e.0));
        set(id, &[("status", json!("error")), ("error", json!(e.0))]);
    }
}

/// Put misheard names and terms right; returns how many lines changed.
pub fn fix_terms(segments: &mut [Segment], corrector: &crate::terms::Corrector) -> usize {
    let mut changed = 0;
    for seg in segments.iter_mut() {
        let fixed = corrector.fix(&seg.text);
        if fixed != seg.text {
            seg.text = fixed;
            changed += 1;
        }
    }
    changed
}

pub fn start_processing(id: &str, tracks: Vec<Track>, language: &str) {
    set(id, &[("status", json!("queued")), ("message", json!("Starting…")), ("error", Value::Null)]);
    let (id, language) = (id.to_string(), language.to_string());
    std::thread::spawn(move || process(&id, tracks, &language));
}

/// Register an uploaded recording and start processing it in the background.
pub fn create_meeting(title: &str, filename: &str, data: &Path, language: &str) -> Result<String> {
    let stem = Path::new(filename).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let title = [title.trim(), stem, "Meeting"].into_iter().find(|t| !t.is_empty()).unwrap().to_string();
    let id = store::new_meeting_id(&title);
    let folder = store::meeting_dir(&id)?;
    fs::create_dir_all(&folder)?;
    let ext: String = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase().chars().take(7).collect())
        .unwrap_or_else(|| "audio".into());
    let audio = folder.join(format!("recording.{ext}"));
    if fs::rename(data, &audio).is_err() {
        fs::copy(data, &audio)?;
        let _ = fs::remove_file(data);
    }
    let mut meta = Meta::new();
    for (k, v) in [
        ("id", json!(id)),
        ("title", json!(title)),
        ("date", json!(store::now_string())),
        ("source_file", json!(filename)),
        ("language", json!(language)),
        ("glossary", json!(store::read_glossary())),
        ("status", json!("queued")),
        ("progress", json!(0.0)),
        ("message", json!("Starting…")),
        ("error", Value::Null),
    ] {
        meta.insert(k.into(), v);
    }
    store::write_meta(&id, &meta)?;
    start_processing(&id, vec![(audio, String::new())], language);
    Ok(id)
}

pub fn regenerate(id: &str, language: &str) {
    let (id, language) = (id.to_string(), language.to_string());
    std::thread::spawn(move || {
        if let Err(e) = write_minutes(&id, &language) {
            crate::store::log(&format!("{id}: minutes failed: {}", e.0));
            set(&id, &[("status", json!("error")), ("error", json!(e.0))]);
        }
    });
}

/// Meetings that were mid-way when the app was closed can't resume.
pub fn mark_interrupted() {
    for meta in store::list_meetings() {
        let status = meta.get("status").and_then(|s| s.as_str()).unwrap_or("");
        if BUSY.contains(&status) {
            if let Some(id) = meta.get("id").and_then(|i| i.as_str()) {
                set(id, &[
                    ("status", json!("error")),
                    ("error", json!("The app was closed before this finished. Please upload again.")),
                ]);
            }
        }
    }
}

fn speaker_names(id: &str) -> std::collections::HashMap<String, String> {
    store::read_meta(id)
        .ok()
        .and_then(|m| m.get("speakers").cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

pub fn read_segments(id: &str) -> Result<Vec<Segment>> {
    let text = fs::read_to_string(store::meeting_dir(id)?.join("transcript.json"))?;
    Ok(serde_json::from_str(&text)?)
}

/// Save the user's names for "Speaker 1", "Speaker 2", … and rewrite the
/// transcript with them (the minutes follow on "Write the minutes again").
pub fn rename_speakers(id: &str, names: &std::collections::HashMap<String, String>) -> Result<()> {
    let segments = read_segments(id)?;
    let labels: Vec<&str> = segments.iter().map(|s| s.speaker.as_str()).filter(|s| !s.is_empty()).collect();
    let clean: std::collections::HashMap<String, String> = names
        .iter()
        .filter(|(k, v)| labels.contains(&k.as_str()) && !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.trim().chars().take(60).collect()))
        .collect();
    store::update_meta(id, &[("speakers", json!(clean))])?;
    let folder = store::meeting_dir(id)?;
    fs::write(folder.join("transcript.txt"), transcribe::transcript_text(&segments, &clean))?;
    Ok(())
}

/// The speakers in the transcript, each with a line they said.
pub fn voices(id: &str) -> Vec<Value> {
    let names = speaker_names(id);
    let mut found: Vec<(String, usize, String)> = vec![];
    for s in read_segments(id).unwrap_or_default() {
        if s.speaker.is_empty() {
            continue;
        }
        let i = match found.iter().position(|v| v.0 == s.speaker) {
            Some(i) => i,
            None => {
                found.push((s.speaker.clone(), 0, String::new()));
                found.len() - 1
            }
        };
        found[i].1 += 1;
        if s.text.chars().count() > found[i].2.chars().count() && s.text.chars().count() < 160 {
            found[i].2 = s.text.clone();
        }
    }
    found.sort_by_key(|v| v.0.rsplit(' ').next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(0));
    found
        .into_iter()
        .map(|(label, lines, sample)| json!({"name": names.get(&label).cloned().unwrap_or_default(), "label": label, "lines": lines, "sample": sample}))
        .collect()
}
