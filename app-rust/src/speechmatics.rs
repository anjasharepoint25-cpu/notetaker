//! Speech-to-text with Speechmatics (optional, needs a key): the same steps as
//! the Python app's speechmatics.py. New accounts get free credit. Sent in one
//! piece, Indonesian, Names & terms as extra vocabulary, Speechmatics' speakers.

use crate::audio::SAMPLE_RATE;
use crate::elevenlabs::{multipart_as, to_segments};
use crate::gemini::{plan_pieces, wav_bytes, Word};
use crate::gladia::{read, HttpError};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const BASE: &str = "https://eu1.asr.api.speechmatics.com/v2";
const LANGUAGE: &str = "id"; // Indonesian
const OPERATING_POINT: &str = "enhanced";
const MAX_TERMS: usize = 100;
const MAX_TERM_CHARS: usize = 50;
const PIECE_SECONDS: f32 = 2.0 * 60.0 * 60.0;
const POLL_SECONDS: f64 = 3.0;
const MAX_POLL_SECONDS: f64 = 3.0 * 60.0 * 60.0;

pub fn config(glossary: &[String]) -> Value {
    let mut terms: Vec<String> = vec![];
    for term in glossary {
        let t = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() && t.chars().count() <= MAX_TERM_CHARS && !terms.contains(&t) {
            terms.push(t);
        }
        if terms.len() == MAX_TERMS {
            break;
        }
    }
    let mut tc = json!({"language": LANGUAGE, "operating_point": OPERATING_POINT, "diarization": "speaker"});
    if !terms.is_empty() {
        tc["additional_vocab"] = Value::Array(terms.into_iter().map(|t| json!({ "content": t })).collect());
    }
    json!({"type": "transcription", "transcription_config": tc})
}

/// Timed words, with their speaker ("S1"), from a json-v2 transcript.
/// Punctuation is stuck to the word before it.
pub fn words_of(transcript: &Value) -> Vec<(Word, String)> {
    let results = transcript.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default();
    let mut out: Vec<(Word, String)> = vec![];
    for r in &results {
        let alt = r.pointer("/alternatives/0").cloned().unwrap_or(Value::Null);
        let text = alt.get("content").and_then(|c| c.as_str()).unwrap_or("").trim().to_string();
        let Some(start) = r.get("start_time").and_then(|s| s.as_f64()) else { continue };
        if text.is_empty() {
            continue;
        }
        let punct = r.get("type").and_then(|t| t.as_str()) == Some("punctuation");
        let attaches_next = r.get("attaches_to").and_then(|a| a.as_str()) == Some("next");
        if punct && !attaches_next {
            if let Some(last) = out.last_mut() {
                last.0.text.push_str(&text);
                continue;
            }
        }
        let end = r.get("end_time").and_then(|e| e.as_f64()).unwrap_or(start);
        let speaker = alt.get("speaker").and_then(|s| s.as_str()).unwrap_or("");
        let speaker = if speaker == "UU" { "" } else { speaker };
        out.push((Word { text, start: start as f32, end: end as f32 }, speaker.to_string()));
    }
    out
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    let low = body.to_lowercase();
    if code == 0 {
        return anyhow!("Could not reach Speechmatics: {body}");
    }
    if code == 402 || low.contains("credit") || low.contains("balance") || low.contains("quota") {
        return anyhow!("Speechmatics' credit has run out. Top it up at speechmatics.com.");
    }
    match code {
        401 | 403 => anyhow!("Speechmatics did not accept the key. Check it under Settings."),
        429 => anyhow!("Speechmatics is busy (too many requests). Try again in a minute."),
        _ => {
            let short: String = body.chars().take(300).collect();
            anyhow!("Speechmatics could not transcribe the recording (error {code}): {short}")
        }
    }
}

/// The three calls; a trait so tests can stand in for Speechmatics.
pub trait Api {
    fn submit(&self, audio: Vec<u8>, config: &Value) -> Result<String, HttpError>;
    fn status(&self, id: &str) -> Result<Value, HttpError>;
    fn transcript(&self, id: &str) -> Result<Value, HttpError>;
}

pub struct Speechmatics {
    key: String,
    http: reqwest::blocking::Client,
}

impl Speechmatics {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }
}

impl Api for Speechmatics {
    fn submit(&self, audio: Vec<u8>, config: &Value) -> Result<String, HttpError> {
        let (body, ctype) =
            multipart_as(&[("config".to_string(), config.to_string())], &audio, "piece.wav", "data_file");
        let req = self.http.post(format!("{BASE}/jobs")).bearer_auth(&self.key).header("Content-Type", ctype).body(body);
        let v = read(req.send())?;
        v.get("id").and_then(|u| u.as_str()).map(str::to_string).ok_or(HttpError { code: 500, body: v.to_string() })
    }

