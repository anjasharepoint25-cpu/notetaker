//! Speech-to-text with AssemblyAI (optional, needs a key): the same steps as
//! the Python app's assemblyai.py. New accounts get free credit. The recording
//! is uploaded in one piece, transcribed in Indonesian with Names & terms as key
//! terms, and AssemblyAI tells the voices apart itself, so its speakers are used
//! instead of the ones found on this computer.

use crate::audio::SAMPLE_RATE;
use crate::elevenlabs::to_segments;
use crate::gemini::{plan_pieces, wav_bytes, Word};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const BASE: &str = "https://api.assemblyai.com/v2";
// AssemblyAI's newest model, and Universal-2 for languages it doesn't have.
const MODELS: [&str; 2] = ["assemblyai-stt-3-7", "universal-2"];
const LANGUAGE: &str = "id"; // Indonesian
pub const MAX_TERMS: usize = 100; // Universal-2 takes up to 200
const MAX_TERM_CHARS: usize = 50;
const MAX_TERM_WORDS: usize = 6;
const PIECE_SECONDS: f32 = 10.0 * 60.0 * 60.0; // AssemblyAI takes files of up to 10 hours
const POLL_SECONDS: f64 = 3.0;
const MAX_POLL_SECONDS: f64 = 3.0 * 60.0 * 60.0;

/// A failed request: its HTTP status (0 when AssemblyAI couldn't be reached) and body.
#[derive(Debug)]
pub struct HttpError {
    pub code: u16,
    pub body: String,
}

pub fn key_terms(glossary: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for term in glossary {
        let t = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() && t.chars().count() <= MAX_TERM_CHARS && t.split(' ').count() <= MAX_TERM_WORDS && !out.contains(&t)
        {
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
        "speech_models": MODELS,
        "language_code": LANGUAGE,
        "speaker_labels": true,
        "punctuate": true,
        "format_text": true,
    });
    let terms = key_terms(glossary);
    if !terms.is_empty() {
        body["keyterms_prompt"] = json!(terms);
    }
    body
}

/// Timed words (seconds), with their speaker ("A"), from a transcript.
pub fn words_of(transcript: &Value) -> Vec<(Word, String)> {
    let words = transcript.get("words").and_then(|w| w.as_array()).cloned().unwrap_or_default();
    words
        .iter()
        .filter_map(|w| {
            let text = w.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let start = (w.get("start")?.as_f64()? / 1000.0) as f32;
            let end = w.get("end").and_then(|e| e.as_f64()).map(|e| (e / 1000.0) as f32).unwrap_or(start);
            let speaker = w.get("speaker").and_then(|s| s.as_str()).unwrap_or("").to_string();
            (!text.is_empty()).then_some((Word { text, start, end }, speaker))
        })
        .collect()
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    let low = body.to_lowercase();
    if code == 0 {
        return anyhow!("Could not reach AssemblyAI: {body}");
    }
    if code == 402 || low.contains("balance") || low.contains("credit") {
        return anyhow!("AssemblyAI's credit has run out. Top it up at assemblyai.com.");
    }
    match code {
        401 | 403 => anyhow!("AssemblyAI did not accept the key. Check it under Settings."),
        429 => anyhow!("AssemblyAI is busy (too many requests). Try again in a minute."),
        _ => {
            let short: String = body.chars().take(300).collect();
            anyhow!("AssemblyAI could not transcribe the recording (error {code}): {short}")
        }
    }
}

/// The three calls; a trait so tests can stand in for AssemblyAI.
pub trait Api {
    fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError>;
    fn submit(&self, body: &Value) -> Result<String, HttpError>;
    fn get(&self, id: &str) -> Result<Value, HttpError>;
}

pub struct AssemblyAI {
    key: String,
    http: reqwest::blocking::Client,
}

impl AssemblyAI {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }

    fn read(resp: reqwest::Result<reqwest::blocking::Response>) -> Result<Value, HttpError> {
        let resp = resp.map_err(|e| HttpError { code: 0, body: e.to_string() })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(HttpError { code: status.as_u16(), body: resp.text().unwrap_or_default() });
        }
        resp.json().map_err(|e| HttpError { code: 0, body: e.to_string() })
    }
}

impl Api for AssemblyAI {
    fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError> {
        let req = self
            .http
            .post(format!("{BASE}/upload"))
            .header("authorization", &self.key)
            .header("Content-Type", "application/octet-stream")
            .body(audio);
        let v = Self::read(req.send())?;
        v.get("upload_url").and_then(|u| u.as_str()).map(str::to_string).ok_or(HttpError { code: 500, body: v.to_string() })
    }

    fn submit(&self, body: &Value) -> Result<String, HttpError> {
        let req = self.http.post(format!("{BASE}/transcript")).header("authorization", &self.key).json(body);
        let v = Self::read(req.send())?;
        v.get("id").and_then(|u| u.as_str()).map(str::to_string).ok_or(HttpError { code: 500, body: v.to_string() })
    }

    fn get(&self, id: &str) -> Result<Value, HttpError> {
        Self::read(self.http.get(format!("{BASE}/transcript/{id}")).header("authorization", &self.key).send())
    }
}

