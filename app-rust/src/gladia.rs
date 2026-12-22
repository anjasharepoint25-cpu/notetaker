//! Speech-to-text with Gladia (optional, needs a key): the same steps as the
//! Python app's gladia.py. New accounts get free credit. Uploaded in one piece,
//! Indonesian, Names & terms as custom vocabulary, and Gladia's own speakers.

use crate::audio::SAMPLE_RATE;
use crate::elevenlabs::{multipart_as, to_segments};
use crate::gemini::{plan_pieces, wav_bytes, Word};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const BASE: &str = "https://api.gladia.io/v2";
const MODEL: &str = "solaria-1";
const LANGUAGE: &str = "id"; // Indonesian
const MAX_TERMS: usize = 100;
const MAX_TERM_CHARS: usize = 50;
const PIECE_SECONDS: f32 = 2.0 * 60.0 * 60.0;
const POLL_SECONDS: f64 = 3.0;
const MAX_POLL_SECONDS: f64 = 3.0 * 60.0 * 60.0;

/// A failed request: its HTTP status (0 when Gladia couldn't be reached) and body.
#[derive(Debug)]
pub struct HttpError {
    pub code: u16,
    pub body: String,
}

pub fn vocabulary(glossary: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for term in glossary {
        let t = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() && t.chars().count() <= MAX_TERM_CHARS && !out.contains(&t) {
            out.push(t);
        }
        if out.len() == MAX_TERMS {
            break;
        }
    }
    out
}

pub fn request_body(audio_url: &str, glossary: &[String]) -> Value {
    let mut body = json!({
        "audio_url": audio_url,
        "model": MODEL,
        "language_config": {"languages": [LANGUAGE], "code_switching": false},
        "diarization": true,
    });
    let terms = vocabulary(glossary);
    if !terms.is_empty() {
        body["custom_vocabulary"] = json!(true);
        body["custom_vocabulary_config"] = json!({ "vocabulary": terms });
    }
    body
}

/// Timed words, with their speaker, from a finished job.
pub fn words_of(job: &Value) -> Vec<(Word, String)> {
    let utts = job.pointer("/result/transcription/utterances").and_then(|u| u.as_array()).cloned().unwrap_or_default();
    let mut out: Vec<(Word, String)> = vec![];
    for u in &utts {
        let speaker = match u.get("speaker") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        for w in u.get("words").and_then(|w| w.as_array()).into_iter().flatten() {
            let text = w.get("word").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let Some(start) = w.get("start").and_then(|s| s.as_f64()) else { continue };
            let end = w.get("end").and_then(|e| e.as_f64()).unwrap_or(start);
            if !text.is_empty() {
                out.push((Word { text, start: start as f32, end: end as f32 }, speaker.clone()));
            }
        }
    }
    out.sort_by(|a, b| a.0.start.total_cmp(&b.0.start));
    out
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    let low = body.to_lowercase();
    if code == 0 {
        return anyhow!("Could not reach Gladia: {body}");
    }
    if code == 402 || low.contains("credit") || low.contains("quota") || low.contains("balance") {
        return anyhow!("Gladia's credit has run out. Top it up at gladia.io.");
    }
    match code {
        401 | 403 => anyhow!("Gladia did not accept the key. Check it under Settings."),
        429 => anyhow!("Gladia is busy (too many requests). Try again in a minute."),
        _ => {
            let short: String = body.chars().take(300).collect();
            anyhow!("Gladia could not transcribe the recording (error {code}): {short}")
        }
    }
}

/// The three calls; a trait so tests can stand in for Gladia.
pub trait Api {
    fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError>;
    fn submit(&self, body: &Value) -> Result<String, HttpError>;
    fn get(&self, id: &str) -> Result<Value, HttpError>;
}

pub struct Gladia {
    key: String,
    http: reqwest::blocking::Client,
}

impl Gladia {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }
}

pub(crate) fn read(resp: reqwest::Result<reqwest::blocking::Response>) -> Result<Value, HttpError> {
    let resp = resp.map_err(|e| HttpError { code: 0, body: e.to_string() })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(HttpError { code: status.as_u16(), body: resp.text().unwrap_or_default() });
    }
    resp.json().map_err(|e| HttpError { code: 0, body: e.to_string() })
}

fn field(v: &Value, name: &str) -> Result<String, HttpError> {
    v.get(name).and_then(|u| u.as_str()).map(str::to_string).ok_or(HttpError { code: 500, body: v.to_string() })
}

impl Api for Gladia {
    fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError> {
        let (body, ctype) = multipart_as(&[], &audio, "piece.wav", "audio");
        let req =
            self.http.post(format!("{BASE}/upload")).header("x-gladia-key", &self.key).header("Content-Type", ctype).body(body);
        field(&read(req.send())?, "audio_url")
    }

