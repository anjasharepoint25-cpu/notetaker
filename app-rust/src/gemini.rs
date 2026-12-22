//! Speech-to-text with Google's Gemini 3.5 Transcribe (optional, needs a key).
//! The same steps as the Python app's gemini.py: the recording is cut at
//! pauses into pieces of at most 25 minutes (Gemini's limit with word times is
//! 30), each piece is uploaded, written down word by word with times, and the
//! words are put back together into lines. Telling voices apart still happens
//! on this computer. Names & terms are not sent: Gemini doesn't allow custom
//! vocabulary together with word times; Claude still uses them for the minutes.

use crate::audio::SAMPLE_RATE;
use crate::transcribe::{is_hallucination, split_points, split_sentences, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const BASE: &str = "https://generativelanguage.googleapis.com";
const MODEL: &str = "gemini-transcribe-1"; // replaces gemini-3.5-transcribe, same requests
pub const PIECE_SECONDS: f32 = 25.0 * 60.0;
const LINE_PAUSE: f32 = 1.0;
const LINE_MAX_SECONDS: f32 = 30.0;

const ID_WORDS: &str = "yang dan di ini itu untuk dengan tidak ada kita saya akan dari ke juga sudah \
bisa kalau jadi nya ya kami mereka pada atau dalam sama lagi belum harus \
karena tapi apa gimana nanti sih dong kan aja udah gak nggak enggak";
const EN_WORDS: &str = "the and is to of we you that it for this are have will be on with not \
can what so if they our was would just there do your about which \
everyone morning good thank thanks please yes let lets";

/// Join utterance ranges into pieces no longer than `piece_seconds`.
pub fn plan_pieces(ranges: &[(usize, usize)], piece_seconds: f32) -> Vec<(usize, usize)> {
    let limit = (piece_seconds * SAMPLE_RATE as f32) as usize;
    let mut pieces: Vec<(usize, usize)> = vec![];
    for &(s, e) in ranges {
        match pieces.last_mut() {
            Some(last) if e - last.0 <= limit => last.1 = e,
            _ => pieces.push((s, e)),
        }
    }
    pieces
}

/// "en" or "id", from common little words (Gemini doesn't say).
pub fn guess_language(text: &str) -> String {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()).collect();
    let count = |list: &str| words.iter().filter(|w| list.split(' ').any(|x| x == **w)).count();
    if count(EN_WORDS) > count(ID_WORDS) { "en".into() } else { "id".into() }
}

