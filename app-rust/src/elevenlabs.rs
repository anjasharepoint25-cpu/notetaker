//! Speech-to-text with ElevenLabs Scribe (optional, needs a key): the same
//! steps as the Python app's elevenlabs.py. The free plan includes the API, with
//! a few hours of audio a month. The recording goes in one piece, in Indonesian,
//! with Names & terms as key terms. ElevenLabs also tells the voices apart, so
//! its speakers are used instead of the ones found on this computer.

use crate::audio::SAMPLE_RATE;
use crate::gemini::{plan_pieces, wav_bytes, words_to_segments, Word};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const URL: &str = "https://api.elevenlabs.io/v1/speech-to-text";
const MODEL: &str = "scribe_v3";
const LANGUAGE: &str = "ind"; // Indonesian; English words in between still come through
// ElevenLabs takes up to 1000 key terms but charges 20% more with any, and a
// 20-second minimum per request above 100; the top 50 are the ones that matter.
pub const MAX_TERMS: usize = 50;
const MAX_TERM_CHARS: usize = 50;
const MAX_TERM_WORDS: usize = 5;
// Scribe takes files of up to 15 hours; one piece keeps the speakers the same
// through the whole meeting.
const PIECE_SECONDS: f32 = 10.0 * 60.0 * 60.0;

/// The terms ElevenLabs accepts, in order, at most MAX_TERMS.
pub fn key_terms(glossary: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for term in glossary {
        let t = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty()
            && t.chars().count() <= MAX_TERM_CHARS
            && t.split(' ').count() <= MAX_TERM_WORDS
            && !t.contains(['<', '>', '{', '}', '[', ']', '\\'])
            && !out.contains(&t)
        {
            out.push(t);
        }
        if out.len() == MAX_TERMS {
            break;
        }
    }
    out
}

