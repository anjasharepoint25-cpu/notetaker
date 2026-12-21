//! Speech-to-text with Whisper large-v3 on Groq (optional, needs a key): the
//! same steps as the Python app's groq.py. Groq's free plan includes the API:
//! up to 30 minutes of audio an hour and 2 hours a day. Pieces of at most 10
//! minutes (Groq takes files of up to 25 MB on the free plan), Indonesian,
//! Names & terms as a spelling hint. When the hourly limit is reached,
//! Notetaker waits as long as Groq says and carries on. Voices are told apart
//! on this computer.

use crate::audio::SAMPLE_RATE;
use crate::gemini::{plan_pieces, wav_bytes, words_to_segments, Word};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const URL: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
const MODEL: &str = "whisper-large-v3"; // the most accurate; "-turbo" is faster but less so
const LANGUAGE: &str = "id"; // Indonesian; English words in between still come through
const PIECE_SECONDS: f32 = 10.0 * 60.0; // 16 kHz WAV: about 19 MB
pub const PROMPT_CHARS: usize = 600; // Whisper reads at most 224 tokens of prompt
const MAX_WAIT: f64 = 65.0 * 60.0; // the free limit is per hour

/// Why a request failed; RateLimited carries how long Groq asks to wait.
#[derive(Debug)]
pub enum GroqError {
    RateLimited(f64),
    Other(anyhow::Error),
}

impl std::fmt::Display for GroqError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GroqError::RateLimited(_) => write!(
                f,
                "Groq's free limit is reached (30 minutes of audio an hour, 2 hours a day). Try again later."
            ),
            GroqError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for GroqError {}

/// Names & terms as a comma list, as many as fit.
pub fn prompt(glossary: &[String]) -> String {
    let mut out = String::new();
    let mut seen: Vec<String> = vec![];
    for term in glossary {
        let t = term.split_whitespace().collect::<Vec<_>>().join(" ");
        if t.is_empty() || seen.contains(&t) {
            continue;
        }
        let next = if out.is_empty() { t.clone() } else { format!("{out}, {t}") };
        if next.chars().count() > PROMPT_CHARS {
            break;
        }
        out = next;
        seen.push(t);
    }
    out
}

