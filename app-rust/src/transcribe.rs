//! Speech to text for meetings in English, Indonesian, or a mix of both.
//!
//! How it works (same idea as the first version of the app):
//! 1. Cut the audio into utterances at pauses.
//! 2. Recognise the language of each utterance (cheaply: only as much audio
//!    as the utterance needs is encoded).
//! 3. Join neighbouring utterances of the same language into ~30 s windows and
//!    write them down with that language fixed, so Whisper never "translates".
//! 4. Split the result into sentences and drop invented phrases.

use crate::audio::SAMPLE_RATE;
use anyhow::{anyhow, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::OnceLock;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

const FRAME_SECONDS: f32 = 0.03;
const MIN_PAUSE_SECONDS: f32 = 0.3;
const MIN_PIECE_SECONDS: f32 = 1.5;
const MAX_PIECE_SECONDS: f32 = 30.0;

/// Phrases Whisper tends to invent on silence or noise (from its training videos).
const HALLUCINATIONS: &[&str] = &[
    "thank you for watching",
    "thanks for watching",
    "terima kasih telah menonton",
    "terima kasih sudah menonton",
    "jangan lupa subscribe",
    "like and subscribe",
    "sampai jumpa di video",
    "subtitles by",
    "amara org",
];

const MIXED_LANGUAGE_HINT: &str = "Rapat ini campuran Bahasa Indonesia dan English. \
Kita perlu follow up sama client minggu depan, oke? Let's finalize the timeline dulu.";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    pub start: f32,
    pub end: f32,
    pub text: String,
    pub language: String,
    #[serde(default)]
    pub source: String,
    /// e.g. "Speaker 2" when voices were told apart
    #[serde(default)]
    pub speaker: String,
}

pub type Progress<'a> = &'a dyn Fn(f32, &str);

// ---------------------------------------------------------------------------
// Cutting audio into utterances

fn frame_energy(audio: &[f32]) -> (Vec<f32>, usize) {
    let frame = ((FRAME_SECONDS * SAMPLE_RATE as f32) as usize).max(1);
    let energy = audio
        .chunks_exact(frame)
        .map(|c| (c.iter().map(|x| x * x).sum::<f32>() / frame as f32).sqrt())
        .collect();
    (energy, frame)
}

fn percentile(values: &[f32], p: f32) -> f32 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((v.len() - 1) as f32 * p / 100.0).round() as usize;
    v[idx.min(v.len() - 1)]
}

/// Bring a quiet recording (mic far away or turned down) up to a normal level,
/// so speech isn't mistaken for silence and the model doesn't have to guess.
pub fn normalize(audio: &[f32]) -> Vec<f32> {
    let step = (audio.len() / 200_000).max(1);
    let mut peaks: Vec<f32> = audio.iter().step_by(step).map(|x| x.abs()).collect();
    if peaks.is_empty() {
        return audio.to_vec();
    }
    // the loudest 0.1% are clicks and bumps; aim the rest of the peaks at 0.7
    let k = ((peaks.len() as f32) * 0.999) as usize;
    let k = k.min(peaks.len() - 1);
    let peak = *peaks.select_nth_unstable_by(k, |a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)).1;
    let gain = if peak > 1e-4 { (0.7 / peak).clamp(1.0, 30.0) } else { 1.0 };
    if gain <= 1.05 {
        return audio.to_vec();
    }
    audio.iter().map(|x| (x * gain).clamp(-1.0, 1.0)).collect()
}