    fn status(&self, id: &str) -> Result<Value, HttpError> {
        let v = read(self.http.get(format!("{BASE}/jobs/{id}")).bearer_auth(&self.key).send())?;
        Ok(v.get("job").cloned().unwrap_or(Value::Null))
    }

    fn transcript(&self, id: &str) -> Result<Value, HttpError> {
        read(self.http.get(format!("{BASE}/jobs/{id}/transcript?format=json-v2")).bearer_auth(&self.key).send())
    }
}

/// Send the audio, wait for the job and fetch the transcript.
pub fn run(api: &dyn Api, audio: Vec<u8>, glossary: &[String], sleep: &dyn Fn(f64)) -> Result<Value> {
    let http = |e: HttpError| friendly(e.code, &e.body);
    let id = api.submit(audio, &config(glossary)).map_err(http)?;
    let mut waited = 0.0;
    loop {
        let job = api.status(&id).map_err(http)?;
        match job.get("status").and_then(|s| s.as_str()) {
            Some("done") => return api.transcript(&id).map_err(http),
            Some(s @ ("rejected" | "deleted" | "expired")) => {
                let why = job.get("errors").map(|e| e.to_string()).unwrap_or_else(|| s.to_string());
                return Err(friendly(400, &why));
            }
            _ => {}
        }
        if waited >= MAX_POLL_SECONDS {
            bail!("Speechmatics took too long. Try again later.");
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
            format!("Sending to Speechmatics… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to Speechmatics…".into()
        };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let result = run(api, wav_bytes(&audio[*s..*e]), glossary, sleep)?;
        for mut seg in to_segments(&words_of(&result), *s as f32 / SAMPLE_RATE as f32) {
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
        bail!("The Speechmatics key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    let sleep = |s: f64| std::thread::sleep(Duration::from_secs_f64(s));
    transcribe_in_pieces(&Speechmatics::new(key.trim())?, &audio, glossary, progress, &sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        polls: RefCell<usize>,
    }

    impl Api for Fake {
        fn submit(&self, audio: Vec<u8>, config: &Value) -> Result<String, HttpError> {
            assert_eq!(&audio[0..4], b"RIFF");
            assert_eq!(config["transcription_config"]["language"], "id");
            Ok("j1".into())
        }
        fn status(&self, _id: &str) -> Result<Value, HttpError> {
            *self.polls.borrow_mut() += 1;
            Ok(json!({"status": if *self.polls.borrow() < 2 { "running" } else { "done" }}))
        }
        fn transcript(&self, _id: &str) -> Result<Value, HttpError> {
            let w = |t: &str, s: f64, e: f64, spk: &str| json!({"type": "word", "start_time": s, "end_time": e, "alternatives": [{"content": t, "speaker": spk}]});
            let p = |t: &str, s: f64| json!({"type": "punctuation", "start_time": s, "end_time": s, "attaches_to": "previous", "alternatives": [{"content": t, "speaker": "S1"}]});
            Ok(json!({"results": [w("Halo", 0.1, 0.4, "S1"), p(",", 0.4), w("semua", 0.4, 0.9, "S1"), p(".", 0.9), w("Iya", 1.0, 1.2, "S2"), w("pak", 1.2, 1.5, "S2")]}))
        }
    }

    #[test]
    fn config_has_indonesian_speakers_and_terms() {
        let g: Vec<String> = ["RUPTL", " ", "PLTU  Batam", "RUPTL"].iter().map(|t| t.to_string()).collect();
        let tc = &config(&g)["transcription_config"];
        assert_eq!(tc["diarization"], "speaker");
        assert_eq!(tc["additional_vocab"], json!([{"content": "RUPTL"}, {"content": "PLTU Batam"}]));
        assert!(config(&[])["transcription_config"].get("additional_vocab").is_none());
    }

    #[test]
    fn transcribes_with_speakers() {
        let sr = SAMPLE_RATE;
        let audio: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let segs = transcribe_in_pieces(&Fake { polls: RefCell::new(0) }, &audio, &[], &|_, _| {}, &|_| {}).unwrap();
        let got: Vec<(&str, &str)> = segs.iter().map(|s| (s.text.as_str(), s.speaker.as_str())).collect();
        assert_eq!(got, [("Halo, semua.", "0:S1"), ("Iya pak", "0:S2")]);
    }

    #[test]
    fn friendly_errors() {
        assert!(friendly(401, "").to_string().contains("did not accept the key"));
        assert!(friendly(400, "rejected").to_string().contains("error 400"));
    }
}