fn seconds(v: Option<&Value>) -> Option<f32> {
    v?.as_str()?.trim().trim_end_matches('s').parse().ok()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

fn walk<'a>(v: &'a Value, out: &mut Vec<&'a serde_json::Map<String, Value>>) {
    match v {
        Value::Object(m) => {
            out.push(m);
            m.values().for_each(|x| walk(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
        _ => {}
    }
}

/// The timed words and the plain transcript in an interaction response.
pub fn words_and_text(response: &Value) -> (Vec<Word>, String) {
    let mut nodes = vec![];
    walk(response.get("steps").or_else(|| response.get("outputs")).unwrap_or(response), &mut nodes);
    let (mut words, mut texts) = (vec![], vec![]);
    for node in nodes {
        match node.get("type").and_then(|t| t.as_str()) {
            Some("word_info") => {
                let text = node.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
                if let (false, Some(start)) = (text.is_empty(), seconds(node.get("start_offset"))) {
                    let end = seconds(node.get("end_offset")).unwrap_or(start);
                    words.push(Word { text, start, end });
                }
            }
            Some("text") => {
                if let Some(t) = node.get("text").and_then(|t| t.as_str()) {
                    if !t.trim().is_empty() {
                        texts.push(t.trim().to_string());
                    }
                }
            }
            _ => {}
        }
    }
    (words, texts.join(" "))
}

fn round2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

/// Put timed words back into lines: a new line after a sentence ends, after
/// a pause, or when a line gets long.
pub fn words_to_segments(words: &[Word], offset: f32) -> Vec<Segment> {
    let tidy = regex::Regex::new(r"\s+([,.!?;:%)])").expect("valid regex");
    let mut out = vec![];
    let mut line: Vec<&Word> = vec![];
    let flush = |line: &mut Vec<&Word>, out: &mut Vec<Segment>| {
        if line.is_empty() {
            return;
        }
        let joined = line.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        let text = tidy.replace_all(&joined, "$1").trim().to_string();
        if text.chars().any(|c| c.is_alphanumeric()) && !is_hallucination(&text) {
            let last = line[line.len() - 1];
            out.push(Segment {
                start: round2(offset + line[0].start),
                end: round2(offset + last.end.max(last.start)),
                language: guess_language(&text),
                text,
                ..Default::default()
            });
        }
        line.clear();
    };
    for (i, word) in words.iter().enumerate() {
        if let (Some(first), Some(prev)) = (line.first(), line.last()) {
            if word.start - prev.end >= LINE_PAUSE || word.start - first.start >= LINE_MAX_SECONDS {
                flush(&mut line, &mut out);
            }
        }
        line.push(word);
        let ends_sentence = word.text.ends_with(['.', '!', '?']);
        let next_starts_sentence = match words.get(i + 1) {
            None => true,
            Some(n) => n.text.chars().next().map(|c| c.is_uppercase() || !c.is_alphabetic()).unwrap_or(true),
        };
        if ends_sentence && next_starts_sentence {
            flush(&mut line, &mut out);
        }
    }
    flush(&mut line, &mut out);
    out
}

/// 16 kHz mono 16-bit WAV, in memory.
pub fn wav_bytes(audio: &[f32]) -> Vec<u8> {
    let data_len = (audio.len() * 2) as u32;
    let rate = SAMPLE_RATE as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in audio {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}

/// Talks to the Gemini API. A trait so tests can stand in for Google.
pub trait Api {
    fn upload(&self, wav: Vec<u8>) -> Result<(String, String)>; // (name, uri)
    fn transcribe(&self, uri: &str) -> Result<Value>;
    fn delete(&self, name: &str);
}

pub struct Google {
    key: String,
    http: reqwest::blocking::Client,
}

impl Google {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }

    fn check(resp: reqwest::blocking::Response) -> Result<reqwest::blocking::Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().unwrap_or_default();
        Err(friendly(status.as_u16(), &body))
    }
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    if code == 401 || code == 403 || body.contains("API key") || body.contains("API_KEY") {
        return anyhow!("Gemini did not accept the key. Check it under Settings.");
    }
    if code == 429 || body.contains("RESOURCE_EXHAUSTED") {
        return anyhow!("Gemini's usage limit was reached. Try again later or check your plan.");
    }
    let short: String = body.chars().take(300).collect();
    anyhow!("Gemini could not transcribe the recording (error {code}): {short}")
}

impl Api for Google {
    fn upload(&self, wav: Vec<u8>) -> Result<(String, String)> {
        let len = wav.len().to_string();
        let start = Self::check(
            self.http
                .post(format!("{BASE}/upload/v1beta/files"))
                .header("x-goog-api-key", &self.key)
                .header("X-Goog-Upload-Protocol", "resumable")
                .header("X-Goog-Upload-Command", "start")
                .header("X-Goog-Upload-Header-Content-Length", &len)
                .header("X-Goog-Upload-Header-Content-Type", "audio/wav")
                .json(&json!({"file": {"mime_type": "audio/wav", "size_bytes": wav.len()}}))
                .send()?,
        )?;
        let url = start
            .headers()
            .get("x-goog-upload-url")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| anyhow!("Gemini did not accept the upload"))?
            .to_string();
        let done: Value = Self::check(
            self.http
                .post(url)
                .header("X-Goog-Upload-Command", "upload, finalize")
                .header("X-Goog-Upload-Offset", "0")
                .body(wav)
                .send()?,
        )?
        .json()?;
        let file = done.get("file").unwrap_or(&done);
        let name = file.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let uri = file.get("uri").and_then(|v| v.as_str()).unwrap_or_default().to_string();
        if name.is_empty() || uri.is_empty() {
            bail!("Gemini did not accept the upload");
        }
        // audio is usually ready at once
        let mut state = file.get("state").and_then(|v| v.as_str()).unwrap_or("").to_string();
        for _ in 0..60 {
            if state != "PROCESSING" {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
            let f: Value = Self::check(
                self.http.get(format!("{BASE}/v1beta/{name}")).header("x-goog-api-key", &self.key).send()?,
            )?
            .json()?;
            state = f.get("state").and_then(|v| v.as_str()).unwrap_or("").to_string();
        }
        if state == "FAILED" {
            bail!("Gemini could not read the uploaded audio.");
        }
        Ok((name, uri))
    }

    fn transcribe(&self, uri: &str) -> Result<Value> {
        let body = json!({
            "model": MODEL,
            "input": [{"type": "user_input", "content": [{"type": "audio", "uri": uri, "mime_type": "audio/wav"}]}],
            "generation_config": {"transcription_config": {
                "mode": {"type": "verbatim"},
                "timestamp_granularities": ["word"],
                "language_codes": ["id-ID", "en-US"],
            }},
        });
        let mut resp: Value = Self::check(
            self.http
                .post(format!("{BASE}/v1beta/interactions"))
                .header("x-goog-api-key", &self.key)
                .json(&body)
                .send()?,
        )?
        .json()?;
        // normally finished at once; wait if Google says it is still working
        for _ in 0..360 {
            match resp.get("status").and_then(|s| s.as_str()) {
                Some("in_progress") | Some("queued") | Some("pending") => {}
                Some("failed") | Some("cancelled") => bail!("Gemini could not transcribe the recording."),
                _ => break,
            }
            let id = resp.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            std::thread::sleep(Duration::from_secs(5));
            resp = Self::check(
                self.http
                    .get(format!("{BASE}/v1beta/interactions/{id}?stream=false"))
                    .header("x-goog-api-key", &self.key)
                    .send()?,
            )?
            .json()?;
        }
        Ok(resp)
    }

    fn delete(&self, name: &str) {
        // if this fails, Google deletes the file by itself after 48 hours
        let _ = self.http.delete(format!("{BASE}/v1beta/{name}")).header("x-goog-api-key", &self.key).send();
    }
}

pub fn transcribe_samples(api: &dyn Api, audio: &[f32], progress: Progress) -> Result<Vec<Segment>> {
    transcribe_in_pieces(api, audio, PIECE_SECONDS, progress)
}

fn transcribe_in_pieces(api: &dyn Api, audio: &[f32], piece_seconds: f32, progress: Progress) -> Result<Vec<Segment>> {
    let ranges: Vec<(usize, usize)> = split_points(audio)
        .into_iter()
        .filter(|(s, e)| audio[*s..*e].iter().any(|x| x.abs() >= 1e-3))
        .collect();
    if ranges.is_empty() {
        return Ok(vec![]);
    }
    let pieces = plan_pieces(&ranges, piece_seconds);
    let mut segments = vec![];
    for (i, (s, e)) in pieces.iter().enumerate() {
        let message =
            if pieces.len() > 1 { format!("Sending to Gemini… {} of {}", i + 1, pieces.len()) } else { "Sending to Gemini…".into() };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let (name, uri) = api.upload(wav_bytes(&audio[*s..*e]))?;
        let response = api.transcribe(&uri);
        api.delete(&name);
        let response = response?;
        let offset = *s as f32 / SAMPLE_RATE as f32;
        let (words, text) = words_and_text(&response);
        if !words.is_empty() {
            segments.extend(words_to_segments(&words, offset));
        } else if !text.trim().is_empty() && !is_hallucination(&text) {
            // no word times came back: keep the text for the whole piece
            let whole = Segment {
                start: round2(offset),
                end: round2(*e as f32 / SAMPLE_RATE as f32),
                language: guess_language(&text),
                text: text.trim().to_string(),
                ..Default::default()
            };
            segments.extend(split_sentences(&whole));
        }
    }
    progress(1.0, "Transcription finished");
    Ok(segments)
}

pub fn transcribe(path: &Path, key: &str, progress: Progress) -> Result<Vec<Segment>> {
    if key.trim().is_empty() {
        bail!("The Gemini key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    transcribe_samples(&Google::new(key.trim())?, &audio, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn word(text: &str, start: f32, end: f32) -> Value {
        json!({"type": "word_info", "text": text, "start_offset": format!("{start:.3}s"), "end_offset": format!("{end:.3}s")})
    }

    fn response(words: Vec<Value>) -> Value {
        json!({"id": "x", "status": "completed", "steps": [{"type": "model_output", "content": [{"type": "text", "text": "", "annotations": words}]}]})
    }

    #[test]
    fn pieces_stay_under_the_limit() {
        let sr = SAMPLE_RATE;
        let ranges: Vec<(usize, usize)> = (0..30).map(|i| (i * 10 * sr, (i + 1) * 10 * sr)).collect();
        let pieces = plan_pieces(&ranges, 100.0);
        assert!(pieces.iter().all(|(s, e)| e - s <= 100 * sr));
        assert_eq!((pieces[0].0, pieces.last().unwrap().1), (0, 300 * sr));
        assert!(pieces.windows(2).all(|w| w[0].1 == w[1].0));
    }

    #[test]
    fn words_become_lines() {
        let r = response(vec![
            word("Oke,", 0.0, 0.3), word("kita", 0.3, 0.5), word("mulai.", 0.5, 0.9),
            word("Morning", 1.0, 1.3), word("everyone!", 1.3, 1.8),
            word("Jadi", 4.0, 4.2), word("untuk", 4.2, 4.4), word("RUPTL", 4.4, 4.9),
        ]);
        let (words, _) = words_and_text(&r);
        let lines = words_to_segments(&words, 60.0);
        let texts: Vec<&str> = lines.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["Oke, kita mulai.", "Morning everyone!", "Jadi untuk RUPTL"]);
        let langs: Vec<&str> = lines.iter().map(|s| s.language.as_str()).collect();
        assert_eq!(langs, ["id", "en", "id"]);
        assert_eq!((lines[0].start, lines[2].start, lines[2].end), (60.0, 64.0, 64.9));
    }

    #[test]
    fn wav_header_is_right() {
        let b = wav_bytes(&[0.0, 0.5, -0.5]);
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(b.len(), 44 + 6);
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 6);
    }

    struct Fake {
        uploads: RefCell<Vec<usize>>,
        deleted: RefCell<Vec<String>>,
    }

    impl Api for Fake {
        fn upload(&self, wav: Vec<u8>) -> Result<(String, String)> {
            self.uploads.borrow_mut().push(wav.len());
            let n = self.uploads.borrow().len();
            Ok((format!("files/{n}"), format!("uri{n}")))
        }
        fn transcribe(&self, uri: &str) -> Result<Value> {
            Ok(response(vec![word("Halo", 0.2, 0.5), word(&format!("semua {uri}."), 0.5, 1.0)]))
        }
        fn delete(&self, name: &str) {
            self.deleted.borrow_mut().push(name.to_string());
        }
    }

    #[test]
    fn each_piece_is_sent_and_deleted() {
        let sr = SAMPLE_RATE;
        let tone: Vec<f32> = (0..3 * sr).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
        let mut audio = tone.clone();
        audio.extend(vec![0.0; sr]);
        audio.extend(tone);
        let fake = Fake { uploads: RefCell::new(vec![]), deleted: RefCell::new(vec![]) };
        let segs = transcribe_in_pieces(&fake, &audio, 3.5, &|_, _| {}).unwrap();
        assert_eq!(fake.uploads.borrow().len(), 2);
        assert_eq!(*fake.deleted.borrow(), ["files/1", "files/2"]);
        let texts: Vec<&str> = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["Halo semua uri1.", "Halo semua uri2."]);
        assert_eq!(segs[0].start, 0.2);
        assert!(segs[1].start > 3.0); // the second piece keeps its place in time
    }
}