/// (start, end) sample ranges, one per utterance, cut at pauses.
pub fn split_points(audio: &[f32]) -> Vec<(usize, usize)> {
    let total = audio.len();
    if total == 0 {
        return vec![];
    }
    let (energy, frame) = frame_energy(audio);
    if energy.is_empty() {
        return vec![(0, total)];
    }
    let floor = percentile(&energy, 10.0);
    let loud = percentile(&energy, 90.0);
    let threshold = (floor * 4.0).min(loud * 0.25).max(0.005);
    let quiet: Vec<bool> = energy.iter().map(|e| *e < threshold).collect();
    let min_run = (MIN_PAUSE_SECONDS / FRAME_SECONDS) as usize;

    let mut cuts = vec![0usize];
    let mut i = 0;
    while i < quiet.len() {
        if quiet[i] {
            let mut j = i;
            while j < quiet.len() && quiet[j] {
                j += 1;
            }
            if j - i >= min_run {
                cuts.push(((i + j) / 2) * frame);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    cuts.push(total);

    // join pieces too short to recognise reliably
    let min_piece = (MIN_PIECE_SECONDS * SAMPLE_RATE as f32) as usize;
    let mut merged: Vec<(usize, usize)> = vec![];
    let mut pending = 0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b <= a {
            continue;
        }
        if b - pending < min_piece && b != total {
            continue;
        }
        if b == total && b - pending < min_piece && !merged.is_empty() {
            break; // a short bit at the very end joins the piece before it
        }
        merged.push((pending, b));
        pending = b;
    }
    if pending < total {
        match merged.last_mut() {
            Some(last) => last.1 = total,
            None => merged.push((0, total)),
        }
    }

    // cut pieces that are too long at their quietest moment
    let max_len = (MAX_PIECE_SECONDS * SAMPLE_RATE as f32) as usize;
    let mut out = vec![];
    for (mut a, b) in merged {
        while b - a > max_len {
            let (lo, hi) = (a + max_len / 2, a + max_len);
            let sub = &energy[(lo / frame).min(energy.len())..(hi / frame).min(energy.len())];
            let cut = if sub.is_empty() {
                hi
            } else {
                let k = sub
                    .iter()
                    .enumerate()
                    .min_by(|x, y| x.1.partial_cmp(y.1).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|(k, _)| k)
                    .unwrap_or(0);
                lo + k * frame
            };
            out.push((a, cut));
            a = cut;
        }
        out.push((a, b));
    }
    out
}

pub fn build_prompt(glossary: &[String]) -> String {
    // Earlier text is deliberately left out: if it is in the other language,
    // it pushes Whisper to translate.
    // Whisper reads at most ~220 tokens of prompt: the first terms matter most
    // (your own terms, then the dictionaries)
    const TERMS_CHARS: usize = 420;
    let mut terms: Vec<&str> = vec![];
    let mut len = 0;
    for t in glossary {
        let add = t.chars().count() + if terms.is_empty() { 0 } else { 2 };
        if len + add > TERMS_CHARS {
            break;
        }
        len += add;
        terms.push(t);
    }
    let mut p = MIXED_LANGUAGE_HINT.to_string();
    if !terms.is_empty() {
        p.push_str(&format!(" Nama & istilah / Names & terms: {}.", terms.join(", ")));
    }
    p
}

/// Group consecutive utterances of the same language into ~30 s windows.
pub fn pack_windows(ranges: &[(usize, usize)], langs: &[String]) -> Vec<Vec<(usize, usize)>> {
    let limit = ((MAX_PIECE_SECONDS - 0.5) * SAMPLE_RATE as f32) as usize;
    let mut windows: Vec<Vec<(usize, usize)>> = vec![];
    let mut previous: Option<&String> = None;
    for (range, lang) in ranges.iter().zip(langs) {
        let fits = windows.last().map(|w| range.1 - w[0].0 <= limit).unwrap_or(false);
        if fits && previous == Some(lang) {
            windows.last_mut().unwrap().push(*range);
        } else {
            windows.push(vec![*range]);
        }
        previous = Some(lang);
    }
    windows
}

/// Short or unsure bits ("uhh", "oke") take the language around them. Switching
/// away from the meeting's main language needs a clearer signal, because a
/// misjudged line comes out as a made-up translation.
pub fn smooth_languages(detected: &[(String, f32)], durations: &[f32]) -> Vec<String> {
    let mut langs: Vec<String> = detected.iter().map(|(l, _)| l.clone()).collect();
    let spoken = |lang: &str| -> f32 {
        detected.iter().zip(durations).filter(|((l, _), _)| l == lang).map(|(_, d)| d).sum()
    };
    let main = if spoken("en") > spoken("id") { "en" } else { "id" };
    let sure: Vec<bool> = detected
        .iter()
        .zip(durations)
        .map(|((lang, conf), dur)| {
            if lang == main { *conf >= 0.8 && *dur >= 2.5 } else { *conf >= 0.9 && *dur >= 2.0 }
        })
        .collect();
    for i in 0..langs.len() {
        if sure[i] {
            continue;
        }
        let before = (0..i).rev().find(|&j| sure[j]).map(|j| detected[j].0.clone());
        let after = (i + 1..langs.len()).find(|&j| sure[j]).map(|j| detected[j].0.clone());
        langs[i] = before.or(after).unwrap_or_else(|| main.to_string());
    }
    langs
}

fn sentence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[.!?]+\s+").unwrap())
}

/// Break a long segment into sentences, spreading its time over them.
pub fn split_sentences(seg: &Segment) -> Vec<Segment> {
    let mut parts = vec![];
    let mut last = 0;
    for m in sentence_re().find_iter(&seg.text) {
        let end = m.start() + m.as_str().trim_end().len();
        parts.push(seg.text[last..end].trim().to_string());
        last = m.end();
    }
    parts.push(seg.text[last..].trim().to_string());
    parts.retain(|p| !p.is_empty());
    if parts.len() <= 1 || seg.end <= seg.start {
        return vec![seg.clone()];
    }
    let total: usize = parts.iter().map(|p| p.chars().count()).sum();
    let mut t = seg.start;
    parts
        .into_iter()
        .map(|p| {
            let dur = (seg.end - seg.start) * p.chars().count() as f32 / total as f32;
            let s = Segment {
                start: round2(t),
                end: round2(t + dur),
                text: p,
                language: seg.language.clone(),
                source: seg.source.clone(),
                speaker: seg.speaker.clone(),
            };
            t += dur;
            s
        })
        .collect()
}

fn round2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

pub fn words(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\w+").unwrap());
    re.find_iter(&text.to_lowercase()).map(|m| m.as_str()).collect::<Vec<_>>().join(" ")
}

/// Phrases Whisper likes to invent in silence or noise when said on their own.
const FILLER_ALONE: &[&str] = &["terima kasih", "thank you", "thanks", "okay", "ok", "oke", "ya", "bye"];

/// Keep a decoded line? Drops likely silence and guesses, like the Python version.
pub fn usable(text: &str, no_speech: f32, avg_logprob: f32) -> bool {
    if no_speech > 0.6 && avg_logprob < -1.0 {
        return false; // silence
    }
    if avg_logprob < -1.5 {
        return false; // guessing
    }
    let w = words(text);
    if no_speech > 0.3 && FILLER_ALONE.contains(&w.as_str()) {
        return false; // a lone "terima kasih" in a quiet bit
    }
    true
}

/// "Okay. Okay. Okay." in a row: keep only the first short repeat.
pub fn drop_repeats(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments {
        let w = words(&seg.text);
        let repeat = out.last().is_some_and(|prev: &Segment| {
            words(&prev.text) == w && w.split(' ').count() <= 4 && seg.start - prev.end < 10.0
        });
        if !repeat {
            out.push(seg);
        }
    }
    out
}

pub fn is_hallucination(text: &str) -> bool {
    static SOUND_LABEL: OnceLock<Regex> = OnceLock::new(); // *chewing*, [music], (laughs)
    let label = SOUND_LABEL.get_or_init(|| Regex::new(r"^\s*[*\[(♪].*[*\])♪]\s*$").unwrap());
    let low = words(text);
    low.is_empty() || label.is_match(text) || HALLUCINATIONS.iter().any(|p| low.contains(p))
}

/// A line that repeats the same few words over and over (Whisper looping).
fn is_loop(text: &str) -> bool {
    let w: Vec<&str> = text.split_whitespace().collect();
    if w.len() < 12 {
        return false;
    }
    let mut uniq = w.clone();
    uniq.sort_unstable();
    uniq.dedup();
    (uniq.len() as f32) / (w.len() as f32) < 0.25
}

// ---------------------------------------------------------------------------
// Whisper

pub fn default_model_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("NOTETAKER_MODEL") {
        return p.into();
    }
    crate::store::home().join("models").join("ggml-large-v3-turbo-q8_0.bin")
}

