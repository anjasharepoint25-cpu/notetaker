//! Speech-to-text with Deepgram Nova-3 (optional, needs a key): the same steps
//! as the Python app's deepgram.py. Used when chosen in Settings, or as a backup
//! when Gemini fails. Pieces of at most 25 minutes, Deepgram's Indonesian mode,
//! Names & terms as key terms. Voices are told apart locally.

use crate::audio::SAMPLE_RATE;
use crate::gemini::{plan_pieces, wav_bytes, words_to_segments, Word, PIECE_SECONDS};
use crate::transcribe::{split_points, Progress, Segment};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

const URL: &str = "https://api.deepgram.com/v1/listen";
const MAX_TERMS: usize = 50; // Deepgram advises the 20-50 most important terms
const MAX_EXTRA: usize = 3; // letters Deepgram may tack onto an acronym ("RUPTLENG")

pub fn query(glossary: &[String]) -> Vec<(String, String)> {
    let mut q: Vec<(String, String)> = [
        ("model", "nova-3"),
        // Indonesian, not the mixed-language mode: on real meetings it splits
        // sentences properly and hears Indonesian better, and still writes the
        // English words people drop in ("restart", "start server").
        ("language", "id"),
        ("smart_format", "true"),
        ("punctuate", "true"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for term in glossary.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).take(MAX_TERMS) {
        q.push(("keyterm".into(), term.to_string()));
    }
    q
}

/// Timed words from a Deepgram /listen response.
pub fn words_of(response: &Value) -> Vec<Word> {
    let words = response
        .pointer("/results/channels/0/alternatives/0/words")
        .and_then(|w| w.as_array())
        .cloned()
        .unwrap_or_default();
    words
        .iter()
        .filter_map(|w| {
            let text = w
                .get("punctuated_word")
                .or_else(|| w.get("word"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let start = w.get("start")?.as_f64()? as f32;
            let end = w.get("end").and_then(|e| e.as_f64()).map(|e| e as f32).unwrap_or(start);
            (!text.is_empty()).then_some(Word { text, start, end })
        })
        .collect()
}

/// Cuts letters Deepgram's Indonesian mode tacks onto ALL-CAPS terms: with key
/// terms it sometimes runs the term into the next sound, so "RUPTL" comes back
/// as "RUPTLENG". A word in capitals that starts with an ALL-CAPS term of 3+
/// letters and has at most 3 letters more is set back to the term. Terms that
/// are in the list as they are ("PLTGU" next to "PLTG") stay, and an added
/// "NYA" is written the Indonesian way ("PLN-nya").
pub fn snap_acronyms(words: &mut [Word], glossary: &[String]) {
    let is_caps = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_uppercase());
    let caps: Vec<&str> = glossary.iter().map(|t| t.trim()).filter(|t| is_caps(t)).collect();
    let mut prefixes: Vec<&str> = caps.iter().copied().filter(|t| t.len() >= 3).collect();
    prefixes.sort_by_key(|t| std::cmp::Reverse(t.len()));
    for w in words.iter_mut() {
        let split = w.text.find(|c: char| !c.is_ascii_uppercase()).unwrap_or(w.text.len());
        let (core, tail) = w.text.split_at(split);
        if !is_caps(core) || tail.chars().any(|c| c.is_alphanumeric() || c == '_') || caps.contains(&core) {
            continue;
        }
        if let Some(term) = prefixes.iter().find(|t| core.starts_with(**t) && core.len() - t.len() <= MAX_EXTRA) {
            let nya = if &core[term.len()..] == "NYA" { "-nya" } else { "" };
            w.text = format!("{term}{nya}{tail}");
        }
    }
}

fn friendly(code: u16, body: &str) -> anyhow::Error {
    match code {
        401 | 403 => anyhow!("Deepgram did not accept the key. Check it under Settings."),
        402 => anyhow!("Deepgram's credit has run out. Top it up at console.deepgram.com."),
        429 => anyhow!("Deepgram is busy (too many requests). Try again in a minute."),
        _ if body.to_uppercase().contains("INSUFFICIENT") => {
            anyhow!("Deepgram's credit has run out. Top it up at console.deepgram.com.")
        }
        _ => {
            let short: String = body.chars().take(300).collect();
            anyhow!("Deepgram could not transcribe the recording (error {code}): {short}")
        }
    }
}

/// Sends one piece; a trait so tests can stand in for Deepgram.
pub trait Api {
    fn listen(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value>;
}

pub struct Deepgram {
    key: String,
    http: reqwest::blocking::Client,
}

impl Deepgram {
    pub fn new(key: &str) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30 * 60))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { key: key.to_string(), http })
    }
}

