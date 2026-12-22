//! Where meetings live on disk: one folder per meeting in ~/Notetaker/meetings.
//! The layout is the same as the first (Python) version, so old meetings show up.

use anyhow::{anyhow, Result};
use regex::Regex;
use serde_json::{Map, Value};
use crate::terms::{is_easy, term_of, Corrector};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

pub type Meta = Map<String, Value>;

pub fn home() -> PathBuf {
    let root = std::env::var_os("NOTETAKER_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Notetaker"));
    let _ = fs::create_dir_all(root.join("meetings"));
    root
}

/// Append one line to ~/Notetaker/notetaker.log. The Windows app has no console,
/// so without this its error messages are lost. The file is restarted once it
/// passes 1 MB (the previous one is kept as notetaker.old.log).
pub fn log(msg: &str) {
    use std::io::Write;
    let path = home().join("notetaker.log");
    if fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = fs::rename(&path, home().join("notetaker.old.log"));
    }
    let line = format!("[{}] {msg}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
    eprint!("{line}");
}

pub fn slugify(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let slug = re.replace_all(&text.to_lowercase(), "-").trim_matches('-').to_string();
    slug.chars().take(40).collect::<String>().trim_matches('-').to_string()
}

pub fn new_meeting_id(title: &str) -> String {
    format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), slugify(title))
}

fn valid_id(id: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[0-9]{8}-[0-9]{6}-[a-z0-9-]{0,40}$").unwrap()).is_match(id)
}

pub fn meeting_dir(id: &str) -> Result<PathBuf> {
    if !valid_id(id) {
        return Err(anyhow!("Meeting not found"));
    }
    Ok(home().join("meetings").join(id))
}

pub fn read_meta(id: &str) -> Result<Meta> {
    let path = meeting_dir(id)?.join("meta.json");
    let text = fs::read_to_string(&path).map_err(|_| anyhow!("Meeting not found"))?;
    match serde_json::from_str::<Value>(&text)? {
        Value::Object(m) => Ok(m),
        _ => Err(anyhow!("Meeting not found")),
    }
}