pub fn form_fields(glossary: &[String]) -> Vec<(String, String)> {
    let mut f: Vec<(String, String)> = [
        ("model", MODEL),
        ("language", LANGUAGE),
        ("response_format", "verbose_json"),
        ("timestamp_granularities[]", "word"),
        ("temperature", "0"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let hint = prompt(glossary);
    if !hint.is_empty() {
        f.push(("prompt".into(), hint));
    }
    f
}

/// Timed words from a verbose_json transcription.
pub fn words_of(response: &Value) -> Vec<Word> {
    let words = response.get("words").and_then(|w| w.as_array()).cloned().unwrap_or_default();
    words
        .iter()
        .filter_map(|w| {
            let text = w.get("word").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
            let start = w.get("start")?.as_f64()? as f32;
            let end = w.get("end").and_then(|e| e.as_f64()).map(|e| e as f32).unwrap_or(start);
            (!text.is_empty()).then_some(Word { text, start, end })
        })
        .collect()
}

fn friendly(code: u16, body: &str, retry_after: Option<&str>) -> GroqError {
    match code {
        429 => GroqError::RateLimited(retry_after.and_then(|r| r.trim().parse().ok()).unwrap_or(60.0)),
        401 | 403 => GroqError::Other(anyhow!("Groq did not accept the key. Check it under Settings.")),
        413 => GroqError::Other(anyhow!("The piece was too big for Groq.")),
        _ => {
            let short: String = body.chars().take(300).collect();
            GroqError::Other(anyhow!("Groq could not transcribe the recording (error {code}): {short}"))
        }
    }
}

/// Send; when the hourly free limit is hit, wait as Groq asks (up to an hour,
/// so a long meeting still gets done) and send again.
pub fn send_waiting(
    send: &dyn Fn() -> Result<Value, GroqError>,
    say: &dyn Fn(&str),
    sleep: &dyn Fn(f64),
) -> Result<Value, GroqError> {
    let mut waited = 0.0;
    loop {
        match send() {
            Err(GroqError::RateLimited(wait)) => {
                let wait = wait.max(1.0);
                if waited + wait > MAX_WAIT {
                    return Err(GroqError::RateLimited(wait));
                }
                say(&format!("Groq's free hourly limit is reached, waiting {:.0} min…", wait / 60.0));
                sleep(wait);
                waited += wait;
            }
            other => return other,
        }
    }
}

/// Sends one piece; a trait so tests can stand in for Groq.
pub trait Api {
    fn transcribe(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value, GroqError>;
}

pub struct Groq {
    key: String,
    http: reqwest::blocking::Client,
}

impl Groq {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }
}

impl Api for Groq {
    fn transcribe(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value, GroqError> {
        let (body, content_type) = crate::elevenlabs::multipart(&form_fields(glossary), &wav, "piece.wav");
        let resp = self
            .http
            .post(URL)
            .bearer_auth(&self.key)
            .header("Content-Type", content_type)
            .body(body)
            .send()
            .map_err(|e| GroqError::Other(anyhow!("Could not reach Groq: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let retry = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
            let body = resp.text().unwrap_or_default();
            return Err(friendly(status.as_u16(), &body, retry.as_deref()));
        }
        resp.json().map_err(|e| GroqError::Other(e.into()))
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
        let fraction = 0.05 + 0.95 * i as f32 / pieces.len() as f32;
        let message = if pieces.len() > 1 {
            format!("Sending to Groq… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to Groq…".into()
        };
        progress(fraction, &message);
        let wav = wav_bytes(&audio[*s..*e]);
        let response = send_waiting(&|| api.transcribe(wav.clone(), glossary), &|m| progress(fraction, m), sleep)
            .map_err(|e| anyhow!("{e}"))?;
        segments.extend(words_to_segments(&words_of(&response), *s as f32 / SAMPLE_RATE as f32));
    }
    progress(1.0, "Transcription finished");
    Ok(segments)
}

pub fn transcribe(path: &Path, key: &str, glossary: &[String], progress: Progress) -> Result<Vec<Segment>> {
    if key.trim().is_empty() {
        bail!("The Groq key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    let sleep = |s: f64| std::thread::sleep(Duration::from_secs_f64(s));
    transcribe_in_pieces(&Groq::new(key.trim())?, &audio, glossary, PIECE_SECONDS, progress, &sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn response(words: &[(&str, f32, f32)]) -> Value {
        let words: Vec<Value> = words.iter().map(|(w, s, e)| json!({"word": format!(" {w}"), "start": s, "end": e})).collect();
        json!({"text": "", "words": words})
    }

    #[test]
    fn form_asks_for_indonesian_words_and_terms() {
        let glossary: Vec<String> = ["RUPTL", " ", "PLTU  Batam", "RUPTL"].iter().map(|t| t.to_string()).collect();
        let f = form_fields(&glossary);
        let has = |k: &str, v: &str| f.iter().any(|(a, b)| a == k && b == v);
        assert!(has("model", "whisper-large-v3") && has("language", "id"));
        assert!(has("response_format", "verbose_json") && has("timestamp_granularities[]", "word"));
        assert!(has("prompt", "RUPTL, PLTU Batam"));
        assert!(!form_fields(&[]).iter().any(|(k, _)| k == "prompt"));
        let many: Vec<String> = (0..500).map(|i| format!("Term{i}")).collect();
        assert!(prompt(&many).len() <= PROMPT_CHARS);
    }

    #[test]
    fn reads_words() {
        let w = words_of(&response(&[("Halo,", 0.1, 0.4), ("semua.", 0.4, 0.9)]));
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Halo,", "semua."]);
        assert!(words_of(&json!({})).is_empty());
    }

    #[test]
    fn errors_and_waiting() {
        assert!(matches!(friendly(429, "", Some("75")), GroqError::RateLimited(w) if w == 75.0));
        assert!(friendly(401, "", None).to_string().contains("did not accept the key"));
        assert!(friendly(500, "oops", None).to_string().contains("error 500"));

        let tries = RefCell::new(vec![Ok(json!({"words": []})), Err(30.0), Err(120.0)]);
        let send = || match tries.borrow_mut().pop().unwrap() {
            Ok(v) => Ok(v),
            Err(w) => Err(GroqError::RateLimited(w)),
        };
        let slept = RefCell::new(vec![]);
        let said = RefCell::new(vec![]);
        let got = send_waiting(&send, &|m| said.borrow_mut().push(m.to_string()), &|s| slept.borrow_mut().push(s));
        assert!(got.is_ok());
        assert_eq!(*slept.borrow(), [120.0, 30.0]);
        assert!(said.borrow()[0].contains("waiting 2 min"));
        let always = || Err(GroqError::RateLimited(40.0 * 60.0));
        assert!(send_waiting(&always, &|_| {}, &|_| {}).is_err());
    }

    struct Fake {
        calls: RefCell<usize>,
    }

    impl Api for Fake {
        fn transcribe(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value, GroqError> {
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(glossary, ["RUPTL"]);
            *self.calls.borrow_mut() += 1;
            Ok(response(&[("Halo", 0.2, 0.5), ("RUPTL.", 0.5, 1.0)]))
        }
    }

    #[test]
    fn each_piece_is_sent() {
        let sr = SAMPLE_RATE;
        let tone: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut audio = tone.clone();
        audio.extend(vec![0.0; sr]);
        audio.extend(tone);
        let fake = Fake { calls: RefCell::new(0) };
        let segs = transcribe_in_pieces(&fake, &audio, &["RUPTL".into()], 3.5, &|_, _| {}, &|_| {}).unwrap();
        assert_eq!(*fake.calls.borrow(), 2);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].text, "Halo RUPTL.");
        assert!(segs[1].start > 3.0 && segs[0].speaker.is_empty());
    }
}