static CONTEXT: OnceLock<WhisperContext> = OnceLock::new();

pub fn context() -> Result<&'static WhisperContext> {
    if let Some(ctx) = CONTEXT.get() {
        return Ok(ctx);
    }
    let path = default_model_path();
    if !path.exists() {
        return Err(anyhow!(
            "The speech model is missing. It should be at {}.",
            path.display()
        ));
    }
    if std::env::var_os("NOTETAKER_DEBUG").is_none() {
        whisper_rs::install_logging_hooks();
    }
    let mut params = WhisperContextParameters::default();
    params.flash_attn(true);
    let ctx = WhisperContext::new_with_params(&path.to_string_lossy(), params)
        .map_err(|e| anyhow!("The speech model could not be loaded: {e}"))?;
    Ok(CONTEXT.get_or_init(|| ctx))
}

fn threads() -> i32 {
    let cores = std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(4);
    if cfg!(target_os = "macos") {
        cores.clamp(1, 4) // the GPU does the heavy work; more threads don't help
    } else {
        (cores - 1).clamp(1, 16) // CPU only: use most cores, leave one for the app
    }
}

/// Languages that sound like Indonesian to Whisper count as Indonesian.
const INDONESIAN_LIKE: &[&str] = &["id", "ms", "jw", "su"];

