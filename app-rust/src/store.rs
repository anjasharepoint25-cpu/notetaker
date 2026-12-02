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

/// The glossary saved with the meeting plus the current one, without repeats.
pub fn combined_glossary(meta: &Meta) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let saved = meta.get("glossary").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    for w in saved.iter().filter_map(|v| v.as_str().map(String::from)).chain(read_glossary()) {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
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
    if let Ok(text) = fs::read_to_string(home().join("settings.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(e) = v.get("engine").and_then(|e| e.as_str()) {
                if e == "claude_code" || e == "api_key" {
                    return e.to_string();
                }
            }
        }
    }
    if read_api_key().is_empty() { "claude_code".into() } else { "api_key".into() }
}

pub fn write_engine(engine: &str) -> Result<()> {
    if engine != "claude_code" && engine != "api_key" {
        return Err(anyhow!("unknown engine"));
    }
    fs::write(home().join("settings.json"), serde_json::json!({ "engine": engine }).to_string())?;
    Ok(())
}

pub fn now_string() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_slugs() {
        assert_eq!(slugify("Rapat Mingguan: Q1 / Budget!"), "rapat-mingguan-q1-budget");
        assert!(valid_id("20261201-221645-rapat-mingguan-marketing"));
        assert!(!valid_id("../etc"));
        assert!(meeting_dir("../../x").is_err());
    }
}