impl Api for Deepgram {
    fn listen(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value> {
        let resp = self
            .http
            .post(URL)
            .query(&query(glossary))
            .header("Authorization", format!("Token {}", self.key))
            .header("Content-Type", "audio/wav")
            .body(wav)
            .send()
            .map_err(|e| anyhow!("Could not reach Deepgram: {e}"))?;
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
            format!("Sending to Deepgram… {} of {}", i + 1, pieces.len())
        } else {
            "Sending to Deepgram…".into()
        };
        progress(0.05 + 0.95 * i as f32 / pieces.len() as f32, &message);
        let response = api.listen(wav_bytes(&audio[*s..*e]), glossary)?;
        let mut words = words_of(&response);
        snap_acronyms(&mut words, glossary);
        segments.extend(words_to_segments(&words, *s as f32 / SAMPLE_RATE as f32));
    }
    progress(1.0, "Transcription finished");
    Ok(segments)
}

pub fn transcribe(path: &Path, key: &str, glossary: &[String], progress: Progress) -> Result<Vec<Segment>> {
    if key.trim().is_empty() {
        bail!("The Deepgram key is not set up yet. Add it under Settings.");
    }
    progress(0.0, "Preparing the audio…");
    let audio = crate::audio::load(path)?;
    transcribe_in_pieces(&Deepgram::new(key.trim())?, &audio, glossary, PIECE_SECONDS, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    fn response(words: &[(&str, f32, f32)]) -> Value {
        let words: Vec<Value> = words
            .iter()
            .map(|(w, s, e)| json!({"word": w.to_lowercase(), "punctuated_word": w, "start": s, "end": e}))
            .collect();
        json!({"results": {"channels": [{"alternatives": [{"words": words}]}]}})
    }

    #[test]
    fn query_asks_for_both_languages_and_terms() {
        let q = query(&["RUPTL".into(), " ".into(), "PLTU Batam".into()]);
        let has = |k: &str, v: &str| q.iter().any(|(a, b)| a == k && b == v);
        assert!(has("model", "nova-3") && has("language", "id"));
        assert!(!q.iter().any(|(k, _)| k == "language_hint"));
        assert!(has("keyterm", "RUPTL") && has("keyterm", "PLTU Batam"));
        assert_eq!(q.iter().filter(|(k, _)| k == "keyterm").count(), 2);
    }

    #[test]
    fn reads_punctuated_words() {
        let w = words_of(&response(&[("Halo,", 0.1, 0.4), ("semua.", 0.4, 0.9)]));
        assert_eq!(w, vec![
            Word { text: "Halo,".into(), start: 0.1, end: 0.4 },
            Word { text: "semua.".into(), start: 0.4, end: 0.9 },
        ]);
        assert!(words_of(&json!({})).is_empty());
    }

    #[test]
    fn acronyms_with_extra_letters_are_set_back() {
        let cases = [
            ("RUPTLENG", "RUPTL"),
            ("RUPTLENG,", "RUPTL,"),
            ("PLTGU", "PLTGU"), // a term of its own, not PLTG + U
            ("PLTGUX", "PLTGU"),
            ("PLNNYA", "PLN-nya"),
            ("COD.", "COD."),
            ("RUPTLNYAX", "RUPTLNYAX"), // 4 letters more: left alone
            ("Rupiah", "Rupiah"),
            ("OK", "OK"),
            ("PLN-nya", "PLN-nya"),
            ("MOU", "MOU"),
        ];
        let mut words: Vec<Word> =
            cases.iter().map(|(t, _)| Word { text: t.to_string(), start: 0.0, end: 0.1 }).collect();
        let glossary: Vec<String> =
            ["RUPTL", "PLTG", "PLTGU", "PLN", "COD", "MoM", "OK", "PLTU Batam"].iter().map(|t| t.to_string()).collect();
        snap_acronyms(&mut words, &glossary);
        let got: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        let want: Vec<&str> = cases.iter().map(|(_, w)| *w).collect();
        assert_eq!(got, want);
    }

    struct Fake {
        calls: RefCell<usize>,
    }

    impl Api for Fake {
        fn listen(&self, wav: Vec<u8>, glossary: &[String]) -> Result<Value> {
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(glossary, ["RUPTL"]);
            *self.calls.borrow_mut() += 1;
            Ok(response(&[("Halo", 0.2, 0.5), ("RUPTLENG.", 0.5, 1.0)]))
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
        let segs = transcribe_in_pieces(&fake, &audio, &["RUPTL".into()], 3.5, &|_, _| {}).unwrap();
        assert_eq!(*fake.calls.borrow(), 2);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].text, "Halo RUPTL.");
        assert!(segs[1].start > 3.0);
    }
}