/// Where whisper.cpp looks for the Core ML encoder of a model: the model's
/// name without ".bin" and without a "-q8_0"-style suffix, plus
/// "-encoder.mlmodelc".
pub fn coreml_encoder_path(model: &Path) -> std::path::PathBuf {
    let mut stem = model.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(pos) = stem.rfind('-') {
        let b = &stem.as_bytes()[pos..];
        if b.len() == 5 && b[1] == b'q' && b[3] == b'_' {
            stem.truncate(pos);
        }
    }
    model.with_file_name(format!("{stem}-encoder.mlmodelc"))
}

/// True when the encoder runs on the Mac's Neural Engine (Core ML) instead of
/// the GPU: the Mac build includes Core ML, and the encoder file is there.
pub fn uses_coreml() -> bool {
    cfg!(target_os = "macos") && coreml_encoder_path(&default_model_path()).exists()
}

/// The `audio_ctx` that encodes just enough of an utterance for language
/// detection: its length rounded up to 5 s steps (0 = the full 30 s).
fn detect_ctx(samples: usize) -> i32 {
    let seconds = samples as f32 / SAMPLE_RATE as f32 + 0.5;
    let secs = ((seconds / 5.0).ceil() * 5.0).clamp(5.0, 30.0);
    // 50 steps per second (1500 = 30 s); the Mac GPU needs multiples of 64
    if secs >= 30.0 { 0 } else { (((secs * 50.0) as i32 + 63) / 64) * 64 }
}

/// The order to detect languages in: utterances of the same rounded length
/// together. Changing the length costs one extra encode (see `set_ctx`), so
/// this pays for it at most 6 times instead of up to once per utterance.
pub fn detection_order(ranges: &[(usize, usize)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..ranges.len()).collect();
    order.sort_by_key(|&i| {
        let c = detect_ctx(ranges[i].1 - ranges[i].0);
        if c == 0 { i32::MAX } else { c }
    });
    order
}

struct Detector<'a> {
    state: &'a mut WhisperState,
    current_ctx: i32,
    coreml: bool,
}

impl<'a> Detector<'a> {
    /// `state` must be new or have last run a full 30 s decode (audio_ctx 0).
    fn new(state: &'a mut WhisperState) -> Self {
        Self { state, current_ctx: 0, coreml: uses_coreml() }
    }

    /// Encode only as much audio as needed. With Core ML the encoder always
    /// takes 30 s (it has a fixed shape, and is fast anyway), so nothing changes.
    fn set_ctx(&mut self, audio_ctx: i32) -> Result<()> {
        if self.coreml || audio_ctx == self.current_ctx {
            return Ok(());
        }
        // whisper.cpp keeps the last audio_ctx in the state; a tiny run sets it
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_audio_ctx(audio_ctx);
        p.set_language(Some("en"));
        p.set_max_tokens(1);
        p.set_single_segment(true);
        p.set_no_timestamps(true);
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_n_threads(threads());
        self.state.full(p, &vec![0.0f32; SAMPLE_RATE])?;
        self.current_ctx = audio_ctx;
        Ok(())
    }

    /// ("en" or "id", confidence 0..1)
    fn detect(&mut self, audio: &[f32]) -> Result<(String, f32)> {
        self.set_ctx(detect_ctx(audio.len()))?;
        self.state.pcm_to_mel(audio, threads() as usize)?;
        let (_, probs) = self.state.lang_detect(0, threads() as usize)?;
        let p = |code: &str| {
            whisper_rs::get_lang_id(code).and_then(|i| probs.get(i as usize).copied()).unwrap_or(0.0)
        };
        let en = p("en");
        let id: f32 = INDONESIAN_LIKE.iter().map(|c| p(c)).sum();
        let total = (en + id).max(1e-6);
        Ok(if en >= id { ("en".into(), en / total) } else { ("id".into(), id / total) })
    }
}