    fn submit(&self, body: &Value) -> Result<String, HttpError> {
        let req = self.http.post(format!("{BASE}/pre-recorded")).header("x-gladia-key", &self.key).json(body);
        field(&read(req.send())?, "id")
    }

    fn get(&self, id: &str) -> Result<Value, HttpError> {
        read(self.http.get(format!("{BASE}/pre-recorded/{id}")).header("x-gladia-key", &self.key).send())
    }
}

/// Upload, start the job and wait for it to finish.
pub fn run(api: &dyn Api, audio: Vec<u8>, glossary: &[String], sleep: &dyn Fn(f64)) -> Result<Value> {
    let http = |e: HttpError| friendly(e.code, &e.body);
    let url = api.upload(audio).map_err(http)?;
    let id = api.submit(&request_body(&url, glossary)).map_err(http)?;
    let mut waited = 0.0;
    loop {
        let job = api.get(&id).map_err(http)?;
        match job.get("status").and_then(|s| s.as_str()) {
            Some("done") => return Ok(job),
            Some("error") => {
                let code = job.get("error_code").and_then(|c| c.as_u64()).unwrap_or(500) as u16;
                return Err(friendly(code, &job.to_string()));
            }
            _ => {}
        }
        if waited >= MAX_POLL_SECONDS {
            bail!("Gladia took too long. Try again later.");
        }
        sleep(POLL_SECONDS);
        waited += POLL_SECONDS;
    }
}

fn transcribe_in_pieces(
    api: &dyn Api,
    audio: &[f32],
    glossary: &[String],
    progress: Progress,
    sleep: &dyn Fn(f64),
) -> Result<Vec<Segment>> {
    let ranges: Vec<(usize, usize)> =
        split_points(audio).into_iter().filter(|(s, e)| audio[*s..*e].iter().any(|x| x.abs() >= 1e-3)).collect();
    if ranges.is_empty() {
        return Ok(vec![]);
    }
    let pieces = plan_pieces(&ranges, PIECE_SECONDS);
    let mut segments = vec![];
    for (i, (s, e)) in pieces.iter().enumerate() {
        let message = if pieces.len() > 1 {
            format!("Sending to Gladia… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to Gladia…".into()
        };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let job = run(api, wav_bytes(&audio[*s..*e]), glossary, sleep)?;
        for mut seg in to_segments(&words_of(&job), *s as f32 / SAMPLE_RATE as f32) {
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
        bail!("The Gladia key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    let sleep = |s: f64| std::thread::sleep(Duration::from_secs_f64(s));
    transcribe_in_pieces(&Gladia::new(key.trim())?, &audio, glossary, progress, &sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        polls: RefCell<usize>,
    }

    impl Api for Fake {
        fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError> {
            assert_eq!(&audio[0..4], b"RIFF");
            Ok("https://gladia/u1".into())
        }
        fn submit(&self, body: &Value) -> Result<String, HttpError> {
            assert_eq!(body["language_config"]["languages"][0], "id");
            Ok("j1".into())
        }
        fn get(&self, _id: &str) -> Result<Value, HttpError> {
            *self.polls.borrow_mut() += 1;
            if *self.polls.borrow() < 2 {
                return Ok(json!({"status": "processing"}));
            }
            Ok(json!({"status": "done", "result": {"transcription": {"utterances": [
                {"speaker": 1, "words": [{"word": " Iya", "start": 1.0, "end": 1.2}, {"word": " pak.", "start": 1.2, "end": 1.5}]},
                {"speaker": 0, "words": [{"word": "Halo,", "start": 0.1, "end": 0.4}, {"word": " semua.", "start": 0.4, "end": 0.9}]},
            ]}}}))
        }
    }

    #[test]
    fn request_has_indonesian_speakers_and_terms() {
        let g: Vec<String> = ["RUPTL", " ", "PLTU  Batam", "RUPTL"].iter().map(|t| t.to_string()).collect();
        let b = request_body("u", &g);
        assert_eq!(b["diarization"], true);
        assert_eq!(b["custom_vocabulary_config"]["vocabulary"], json!(["RUPTL", "PLTU Batam"]));
        assert!(request_body("u", &[]).get("custom_vocabulary").is_none());
    }

    #[test]
    fn transcribes_with_speakers() {
        let sr = SAMPLE_RATE;
        let audio: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let segs = transcribe_in_pieces(&Fake { polls: RefCell::new(0) }, &audio, &[], &|_, _| {}, &|_| {}).unwrap();
        let got: Vec<(&str, &str)> = segs.iter().map(|s| (s.text.as_str(), s.speaker.as_str())).collect();
        assert_eq!(got, [("Halo, semua.", "0:0"), ("Iya pak.", "0:1")]);
    }

    #[test]
    fn friendly_errors() {
        assert!(friendly(401, "").to_string().contains("did not accept the key"));
        assert!(friendly(400, "Not enough credits").to_string().contains("credit has run out"));
    }
}