pub fn write_meta(id: &str, meta: &Meta) -> Result<()> {
    let folder = meeting_dir(id)?;
    fs::create_dir_all(&folder)?;
    let tmp = folder.join("meta.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(meta)?)?;
    fs::rename(tmp, folder.join("meta.json"))?;
    Ok(())
}

static META_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Change some fields of a meeting's meta.json (read, change, write safely).
pub fn update_meta(id: &str, changes: &[(&str, Value)]) -> Result<Meta> {
    let _guard = META_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut meta = read_meta(id)?;
    for (k, v) in changes {
        meta.insert((*k).to_string(), v.clone());
    }
    write_meta(id, &meta)?;
    Ok(meta)
}

pub fn list_meetings() -> Vec<Meta> {
    let mut names: Vec<String> = fs::read_dir(home().join("meetings"))
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    names.sort_by(|a, b| b.cmp(a));
    names.iter().filter_map(|n| read_meta(n).ok()).collect()
}

/// About a line of text around the first match, or None.
fn snippet(text: &str, q: &str) -> Option<String> {
    let flat: Vec<char> = text
        .chars()
        .map(|c| if "#*_|>".contains(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let lower = |c: &char| c.to_lowercase().next().unwrap_or(*c);
    let hay: Vec<char> = flat.iter().map(lower).collect();
    let needle: Vec<char> = q.chars().map(|c| lower(&c)).collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    let i = (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == needle[..])?;
    let (start, end) = (i.saturating_sub(60), (i + needle.len() + 80).min(flat.len()));
    let mut out: String = if start > 0 { "…".into() } else { String::new() };
    out.extend(&flat[start..end]);
    if end < flat.len() {
        out.push('…');
    }
    Some(out)
}

/// Meetings whose title, minutes or transcript mention q, newest first.
pub fn search(q: &str, limit: usize) -> Vec<Meta> {
    let q = q.trim();
    if q.is_empty() {
        return vec![];
    }
    let mut found = vec![];
    for mut meta in list_meetings() {
        let id = meta.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let Ok(folder) = meeting_dir(&id) else { continue };
        let title = meta.get("title").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
        let hit = ["minutes.md", "transcript.txt"]
            .iter()
            .find_map(|name| fs::read_to_string(folder.join(name)).ok().and_then(|t| snippet(&t, q)));
        if hit.is_some() || title.contains(&q.to_lowercase()) {
            meta.insert("snippet".into(), Value::String(hit.unwrap_or_default()));
            found.push(meta);
            if found.len() >= limit {
                break;
            }
        }
    }
    found
}

pub fn read_glossary() -> Vec<String> {
    fs::read_to_string(home().join("glossary.txt"))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

pub fn write_glossary(words: &[String]) -> Result<()> {
    let cleaned: Vec<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()).collect();
    fs::write(home().join("glossary.txt"), cleaned.join("\n") + "\n")?;
    Ok(())
}

/// The meeting's own terms, then the current Names & Terms, then the chosen
/// dictionaries, without repeats; your own terms always come first.
pub fn combined_glossary(meta: &Meta) -> Vec<String> {
    let own = own_lines(meta).iter().map(|l| term_of(l)).collect::<Vec<_>>();
    unique(own.into_iter().chain(kamus_terms(&meeting_kamus(meta))))
}

fn unique(words: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in words {
        if !w.trim().is_empty() && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// The meeting's own Names & Terms lines, then the current ones. A line may
/// teach how a term gets misheard: "RUPTL = ruptel, rup tl".
fn own_lines(meta: &Meta) -> Vec<String> {
    let saved = meta.get("glossary").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    saved
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .chain(read_glossary())
        .filter(|w| !w.trim().is_empty())
        .collect()
}

/// The terms in the order the speech model should get them: speech models
/// only read the top of the list, so your own terms come first, then the
/// dictionary terms that are hard to spell (PLN, Tanjung Sauh), and plain
/// words they already know ("deadline", "follow up") last.
pub fn speech_glossary(meta: &Meta) -> Vec<String> {
    let own = own_lines(meta).iter().map(|l| term_of(l)).collect::<Vec<_>>();
    let kamus = kamus_terms(&meeting_kamus(meta));
    let (easy, hard): (Vec<String>, Vec<String>) = kamus.into_iter().partition(|t| is_easy(t));
    unique(own.into_iter().chain(hard).chain(easy))
}

/// Fixes misheard names and terms in this meeting's transcript.
pub fn term_corrector(meta: &Meta) -> Corrector {
    let ids = meeting_kamus(meta);
    let mut lines = own_lines(meta);
    lines.extend(kamus_terms(&ids));
    Corrector::from_lines(&lines, &kamus_heard_as(&ids))
}

/// Known mishearings of the chosen dictionaries' terms.
pub fn kamus_heard_as(ids: &[String]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for d in kamus_domains().into_iter().filter(|d| ids.contains(&d.id)) {
        for (term, heard) in d.heard_as {
            out.entry(term).or_default().extend(heard);
        }
    }
    out
}

// Built-in dictionaries ("kamus") per field, shared with the Python version.
const KAMUS_JSON: &str = include_str!("../../src/notetaker/static/kamus.json");
const DEFAULT_KAMUS: &[&str] = &["kantor"];

#[derive(Clone, Debug, serde::Deserialize)]
pub struct KamusDomain {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub terms: Vec<String>,
    /// Ways a term gets misheard; the transcript is fixed to the right spelling.
    #[serde(default)]
    pub heard_as: HashMap<String, Vec<String>>,
}

/// Whole-word match; ALL-CAPS words (IT, PLN) must match exactly, so the
/// English word "it" doesn't count.
fn in_title(word: &str, title: &str) -> bool {
    let exact = word.chars().any(|c| c.is_alphabetic()) && word == word.to_uppercase();
    if word.chars().count() < if exact { 2 } else { 3 } {
        return false;
    }
    let (hay, needle) = if exact { (title.to_string(), word.to_string()) } else { (title.to_lowercase(), word.to_lowercase()) };
    let is_word = |c: Option<char>| c.map_or(false, |c| c.is_alphanumeric() || c == '_');
    hay.match_indices(&needle).any(|(i, m)| !is_word(hay[..i].chars().last()) && !is_word(hay[i + m.len()..].chars().next()))
}

/// Dictionaries whose field the meeting title mentions.
pub fn detect_kamus(title: &str) -> Vec<String> {
    kamus_domains()
        .into_iter()
        .filter(|d| d.keywords.iter().chain(&d.terms).any(|w| in_title(w, title)))
        .map(|d| d.id)
        .collect()
}

/// The switched-on dictionaries plus the ones the title points to.
pub fn meeting_kamus(meta: &Meta) -> Vec<String> {
    let title = meta.get("title").and_then(|t| t.as_str()).unwrap_or("");
    let mut ids = read_kamus();
    ids.extend(detect_kamus(title));
    kamus_domains().into_iter().map(|d| d.id).filter(|k| ids.contains(k)).collect()
}

pub fn kamus_domains() -> Vec<KamusDomain> {
    #[derive(serde::Deserialize)]
    struct File {
        domains: Vec<KamusDomain>,
    }
    serde_json::from_str::<File>(KAMUS_JSON).map(|f| f.domains).unwrap_or_default()
}

/// Ids of the dictionaries that are switched on.
pub fn read_kamus() -> Vec<String> {
    let known: Vec<String> = kamus_domains().into_iter().map(|d| d.id).collect();
    let chosen: Vec<String> = match settings().get("kamus") {
        Some(Value::Array(ids)) => ids.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => DEFAULT_KAMUS.iter().map(|s| s.to_string()).collect(),
    };
    chosen.into_iter().filter(|k| known.contains(k)).collect()
}

pub fn write_kamus(ids: &[String]) -> Result<()> {
    let ids: Vec<String> = kamus_domains().into_iter().map(|d| d.id).filter(|k| ids.contains(k)).collect();
    save_setting("kamus", serde_json::json!(ids))
}

/// Terms of the chosen dictionaries, taking turns so each field's most-used
/// terms come first (the speech model only reads the top of the list).
pub fn kamus_terms(ids: &[String]) -> Vec<String> {
    let lists: Vec<Vec<String>> = kamus_domains().into_iter().filter(|d| ids.contains(&d.id)).map(|d| d.terms).collect();
    let longest = lists.iter().map(|l| l.len()).max().unwrap_or(0);
    let mut out: Vec<String> = vec![];
    for i in 0..longest {
        for l in &lists {
            if let Some(t) = l.get(i) {
                if !out.contains(t) {
                    out.push(t.clone());
                }
            }
        }
    }
    out
}

fn settings() -> serde_json::Map<String, Value> {
    fs::read_to_string(home().join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save_setting(key: &str, value: Value) -> Result<()> {
    let mut data = settings();
    data.insert(key.into(), value);
    fs::create_dir_all(home())?;
    fs::write(home().join("settings.json"), Value::Object(data).to_string())?;
    Ok(())
}

pub fn read_api_key() -> String {
    if let Ok(k) = std::env::var("ANTHROPIC_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("claude_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_api_key(key: &str) -> Result<()> {
    let path = home().join("claude_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// How minutes are written: "claude_code" (login) or "api_key".
pub fn read_engine() -> String {
    if let Some(e) = settings().get("engine").and_then(|e| e.as_str()) {
        if e == "claude_code" || e == "api_key" {
            return e.to_string();
        }
    }
    if read_api_key().is_empty() { "claude_code".into() } else { "api_key".into() }
}

pub fn write_engine(engine: &str) -> Result<()> {
    if engine != "claude_code" && engine != "api_key" {
        return Err(anyhow!("unknown engine"));
    }
    save_setting("engine", serde_json::json!(engine))
}

pub fn read_gemini_key() -> String {
    if let Ok(k) = std::env::var("GEMINI_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("gemini_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_gemini_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("gemini_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_deepgram_key() -> String {
    if let Ok(k) = std::env::var("DEEPGRAM_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("deepgram_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_deepgram_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("deepgram_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_elevenlabs_key() -> String {
    if let Ok(k) = std::env::var("ELEVENLABS_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("elevenlabs_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_elevenlabs_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("elevenlabs_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_groq_key() -> String {
    if let Ok(k) = std::env::var("GROQ_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("groq_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_groq_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("groq_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_assemblyai_key() -> String {
    if let Ok(k) = std::env::var("ASSEMBLYAI_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("assemblyai_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_assemblyai_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("assemblyai_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_gladia_key() -> String {
    if let Ok(k) = std::env::var("GLADIA_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("gladia_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_gladia_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("gladia_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_speechmatics_key() -> String {
    if let Ok(k) = std::env::var("SPEECHMATICS_API_KEY") {
        if !k.trim().is_empty() {
            return k.trim().to_string();
        }
    }
    fs::read_to_string(home().join("speechmatics_key.txt")).map(|k| k.trim().to_string()).unwrap_or_default()
}

pub fn write_speechmatics_key(key: &str) -> Result<()> {
    fs::create_dir_all(home())?;
    let path = home().join("speechmatics_key.txt");
    fs::write(&path, format!("{}\n", key.trim()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Where speech becomes text: "local" (Whisper on this computer), "gemini",
/// "deepgram", "elevenlabs", "groq", "assemblyai", "gladia" or "speechmatics".
pub fn read_transcriber() -> String {
    match settings().get("transcriber").and_then(|v| v.as_str()) {
        Some(t @ ("gemini" | "deepgram" | "elevenlabs" | "groq" | "assemblyai" | "gladia" | "speechmatics")) => {
            t.into()
        }
        _ => "local".into(),
    }
}

pub fn write_transcriber(value: &str) -> Result<()> {
    if !matches!(value, "local" | "gemini" | "deepgram" | "elevenlabs" | "groq" | "assemblyai" | "gladia" | "speechmatics") {
        return Err(anyhow!("unknown transcriber"));
    }
    save_setting("transcriber", serde_json::json!(value))
}

pub fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kamus_terms_take_turns() {
        let domains = kamus_domains();
        assert!(domains.len() >= 4);
        let terms = kamus_terms(&["energi".to_string(), "kantor".to_string()]);
        assert_eq!(&terms[..4], &["PLN", "PIC", "RUPTL", "MoM"]);
    }

    #[test]
    fn snippet_finds_text() {
        assert_eq!(snippet("## Keputusan\n- Pakai **PLTGU** di Batam", "pltgu").as_deref(), Some("Keputusan - Pakai PLTGU di Batam"));
        assert!(snippet("abc", "xyz").is_none());
    }

    #[test]
    fn title_switches_on_kamus() {
        assert_eq!(detect_kamus("Rapat anggaran Q1"), vec!["keuangan"]);
        assert_eq!(detect_kamus("Sprint planning aplikasi"), vec!["it"]);
        assert!(detect_kamus("Can we do it?").is_empty());
        assert!(detect_kamus("Kickoff proyek PLTS Bintan").contains(&"energi".to_string()));
    }

    #[test]
    fn ids_and_slugs() {
        assert_eq!(slugify("Rapat Mingguan: Q1 / Budget!"), "rapat-mingguan-q1-budget");
        assert!(valid_id("20261201-221645-rapat-mingguan-marketing"));
        assert!(!valid_id("../etc"));
        assert!(meeting_dir("../../x").is_err());
    }
}

// Recordings can be deleted some days after the minutes are ready, to save
// space; the transcript and the minutes are always kept.
pub const KEEP_DAYS_CHOICES: [u64; 4] = [0, 7, 30, 90]; // 0 = keep forever
const AUDIO_EXT: &[&str] = &[
    "caf", "wav", "m4a", "mp3", "mp4", "mov", "aac", "flac", "ogg", "opus", "webm", "mkv", "m4v", "avi", "wma", "3gp", "audio",
];

pub fn read_keep_days() -> u64 {
    let days = settings().get("keep_recordings_days").and_then(|v| v.as_u64()).unwrap_or(0);
    if KEEP_DAYS_CHOICES.contains(&days) { days } else { 0 }
}

pub fn write_keep_days(days: u64) -> Result<()> {
    if !KEEP_DAYS_CHOICES.contains(&days) {
        return Err(anyhow!("Please choose 7, 30 or 90 days, or keep forever"));
    }
    save_setting("keep_recordings_days", serde_json::json!(days))
}

pub fn is_recording_file(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    path.is_file() && (AUDIO_EXT.contains(&ext.as_str()) || name.starts_with("recording."))
}

/// Delete recordings of finished meetings older than the chosen number of
/// days. Returns how many files were removed.
pub fn clean_old_recordings() -> usize {
    let days = read_keep_days();
    if days == 0 {
        return 0;
    }
    let Some(cutoff) = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(days * 86400)) else {
        return 0;
    };
    let mut removed = 0;
    for meta in list_meetings() {
        if meta.get("status").and_then(|s| s.as_str()) != Some("done") {
            continue;
        }
        let id = meta.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let Ok(folder) = meeting_dir(&id) else { continue };
        let done_at = fs::metadata(folder.join("minutes.md")).and_then(|m| m.modified());
        if !matches!(done_at, Ok(t) if t <= cutoff) {
            continue;
        }
        let old: Vec<PathBuf> = fs::read_dir(&folder)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_recording_file(p)).collect())
            .unwrap_or_default();
        for p in &old {
            if fs::remove_file(p).is_ok() {
                removed += 1;
            }
        }
        if !old.is_empty() {
            let _ = update_meta(&id, &[("audio_removed", Value::Bool(true))]);
        }
    }
    removed
}