/// ("en" or "id", confidence) for each utterance. `grouped` picks the fast
/// order (see `detection_order`); the results are the same either way.
pub fn detect_languages(
    state: &mut WhisperState,
    audio: &[f32],
    ranges: &[(usize, usize)],
    grouped: bool,
    progress: Progress,
) -> Result<Vec<(String, f32)>> {
    let order = if grouped { detection_order(ranges) } else { (0..ranges.len()).collect() };
    let mut detector = Detector::new(state);
    let mut detected = vec![(String::new(), 0.0); ranges.len()];
    for (n, &i) in order.iter().enumerate() {
        if n % 5 == 0 {
            progress(0.3 * n as f32 / ranges.len() as f32, "Recognising the languages…");
        }
        let (s, e) = ranges[i];
        detected[i] = detector.detect(&audio[s..e])?;
    }
    Ok(detected)
}

fn decode(
    state: &mut WhisperState,
    audio: &[f32],
    lang: &str,
    prompt: &str,
    offset: f32,
    timestamps: bool,
) -> Result<Vec<Segment>> {
    let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 2 });
    p.set_language(Some(lang));
    p.set_initial_prompt(prompt);
    p.set_no_context(true);
    p.set_no_timestamps(!timestamps);
    p.set_single_segment(!timestamps);
    p.set_temperature(0.0);
    p.set_temperature_inc(0.4); // retry a little more freely if it loops
    p.set_entropy_thold(2.4);
    p.set_logprob_thold(-1.0);
    p.set_no_speech_thold(0.6);
    p.set_suppress_blank(true);
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_special(false);
    p.set_print_timestamps(false);
    p.set_n_threads(threads());
    state.full(p, audio)?;
    let duration = audio.len() as f32 / SAMPLE_RATE as f32;
    let mut out = vec![];
    for i in 0..state.full_n_segments() {
        let Some(seg) = state.get_segment(i) else { continue };
        let text = seg.to_str_lossy().map(|t| t.trim().to_string()).unwrap_or_default();
        let no_speech = seg.no_speech_probability();
        if text.is_empty() || no_speech > 0.8 {
            continue;
        }
        // how sure the model was of the words it wrote (same rule as the Python version)
        let logprobs: Vec<f32> = (0..seg.n_tokens())
            .filter_map(|t| seg.get_token(t))
            .filter(|tok| {
                let s = tok.to_str_lossy().unwrap_or_default();
                !(s.starts_with("[_") || s.starts_with("<|"))
            })
            .map(|tok| tok.token_data().plog)
            .collect();
        let avg = if logprobs.is_empty() { 0.0 } else { logprobs.iter().sum::<f32>() / logprobs.len() as f32 };
        if !usable(&text, no_speech, avg) {
            continue;
        }
        let start = (seg.start_timestamp() as f32 / 100.0).min(duration);
        let end = (seg.end_timestamp() as f32 / 100.0).clamp(start, duration);
        out.push(Segment {
            start: round2(offset + start),
            end: round2(offset + end),
            text,
            language: lang.to_string(),
            source: String::new(),
            speaker: String::new(),
        });
    }
    Ok(out)
}

pub const MODEL_URL: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin";

/// Download the speech model the first time (about 870 MB), with progress.
pub fn ensure_model(progress: Progress) -> Result<()> {
    use std::io::{Read, Write};
    let path = default_model_path();
    if path.exists() {
        return Ok(());
    }
    static DOWNLOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = DOWNLOADING.lock().unwrap_or_else(|e| e.into_inner());
    if path.exists() {
        return Ok(());
    }
    let fail = |e: &dyn std::fmt::Display| {
        anyhow!("The speech model could not be downloaded ({e}). Check the internet connection and try again.")
    };
    std::fs::create_dir_all(path.parent().unwrap())?;
    let part = path.with_extension("part");
    let mut resp = reqwest::blocking::Client::builder()
        .timeout(None)
        .build()
        .map_err(|e| fail(&e))?
        .get(MODEL_URL)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| fail(&e))?;
    let total = resp.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(&part)?;
    let (mut done, mut buf, mut last) = (0u64, vec![0u8; 1 << 20], 0u64);
    loop {
        let n = resp.read(&mut buf).map_err(|e| fail(&e))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        if total > 0 && done - last > 8 << 20 {
            last = done;
            let pct = done * 100 / total;
            progress(0.0, &format!("Downloading the speech model (first time only)… {pct}%"));
        }
    }
    file.flush()?;
    drop(file);
    if total > 0 && done != total {
        let _ = std::fs::remove_file(&part);
        return Err(fail(&"the download was cut off"));
    }
    std::fs::rename(&part, &path)?;
    Ok(())
}