pub fn form_fields(glossary: &[String]) -> Vec<(String, String)> {
    let mut f: Vec<(String, String)> = [
        ("model_id", MODEL),
        ("language_code", LANGUAGE),
        ("diarize", "true"),
        ("tag_audio_events", "false"),
        ("timestamps_granularity", "word"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    f.extend(key_terms(glossary).into_iter().map(|t| ("keyterms".to_string(), t)));
    f
}

/// A multipart/form-data body and its Content-Type.
pub fn multipart(fields: &[(String, String)], audio: &[u8], filename: &str) -> (Vec<u8>, String) {
    multipart_as(fields, audio, filename, "file")
}

/// Like `multipart`, with the audio under another field name.
pub fn multipart_as(fields: &[(String, String)], audio: &[u8], filename: &str, field: &str) -> (Vec<u8>, String) {
    let boundary = format!("notetaker{:x}", rand_u64());
    let mut b: Vec<u8> = vec![];
    for (name, value) in fields {
        b.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
    }
    b.extend(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\n\
             Content-Type: audio/wav\r\n\r\n"
        )
        .bytes(),
    );
    b.extend_from_slice(audio);
    b.extend(format!("\r\n--{boundary}--\r\n").bytes());
    (b, format!("multipart/form-data; boundary={boundary}"))
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// Timed words, with their speaker ("speaker_0"), from a /speech-to-text response.
pub fn words_of(response: &Value) -> Vec<(Word, String)> {
    let words = response.get("words").and_then(|w| w.as_array()).cloned().unwrap_or_default();
    words
        .iter()
        .filter_map(|w| {
            if w.get("type").and_then(|t| t.as_str()).unwrap_or("word") != "word" {
                return None;
            }
            let text = w.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let start = w.get("start")?.as_f64()? as f32;
            let end = w.get("end").and_then(|e| e.as_f64()).map(|e| e as f32).unwrap_or(start);
            let speaker = w.get("speaker_id").and_then(|s| s.as_str()).unwrap_or("").to_string();
            (!text.is_empty()).then_some((Word { text, start, end }, speaker))
        })
        .collect()
}

/// Lines as for the other transcribers, with a new line whenever the speaker
/// changes; each line keeps ElevenLabs' speaker ("speaker_0").
pub fn to_segments(words: &[(Word, String)], offset: f32) -> Vec<Segment> {
    let mut out = vec![];
    for run in words.chunk_by(|a, b| a.1 == b.1) {
        let plain: Vec<Word> = run.iter().map(|(w, _)| w.clone()).collect();
        for mut seg in words_to_segments(&plain, offset) {
            seg.speaker = run[0].1.clone();
            out.push(seg);
        }
    }
    out
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    let low = body.to_lowercase();
    if low.contains("quota") || low.contains("credits") || code == 402 {
        return anyhow!("ElevenLabs' monthly quota has run out. It refills next month, or upgrade at elevenlabs.io.");
    }
    match code {
        401 | 403 => anyhow!("ElevenLabs did not accept the key. Check it under Settings (it needs Speech to Text access)."),
        429 => anyhow!("ElevenLabs is busy (too many requests). Try again in a minute."),
        _ => {
            let short: String = body.chars().take(300).collect();
            anyhow!("ElevenLabs could not transcribe the recording (error {code}): {short}")
        }
    }
}

/// Sends one piece; a trait so tests can stand in for ElevenLabs.
pub trait Api {
    fn convert(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value>;
}

pub struct ElevenLabs {
    key: String,
    http: reqwest::blocking::Client,
}

impl ElevenLabs {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }
}

impl Api for ElevenLabs {
    fn convert(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value> {
        let (body, content_type) = multipart(&form_fields(glossary), &wav, "piece.wav");
        let resp = self
            .http
            .post(URL)
            .header("xi-api-key", &self.key)
            .header("Content-Type", content_type)
            .body(body)
            .send()
            .map_err(|e| anyhow!("Could not reach ElevenLabs: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            return Err(friendly(status.as_u16(), &body));
        }
        Ok(resp.json()?)
    }
}

fn transcribe_in_pieces(
    api: &dyn Api,
    audio: &[f32],
    glossary: &[String],
    piece_seconds: f32,
    progress: Progress,
) -> Result<Vec<Segment>> {
    let ranges: Vec<(usize, usize)> =
        split_points(audio).into_iter().filter(|(s, e)| audio[*s..*e].iter().any(|x| x.abs() >= 1e-3)).collect();
    if ranges.is_empty() {
        return Ok(vec![]);
    }
    let pieces = plan_pieces(&ranges, piece_seconds);
    let mut segments = vec![];
    for (i, (s, e)) in pieces.iter().enumerate() {
        let message = if pieces.len() > 1 {
            format!("Sending to ElevenLabs… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to ElevenLabs…".into()
        };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let response = api.convert(wav_bytes(&audio[*s..*e]), glossary)?;
        for mut seg in to_segments(&words_of(&response), *s as f32 / SAMPLE_RATE as f32) {
            // speakers of different pieces are not the same people
            if !seg.speaker.is_empty() {
                seg.speaker = format!("{i}:{}", seg.speaker);
            }
            segments.push(seg);
        }
    }
    progress(1.0, "Transcription finished");
    Ok(segments)
}

pub fn transcribe(path: &Path, key: &str, glossary: &[String], progress: Progress) -> Result<Vec<Segment>> {
    if key.trim().is_empty() {
        bail!("The ElevenLabs key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    transcribe_in_pieces(&ElevenLabs::new(key.trim())?, &audio, glossary, PIECE_SECONDS, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn response(words: &[(&str, f32, f32, &str)]) -> Value {
        let mut out = vec![];
        for (w, s, e, spk) in words {
            if !out.is_empty() {
                out.push(json!({"text": " ", "type": "spacing", "start": s, "end": s}));
            }
            out.push(json!({"text": w, "type": "word", "start": s, "end": e, "speaker_id": spk}));
        }
        out.push(json!({"text": "(tawa)", "type": "audio_event", "start": 9.0, "end": 9.5}));
        json!({"language_code": "ind", "words": out})
    }

    #[test]
    fn form_asks_for_indonesian_speakers_and_terms() {
        let glossary: Vec<String> =
            ["RUPTL", " ", "PLTU  Batam", "RUPTL", "a [b]", &"x".repeat(51), "satu dua tiga empat lima enam"]
                .iter()
                .map(|t| t.to_string())
                .collect();
        let f = form_fields(&glossary);
        let has = |k: &str, v: &str| f.iter().any(|(a, b)| a == k && b == v);
        assert!(has("model_id", "scribe_v3") && has("language_code", "ind") && has("diarize", "true"));
        let terms: Vec<&str> = f.iter().filter(|(k, _)| k == "keyterms").map(|(_, v)| v.as_str()).collect();
        assert_eq!(terms, ["RUPTL", "PLTU Batam"]);
        let many: Vec<String> = (0..80).map(|i| format!("T{i}")).collect();
        assert_eq!(key_terms(&many).len(), MAX_TERMS);
    }

    #[test]
    fn multipart_body() {
        let fields = vec![("keyterms".to_string(), "A".to_string()), ("keyterms".to_string(), "B".to_string())];
        let (body, ctype) = multipart(&fields, b"RIFFDATA", "p.wav");
        let boundary = ctype.split("boundary=").nth(1).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(&format!("--{boundary}\r\n")));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
        assert_eq!(text.matches("name=\"keyterms\"").count(), 2);
        assert!(text.contains("name=\"file\"; filename=\"p.wav\"") && text.contains("RIFFDATA"));
    }

    #[test]
    fn lines_split_by_speaker() {
        let words = words_of(&response(&[
            ("Halo,", 0.1, 0.4, "speaker_0"),
            ("semua.", 0.4, 0.9, "speaker_0"),
            ("Iya", 1.0, 1.2, "speaker_1"),
            ("pak.", 1.2, 1.5, "speaker_1"),
        ]));
        assert_eq!(words.len(), 4);
        let segs = to_segments(&words, 10.0);
        let got: Vec<(&str, &str)> = segs.iter().map(|s| (s.text.as_str(), s.speaker.as_str())).collect();
        assert_eq!(got, [("Halo, semua.", "speaker_0"), ("Iya pak.", "speaker_1")]);
        assert!((segs[0].start - 10.1).abs() < 1e-3);
        assert!(words_of(&json!({})).is_empty());
    }

    #[test]
    fn friendly_errors() {
        let msg = |c, b| friendly(c, b).to_string();
        assert!(msg(401, r#"{"detail":{"status":"invalid_api_key"}}"#).contains("did not accept the key"));
        assert!(msg(401, r#"{"detail":{"status":"quota_exceeded"}}"#).contains("quota has run out"));
        assert!(msg(429, "{}").contains("busy"));
        assert!(msg(500, "oops").contains("error 500"));
    }

    struct Fake {
        calls: RefCell<usize>,
    }

    impl Api for Fake {
        fn convert(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value> {
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(glossary, ["RUPTL"]);
            *self.calls.borrow_mut() += 1;
            Ok(response(&[("Halo", 0.2, 0.5, "speaker_0"), ("RUPTL.", 0.5, 1.0, "speaker_1")]))
        }
    }

    #[test]
    fn whole_recording_in_one_request() {
        let sr = SAMPLE_RATE;
        let tone: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut audio = tone.clone();
        audio.extend(vec![0.0; sr]);
        audio.extend(tone);
        let fake = Fake { calls: RefCell::new(0) };
        let segs = transcribe_in_pieces(&fake, &audio, &["RUPTL".into()], PIECE_SECONDS, &|_, _| {}).unwrap();
        assert_eq!(*fake.calls.borrow(), 1);
        let who: Vec<&str> = segs.iter().map(|s| s.speaker.as_str()).collect();
        assert_eq!(who, ["0:speaker_0", "0:speaker_1"]);
    }
}
