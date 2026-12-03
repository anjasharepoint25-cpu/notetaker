//! Where meetings live on disk: one folder per meeting in ~/Notetaker/meetings.
//! The layout is the same as the first (Python) version, so old meetings show up.

use anyhow::{anyhow, Result};
use regex::Regex;
use serde_json::{Map, Value};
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
    let mut out: Vec<String> = vec![];
    let saved = meta.get("glossary").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let words = saved
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .chain(read_glossary())
        .chain(kamus_terms(&read_kamus()));
    for w in words {
        if !w.trim().is_empty() && !out.contains(&w) {
            out.push(w);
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
    pub terms: Vec<String>,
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
    fn ids_and_slugs() {
        assert_eq!(slugify("Rapat Mingguan: Q1 / Budget!"), "rapat-mingguan-q1-budget");
        assert!(valid_id("20261201-221645-rapat-mingguan-marketing"));
        assert!(!valid_id("../etc"));
        assert!(meeting_dir("../../x").is_err());
    }
}