/// Transcribe one audio file.
pub fn transcribe(path: &Path, glossary: &[String], progress: Progress) -> Result<Vec<Segment>> {
    ensure_model(progress)?;
    progress(0.0, "Reading the recording…");
    let audio = crate::audio::load(path)?;
    transcribe_samples(&audio, glossary, progress)
}

pub fn transcribe_samples(audio: &[f32], glossary: &[String], progress: Progress) -> Result<Vec<Segment>> {
    let louder = normalize(audio);
    let audio = louder.as_slice();
    let ranges = split_points(audio);
    if ranges.is_empty() {
        return Ok(vec![]);
    }
    let ctx = context()?;
    let prompt = build_prompt(glossary);

    // One state for both steps: with Core ML each state loads its own copy of
    // the encoder (over 1 GB), and decoding sets audio_ctx back to the full 30 s.
    let mut state = ctx.create_state()?;

    // 1. language of each utterance
    let detected = detect_languages(&mut state, audio, &ranges, true, progress)?;
    let durations: Vec<f32> = ranges.iter().map(|(s, e)| (e - s) as f32 / SAMPLE_RATE as f32).collect();
    let langs = smooth_languages(&detected, &durations);

    // 2. write down each same-language window
    let windows = pack_windows(&ranges, &langs);
    let mut segments = vec![];
    let mut k = 0;
    for (i, window) in windows.iter().enumerate() {
        progress(
            0.3 + 0.7 * i as f32 / windows.len() as f32,
            &format!("Listening… {} of {}", i + 1, windows.len()),
        );
        let lang = langs[k].clone();
        k += window.len();
        let (ws, we) = (window[0].0, window[window.len() - 1].1);
        let found = decode(&mut state, &audio[ws..we], &lang, &prompt, ws as f32 / SAMPLE_RATE as f32, true)?;
        let usable = !found.is_empty() && found.iter().all(|s| !is_loop(&s.text));
        let found = if usable || window.len() == 1 {
            found
        } else {
            // the whole slice went wrong: try each utterance on its own
            let mut each = vec![];
            for (s, e) in window {
                each.extend(decode(&mut state, &audio[*s..*e], &lang, &prompt, *s as f32 / SAMPLE_RATE as f32, false)?);
            }
            each
        };
        for seg in found {
            if is_loop(&seg.text) || is_hallucination(&seg.text) {
                continue;
            }
            segments.extend(split_sentences(&seg));
        }
    }
    progress(1.0, "Transcription finished");
    Ok(drop_repeats(segments))
}

// ---------------------------------------------------------------------------
// Output helpers

pub fn format_time(seconds: f32) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