/// Upload, ask for the transcript and wait for it. If the key terms are
/// refused (not every model takes them in every language), ask again without.
pub fn run(api: &dyn Api, audio: Vec<u8>, glossary: &[String], sleep: &dyn Fn(f64)) -> Result<Value> {
    let http = |e: HttpError| friendly(e.code, &e.body);
    let url = api.upload(audio).map_err(http)?;
    let mut body = request_body(&url, glossary);
    let id = match api.submit(&body) {
        Err(e) if e.code == 400 && e.body.to_lowercase().contains("keyterm") => {
            body.as_object_mut().map(|o| o.remove("keyterms_prompt"));
            api.submit(&body).map_err(http)?
        }
        other => other.map_err(http)?,
    };
    let mut waited = 0.0;
    loop {
        let result = api.get(&id).map_err(http)?;
        match result.get("status").and_then(|s| s.as_str()) {
            Some("completed") => return Ok(result),
            Some("error") => {
                let why = result.get("error").and_then(|e| e.as_str()).unwrap_or("unknown error");
                bail!("AssemblyAI could not transcribe the recording: {why}");
            }
            _ => {}
        }
        if waited >= MAX_POLL_SECONDS {
            bail!("AssemblyAI took too long. Try again later.");
        }
        sleep(POLL_SECONDS);
        waited += POLL_SECONDS;
    }
}

fn transcribe_in_pieces(
    api: &dyn Api,
    audio: &[f32],
    glossary: &[String],
    piece_seconds: f32,
    progress: Progress,
    sleep: &dyn Fn(f64),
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
            format!("Sending to AssemblyAI… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to AssemblyAI…".into()
        };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let result = run(api, wav_bytes(&audio[*s..*e]), glossary, sleep)?;
        for mut seg in to_segments(&words_of(&result), *s as f32 / SAMPLE_RATE as f32) {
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
        bail!("The AssemblyAI key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    let sleep = |s: f64| std::thread::sleep(Duration::from_secs_f64(s));
    transcribe_in_pieces(&AssemblyAI::new(key.trim())?, &audio, glossary, PIECE_SECONDS, progress, &sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        refuse_terms: bool,
        bodies: RefCell<Vec<Value>>,
        polls: RefCell<usize>,
    }

    fn fake(refuse_terms: bool) -> Fake {
        Fake { refuse_terms, bodies: RefCell::new(vec![]), polls: RefCell::new(0) }
    }

    impl Api for Fake {
        fn upload(&self, audio: Vec<u8>) -> Result<String, HttpError> {
            assert_eq!(&audio[0..4], b"RIFF");
            Ok("https://cdn/u1".into())
        }
        fn submit(&self, body: &Value) -> Result<String, HttpError> {
            self.bodies.borrow_mut().push(body.clone());
            if self.refuse_terms && body.get("keyterms_prompt").is_some() {
                return Err(HttpError { code: 400, body: r#"{"error":"keyterms_prompt not supported"}"#.into() });
            }
            Ok("t1".into())
        }
        fn get(&self, _id: &str) -> Result<Value, HttpError> {
            *self.polls.borrow_mut() += 1;
            if *self.polls.borrow() < 3 {
                return Ok(json!({"status": "processing"}));
            }
            Ok(json!({"status": "completed", "words": [
                {"text": "Halo,", "start": 100, "end": 400, "speaker": "A"},
                {"text": "semua.", "start": 400, "end": 900, "speaker": "A"},
                {"text": "Iya", "start": 1000, "end": 1200, "speaker": "B"},
                {"text": "pak.", "start": 1200, "end": 1500, "speaker": "B"},
            ]}))
        }
    }

    #[test]
    fn request_asks_for_indonesian_speakers_and_terms() {
        let glossary: Vec<String> =
            ["RUPTL", " ", "PLTU  Batam", "RUPTL", "a b c d e f g", &"x".repeat(51)].iter().map(|t| t.to_string()).collect();
        let body = request_body("u", &glossary);
        assert_eq!(body["language_code"], "id");
        assert_eq!(body["speaker_labels"], true);
        assert_eq!(body["speech_models"][1], "universal-2");
        assert_eq!(body["keyterms_prompt"], json!(["RUPTL", "PLTU Batam"]));
        assert!(request_body("u", &[]).get("keyterms_prompt").is_none());
    }

    #[test]
    fn waits_and_splits_by_speaker() {
        let sr = SAMPLE_RATE;
        let tone: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut audio = tone.clone();
        audio.extend(vec![0.0; sr]);
        audio.extend(tone);
        let api = fake(false);
        let slept = RefCell::new(0);
        let segs =
            transcribe_in_pieces(&api, &audio, &["PLN".into()], PIECE_SECONDS, &|_, _| {}, &|_| *slept.borrow_mut() += 1)
                .unwrap();
        assert_eq!(*slept.borrow(), 2);
        let got: Vec<(&str, &str)> = segs.iter().map(|s| (s.text.as_str(), s.speaker.as_str())).collect();
        assert_eq!(got, [("Halo, semua.", "0:A"), ("Iya pak.", "0:B")]);
        assert!((segs[0].start - 0.1).abs() < 1e-3);
    }

    #[test]
    fn asks_again_without_refused_terms() {
        let api = fake(true);
        run(&api, b"RIFF....".to_vec(), &["PLN".into()], &|_| {}).unwrap();
        let bodies = api.bodies.borrow();
        assert!(bodies[0].get("keyterms_prompt").is_some() && bodies[1].get("keyterms_prompt").is_none());
    }

    #[test]
    fn friendly_errors() {
        assert!(friendly(401, "Invalid API key").to_string().contains("did not accept the key"));
        assert!(friendly(400, "Your account balance is negative").to_string().contains("credit has run out"));
        assert!(friendly(500, "oops").to_string().contains("error 500"));
    }
}