/// One line per segment. The tag is the speaker (with the user's name for
/// them, if any), else the track.
pub fn transcript_text(segments: &[Segment], names: &std::collections::HashMap<String, String>) -> String {
    segments
        .iter()
        .map(|s| {
            let named = names.get(&s.speaker).map(|n| n.trim()).unwrap_or("");
            let who = [named, s.speaker.as_str(), s.source.as_str()].into_iter().find(|w| !w.is_empty()).unwrap_or("");
            let tag = if who.is_empty() { String::new() } else { format!("[{who}] ") };
            format!("[{}] {}{}", format_time(s.start), tag, s.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Drop microphone lines that are just the laptop speaker heard again.
pub fn remove_echo(mic: Vec<Segment>, system: &[Segment]) -> Vec<Segment> {
    mic.into_iter()
        .filter(|m| {
            let mw = words(&m.text);
            !system.iter().any(|s| {
                if s.end < m.start - 3.0 || s.start > m.end + 3.0 {
                    return false;
                }
                let sw = words(&s.text);
                !mw.is_empty()
                    && !sw.is_empty()
                    && (strsim::normalized_levenshtein(&mw, &sw) > 0.6 || (mw.len() > 12 && sw.contains(&mw)))
            })
        })
        .collect()
}

pub fn merge_tracks(tracks: Vec<Vec<Segment>>) -> Vec<Segment> {
    let mut all: Vec<Segment> = tracks.into_iter().flatten().collect();
    all.sort_by(|a, b| {
        a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal).then(a.source.cmp(&b.source))
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start: f32, end: f32, text: &str, source: &str) -> Segment {
        Segment { start, end, text: text.into(), language: "id".into(), source: source.into(), ..Default::default() }
    }

    #[test]
    fn splits_at_pauses() {
        let mut audio = vec![];
        for _ in 0..2 {
            audio.extend((0..SAMPLE_RATE * 2).map(|i| (i as f32 * 0.05).sin() * 0.3));
            audio.extend(vec![0.0; SAMPLE_RATE]);
        }
        let ranges = split_points(&audio);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].0, 0);
        assert_eq!(ranges.last().unwrap().1, audio.len());
    }

    #[test]
    fn sentences_and_filters() {
        assert!(is_hallucination("*chewing*") && is_hallucination("[Music]") && !is_hallucination("PLTU (Batam) ok"));
        assert!(!usable("Terima kasih.", 0.5, -0.3) && usable("Terima kasih semuanya.", 0.5, -0.3));
        assert!(!usable("Apa?", 0.7, -1.2) && !usable("x", 0.0, -1.6));
        let line = |t: &str, s: f32| Segment { start: s, end: s + 1.0, text: t.into(), ..Default::default() };
        let kept = drop_repeats(vec![line("Okay.", 0.0), line("Okay.", 2.0), line("Okay.", 4.0), line("Lanjut", 6.0)]);
        assert_eq!(kept.len(), 2);
        let parts = split_sentences(&seg(0.0, 10.0, "Oke, mulai. Morning everyone! Siap?", ""));
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[1].text, "Morning everyone!");
        assert!(is_hallucination("Terima kasih telah menonton!"));
        assert!(is_hallucination("!"));
        assert!(!is_hallucination("Terima kasih semuanya"));
    }

    #[test]
    fn languages_and_windows() {
        let det = vec![("id".to_string(), 0.99), ("en".to_string(), 0.6), ("id".to_string(), 0.95)];
        assert_eq!(smooth_languages(&det, &[3.0, 1.0, 3.0]), vec!["id", "id", "id"]);
        let r = vec![(0, 16000), (16000, 32000), (32000, 48000)];
        let w = pack_windows(&r, &["id".into(), "en".into(), "en".into()]);
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn languages_are_detected_in_few_lengths() {
        let sec = SAMPLE_RATE;
        // 2 s, 12 s, 3 s, 40 s, 4 s, 11 s
        let r = vec![(0, 2 * sec), (0, 12 * sec), (0, 3 * sec), (0, 40 * sec), (0, 4 * sec), (0, 11 * sec)];
        assert_eq!(detection_order(&r), vec![0, 2, 4, 1, 5, 3]);
        assert_eq!(detect_ctx(2 * sec), 256); // 5 s, rounded up to a multiple of 64
        assert_eq!(detect_ctx(40 * sec), 0);
        assert!(detect_ctx(12 * sec) % 64 == 0);
    }

    #[test]
    fn coreml_file_name() {
        let dir = Path::new("models");
        let p = |s: &str| coreml_encoder_path(&dir.join(s));
        assert_eq!(p("ggml-large-v3-turbo-q8_0.bin"), dir.join("ggml-large-v3-turbo-encoder.mlmodelc"));
        assert_eq!(p("ggml-large-v3-turbo.bin"), dir.join("ggml-large-v3-turbo-encoder.mlmodelc"));
    }

    #[test]
    fn echo_and_text() {
        let mic = vec![seg(1.0, 3.0, "we can finish by Friday", "Me"), seg(5.0, 6.0, "oke siap", "Me")];
        let sys = vec![seg(1.2, 3.1, "We can finish by Friday.", "Online")];
        let kept = remove_echo(mic, &sys);
        assert_eq!(kept.len(), 1);
        let all = merge_tracks(vec![kept, sys]);
        assert_eq!(transcript_text(&all, &Default::default()), "[00:01] [Online] We can finish by Friday.\n[00:05] [Me] oke siap");
    }
}
