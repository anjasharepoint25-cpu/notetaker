//! Write Minutes of Meeting (MoM) from a transcript using Claude, either through
//! the person's Claude Code login or with a Claude API key.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const MODEL: &str = "claude-opus-5-5";
const CLAUDE_CODE_MODEL: &str = "opus"; // newest Opus the installed Claude Code supports
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Point {
    pub text: String,
    #[serde(default)]
    pub timestamp: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Section {
    pub heading: String,
    #[serde(default)]
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Participant {
    pub name: String,
    #[serde(default)]
    pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Decision {
    pub decision: String,
    #[serde(default)]
    pub timestamp: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ActionItem {
    pub task: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub due: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Minutes {
    pub title: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub participants: Vec<Participant>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
    #[serde(default)]
    pub action_items: Vec<ActionItem>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub next_steps: Vec<String>,
    #[serde(default)]
    pub check_terms: Vec<String>,
}

/// A problem writing the minutes, explained in plain words.
#[derive(Debug)]
pub struct MinutesError(pub String);

impl std::fmt::Display for MinutesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for MinutesError {}

fn err<T>(msg: impl Into<String>) -> Result<T, MinutesError> {
    Err(MinutesError(msg.into()))
}

/// Same prompt as the Python version (src/notetaker/minutes.py).
pub const SYSTEM: &str = r#"You are an experienced corporate secretary writing Minutes of Meeting (MoM) from a meeting transcript.

The transcript comes from speech recognition. It may be in English, Indonesian, or a mix of both in one sentence, and it can mishear names and abbreviations. Use the glossary for correct spellings: if a transcript word is clearly a glossary term heard wrong, write the glossary spelling.

What goes where:
- Decisions: only things the group explicitly agreed or chose in the meeting ("kita putuskan", "sepakat", "oke, kita pakai X", "agreed"). Status updates, plans or announcements by one person are not decisions; put them in the summary or as action items.
- Action items: concrete tasks someone will do. If the owner or due date was not said, write that it was not set instead of guessing. If someone commits in the first person and their name is unknown, the owner is "Pembicara" (Indonesian) or "Speaker" (English).
- Open questions: only questions or uncertainties the participants raised and left unresolved. Never add questions about the transcript or the minutes themselves (such as who attended).
- Who said what: lines may carry a speaker tag such as [Speaker 2] or a name the user gave (e.g. [Pak Budi]). Speaker numbers come from telling voices apart, so they can occasionally be wrong. Use given names; for a numbered speaker, use a real name only when the transcript makes it clear (someone is addressed by name or introduces themself), otherwise don't name them. Without tags, only attribute something to a person when the transcript makes it clear.
- Source tags: [Me] is the person who recorded, [Room] is people in the meeting room, [Online] is people on the call. Use them to tell groups apart; don't invent names.

Style:
- Natural, professional language, the way minutes are written in an Indonesian or international office. Common business terms used in the meeting (follow up, budget, dispatch, deadline) may stay in English.
- Leave out small talk, jokes, microphone tests and filler.
- Short and proportional: a 1-minute talk gets a few lines, not a full page. Never pad a section; an empty list is fine.
- Write the discussion as themed sections with specific headings, like a consultant's meeting report. Each bullet is one complete, concrete point: keep the numbers, names, dates and reasons that were said.
- If a number or name is unclear in the transcript, keep it and add "(verify)" / "(perlu dicek)" rather than guessing or dropping it.
- Never invent anything that was not said. Every decision and discussion point gets the transcript timestamp where it happened, so the reader can check it."#;

/// JSON schema for the answer (same fields and hints as the Python version).
pub fn schema() -> Value {
    let strings = |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    let object = |required: &[&str], properties: Value| {
        json!({ "type": "object", "additionalProperties": false, "required": required, "properties": properties })
    };
    let s = |d: &str| json!({ "type": "string", "description": d });
    let point = object(&["text", "timestamp"], json!({
        "text": { "type": "string" },
        "timestamp": s("Transcript timestamp where this was said, e.g. 12:34, or '' if it spans the meeting")
    }));
    object(
        &["title", "overview", "participants", "notes", "sections", "decisions", "action_items",
          "open_questions", "next_steps", "check_terms"],
        json!({
            "title": s("The meeting title as given, unchanged"),
            "overview": s("One paragraph of 2-4 sentences: what the meeting was for, what was presented and \
                the main outcome. Shorter for short meetings."),
            "participants": { "type": "array", "description": "People clearly present (speaking, or named as \
                present). People only mentioned, e.g. someone a task is sent to, are not participants. Empty if unknown.",
                "items": object(&["name", "role"], json!({
                    "name": { "type": "string" },
                    "role": s("Their role in this meeting if clear (e.g. 'presenter', 'chair', 'client'), else ''")
                })) },
            "notes": strings("Short caveats a reader should know, e.g. that speakers could not be told apart or \
                that names are spelled as heard. Empty if none."),
            "sections": { "type": "array", "description": "The discussion grouped into themes, in meeting order. \
                One section for a short meeting; usually 3-8 for a long one.",
                "items": object(&["heading", "points"], json!({
                    "heading": s("A short, specific heading for one theme of the discussion, e.g. 'Jawa-Bali \
                        Results' or 'Budget Instagram Ads', not 'Discussion'"),
                    "points": { "type": "array", "items": point, "description": "2-8 concise bullets for this theme" }
                })) },
            "decisions": { "type": "array", "items": object(&["decision", "timestamp"], json!({
                "decision": { "type": "string" }, "timestamp": { "type": "string" } })) },
            "action_items": { "type": "array", "items": object(&["task", "owner", "due"], json!({
                "task": { "type": "string" },
                "owner": s("Person or team responsible, or 'Belum ditentukan'/'Unassigned'"),
                "due": s("Due date as said in the meeting, or 'Belum ditetapkan'/'Not set'")
            })) },
            "open_questions": strings("Questions the participants raised and left unresolved"),
            "next_steps": strings("What happens next: next meeting, deadlines, follow-up decisions still to make. \
                Empty if none."),
            "check_terms": strings("Names, abbreviations or terms in the transcript that look misheard by \
                speech recognition and are not in the glossary, each with a likely meaning, e.g. \
                'WBTC (kemungkinan: WB Data Center)'. Empty if none.")
        }),
    )
}

fn language_name(language: &str) -> &'static str {
    if language == "en" { "English" } else { "Bahasa Indonesia" }
}

pub fn build_prompt(transcript: &str, title: &str, language: &str, glossary: &[String]) -> String {
    let g = if glossary.is_empty() { "-".to_string() } else { glossary.join(", ") };
    format!(
        "Meeting title: {title}\nGlossary (correct spellings): {g}\nWrite the minutes in {}.\n\n<transcript>\n{transcript}\n</transcript>",
        language_name(language)
    )
}

// ---------------------------------------------------------------------------
// Claude API (key)

pub fn generate_with_key(
    transcript: &str,
    title: &str,
    language: &str,
    glossary: &[String],
    api_key: &str,
) -> Result<Minutes, MinutesError> {
    if transcript.trim().is_empty() {
        return err("The transcript is empty, so there is nothing to summarise.");
    }
    if api_key.is_empty() {
        return err("The Claude key is not set up yet. Click 'Settings' and paste your key.");
    }
    let body = json!({
        "model": MODEL,
        "max_tokens": 16000,
        "system": SYSTEM,
        "messages": [{ "role": "user", "content": build_prompt(transcript, title, language, glossary) }],
        "output_config": { "effort": "high", "format": { "type": "json_schema", "schema": schema() } }
    });
    let client = reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| MinutesError(format!("Could not reach Claude: {e}")))?;
    let resp = client
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2026-10-21")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .map_err(|_| MinutesError("Could not reach Claude. Check the internet connection.".into()))?;
    let status = resp.status().as_u16();
    let data: Value = resp.json().unwrap_or(Value::Null);
    match status {
        200 => {}
        401 | 403 => return err("The Claude API key is missing or not valid."),
        429 | 529 => return err("Claude is busy right now. Please try again in a minute."),
        _ => {
            let msg = data.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("unknown error");
            return err(format!("Claude returned an error: {msg}"));
        }
    }
    match data.get("stop_reason").and_then(|s| s.as_str()) {
        Some("refusal") => return err("Claude declined to write minutes for this transcript."),
        Some("max_tokens") => return err("The meeting is too long to summarise in one go."),
        _ => {}
    }
    let text = data
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|blocks| blocks.iter().find(|b| b.get("type").and_then(|t| t.as_str()) == Some("text")))
        .and_then(|b| b.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("");
    serde_json::from_str(text).or_else(|_| err("Claude's answer could not be read. Please try again."))
}

// ---------------------------------------------------------------------------
// Claude Code login

pub fn find_claude() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let home = dirs::home_dir().unwrap_or_default();
    let mut places = vec![
        home.join(".local/bin").join(exe),
        home.join(".claude/local").join(exe),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ];
    if cfg!(windows) {
        // the real exe behind npm's claude.cmd: Rust refuses to pass the JSON schema
        // and system prompt to a .cmd ("batch file arguments are invalid")
        places.push(home.join("AppData/Roaming/npm/node_modules/@anthropic-ai/claude-code/bin/claude.exe"));
        places.push(home.join(".local/bin/claude.exe"));
    }
    places.into_iter().find(|p| p.is_file())
}

pub fn friendly_error(text: &str) -> String {
    let low = text.to_lowercase();
    if ["login", "log in", "authenticat", "401"].iter().any(|k| low.contains(k)) {
        return "Claude Code is not logged in. Open Claude Code, log in, then try again.".into();
    }
    if low.contains("limit") || low.contains("429") {
        return "Your Claude plan's usage limit was reached. Please try again later.".into();
    }
    if low.contains("does not support this model") || low.contains("claude update") {
        return "Claude Code needs an update. Update the Claude app, then try again.".into();
    }
    let short: String = text.trim().chars().take(300).collect();
    format!("Claude Code could not write the minutes: {short}")
}

pub fn parse_claude_code(stdout: &str) -> Result<Minutes, MinutesError> {
    let data: Value = serde_json::from_str(stdout)
        .map_err(|_| MinutesError(friendly_error(if stdout.is_empty() { "no answer" } else { stdout })))?;
    if data.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false) {
        return err(friendly_error(&data.get("result").map(|r| r.to_string()).unwrap_or_default()));
    }
    let structured = match data.get("structured_output") {
        Some(v) if !v.is_null() => v.clone(),
        _ => serde_json::from_str(data.get("result").and_then(|r| r.as_str()).unwrap_or(""))
            .map_err(|_| MinutesError("Claude's answer could not be read. Try again.".into()))?,
    };
    serde_json::from_value(structured).or_else(|_| err("Claude's answer could not be read. Try again."))
}

pub fn generate_with_claude_code(
    transcript: &str,
    title: &str,
    language: &str,
    glossary: &[String],
) -> Result<Minutes, MinutesError> {
    if transcript.trim().is_empty() {
        return err("The transcript is empty, so there is nothing to summarise.");
    }
    let Some(claude) = find_claude() else {
        return err("Claude Code was not found on this computer. Install it, or add a key in Settings.");
    };
    let neutral = tempfile::tempdir().map_err(|e| MinutesError(e.to_string()))?; // no project files nearby
    let mut cmd = Command::new(claude);
    cmd.args(["-p", "--output-format", "json", "--json-schema"])
        .arg(schema().to_string())
        .args(["--system-prompt", SYSTEM, "--tools", "", "--model", CLAUDE_CODE_MODEL])
        .args(["--no-session-persistence", "--setting-sources", ""])
        .current_dir(neutral.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // run as the logged-in user, not with any API key from here
    for (k, _) in std::env::vars() {
        if k.starts_with("ANTHROPIC_") || k.starts_with("CLAUDE_CODE_") || k.starts_with("CLAUDE_AGENT_SDK") || k == "CLAUDECODE" {
            cmd.env_remove(k);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let mut child = cmd.spawn().map_err(|e| MinutesError(friendly_error(&e.to_string())))?;
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        let prompt = build_prompt(transcript, title, language, glossary);
        std::thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let started = std::time::Instant::now();
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            return err("Claude Code took too long. Please try again.");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = child.wait_with_output().map_err(|e| MinutesError(e.to_string()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return err(friendly_error(if stderr.trim().is_empty() { "it stopped unexpectedly" } else { &stderr }));
    }
    parse_claude_code(&stdout)
}

// ---------------------------------------------------------------------------
// Markdown

struct Labels {
    date: &'static str,
    overview: &'static str,
    details: &'static str,
    when: &'static str,
    about: &'static str,
    participants: &'static str,
    note: &'static str,
    decisions: &'static str,
    actions: &'static str,
    action: &'static str,
    owner: &'static str,
    due: &'static str,
    questions: &'static str,
    next: &'static str,
    check: &'static str,
    check_hint: &'static str,
    none: &'static str,
    unknown: &'static str,
    months: [&'static str; 12],
    days: [&'static str; 7],
}

const ID: Labels = Labels {
    date: "Tanggal",
    overview: "Ringkasan Rapat",
    details: "Detail Rapat",
    when: "Tanggal dan waktu",
    about: "sekitar {n} menit",
    participants: "Peserta",
    note: "Catatan",
    decisions: "Keputusan",
    actions: "Tindak Lanjut",
    action: "Tindakan",
    owner: "PIC",
    due: "Tenggat",
    questions: "Pertanyaan Terbuka",
    next: "Langkah Selanjutnya",
    check: "Perlu Dicek (mungkin salah dengar)",
    check_hint: "Tambahkan ejaan yang benar di Names & terms agar ke depannya tepat.",
    none: "Tidak ada",
    unknown: "Tidak disebutkan",
    months: ["Januari", "Februari", "Maret", "April", "Mei", "Juni", "Juli", "Agustus", "September", "Oktober",
             "November", "Desember"],
    days: ["Senin", "Selasa", "Rabu", "Kamis", "Jumat", "Sabtu", "Minggu"],
};

const EN: Labels = Labels {
    date: "Date",
    overview: "Meeting Overview",
    details: "Meeting Details",
    when: "Date and time",
    about: "about {n} minutes",
    participants: "Participants",
    note: "Note",
    decisions: "Decisions",
    actions: "Action Items",
    action: "Action",
    owner: "Owner",
    due: "Due",
    questions: "Open Questions",
    next: "Next Steps",
    check: "Please Check (possibly misheard)",
    check_hint: "Add the correct spelling under Names & terms so it's right next time.",
    none: "None",
    unknown: "Not mentioned",
    months: ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
             "November", "December"],
    days: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
};

/// ("2 December 2026", "Wednesday, 2 December 2026, 09:19–10:51 (about 92 minutes)")
/// from the meeting's "YYYY-MM-DD HH:MM" date and its length in seconds.
/// Without `exact` (an uploaded file, so the date is the upload time) the clock
/// times are left out.
fn when(date: &str, duration: f64, t: &Labels, exact: bool) -> (String, String) {
    use chrono::{Datelike, NaiveDate, NaiveDateTime};
    let d = date.trim();
    let (start, has_time) = match NaiveDateTime::parse_from_str(d.get(..16).unwrap_or(d), "%Y-%m-%d %H:%M") {
        Ok(dt) => (dt, true),
        Err(_) => match NaiveDate::parse_from_str(d.get(..10).unwrap_or(d), "%Y-%m-%d") {
            Ok(day) => (day.and_hms_opt(0, 0, 0).unwrap(), false),
            Err(_) => return (date.to_string(), date.to_string()),
        },
    };
    let day = format!("{} {} {}", start.day(), t.months[start.month0() as usize], start.year());
    let mut long = format!("{}, {day}", t.days[start.weekday().num_days_from_monday() as usize]);
    let minutes = (duration / 60.0).round() as i64;
    let about = if minutes == 1 && t.date == "Date" {
        "about 1 minute".to_string()
    } else {
        t.about.replace("{n}", &minutes.to_string())
    };
    if has_time && exact {
        long += &start.format(", %H:%M").to_string();
        if minutes > 0 {
            let end = start + chrono::Duration::seconds(duration.round() as i64);
            long += &format!("–{} ({about})", end.format("%H:%M"));
        }
    } else if minutes > 0 {
        long += &format!(" ({about})");
    }
    (day, long)
}

fn cell(text: &str) -> String {
    let t = text.replace('|', "/").split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { "-".into() } else { t }
}

fn stamp(timestamp: &str) -> String {
    if timestamp.trim().is_empty() { String::new() } else { format!(" _({})_", timestamp.trim()) }
}

/// Render minutes as simple Markdown (headings, bullets, bold, one table).
pub fn to_markdown(m: &Minutes, date: &str, language: &str, duration: f64, exact_time: bool) -> String {
    let t = if language == "en" { &EN } else { &ID };
    let (day, when) = when(date, duration, t, exact_time);
    let bullets = |items: Vec<String>| -> Vec<String> {
        if items.is_empty() { vec![format!("- {}", t.none)] } else { items.iter().map(|x| format!("- {x}")).collect() }
    };
    let people = m
        .participants
        .iter()
        .map(|p| if p.role.trim().is_empty() { p.name.clone() } else { format!("{} ({})", p.name, p.role) })
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![format!("# MoM – {}", m.title), String::new(), format!("{}: {day}", t.date), String::new()];
    let mut push = |items: Vec<String>| lines.extend(items);
    push(vec![format!("## {}", t.overview), String::new(), m.overview.trim().to_string(), String::new()]);
    push(vec![format!("## {}", t.details), String::new(), format!("- **{}:** {when}", t.when)]);
    push(vec![format!("- **{}:** {}", t.participants, if people.is_empty() { t.unknown.to_string() } else { people })]);
    push(m.notes.iter().map(|n| format!("- **{}:** {n}", t.note)).collect());
    push(vec![String::new()]);
    for s in &m.sections {
        push(vec![format!("## {}", s.heading), String::new()]);
        push(s.points.iter().map(|p| format!("- {}{}", p.text, stamp(&p.timestamp))).collect());
        push(vec![String::new()]);
    }
    push(vec![format!("## {}", t.decisions), String::new()]);
    push(bullets(m.decisions.iter().map(|d| format!("{}{}", d.decision, stamp(&d.timestamp))).collect()));
    push(vec![String::new(), format!("## {}", t.actions), String::new()]);
    if m.action_items.is_empty() {
        push(vec![format!("- {}", t.none)]);
    } else {
        push(vec![format!("| {} | {} | {} |", t.action, t.owner, t.due), "| --- | --- | --- |".into()]);
        push(m.action_items.iter().map(|a| format!("| {} | {} | {} |", cell(&a.task), cell(&a.owner), cell(&a.due))).collect());
    }
    push(vec![String::new()]);
    if !m.open_questions.is_empty() {
        push(vec![format!("## {}", t.questions), String::new()]);
        push(bullets(m.open_questions.clone()));
        push(vec![String::new()]);
    }
    if !m.next_steps.is_empty() {
        push(vec![format!("## {}", t.next), String::new()]);
        push(bullets(m.next_steps.clone()));
        push(vec![String::new()]);
    }
    if !m.check_terms.is_empty() {
        push(vec![format!("## {}", t.check), String::new()]);
        push(bullets(m.check_terms.clone()));
        push(vec![String::new(), format!("_{}_", t.check_hint), String::new()]);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_and_parsing() {
        let m = Minutes {
            title: "Rapat".into(),
            overview: "Tim membahas kampanye.".into(),
            participants: vec![Participant { name: "Rina".into(), role: "pemimpin rapat".into() }],
            sections: vec![Section {
                heading: "Kampanye Q1".into(),
                points: vec![Point { text: "Desain terlambat".into(), timestamp: "00:20".into() }],
            }],
            decisions: vec![Decision { decision: "Pakai freelancer".into(), timestamp: "00:35".into() }],
            action_items: vec![ActionItem { task: "Cari | kandidat".into(), owner: "Budi".into(), due: "Rabu".into() }],
            check_terms: vec!["WBTC (kemungkinan: WB Data Center)".into()],
            ..Default::default()
        };
        let md = to_markdown(&m, "2026-12-02 09:19", "id", 92.0 * 60.0, true);
        let upload = to_markdown(&m, "2026-12-02 09:19", "en", 70.0, false);
        assert!(upload.contains("- **Date and time:** Wednesday, 2 December 2026 (about 1 minute)"));
        assert!(md.starts_with("# MoM – Rapat\n\nTanggal: 2 Desember 2026"));
        assert!(md.contains("- **Tanggal dan waktu:** Rabu, 2 Desember 2026, 09:19–10:51 (sekitar 92 menit)"));
        assert!(md.contains("- **Peserta:** Rina (pemimpin rapat)"));
        assert!(md.contains("## Kampanye Q1\n\n- Desain terlambat _(00:20)_"));
        assert!(md.contains("## Keputusan\n\n- Pakai freelancer _(00:35)_"));
        assert!(md.contains("| Cari / kandidat | Budi | Rabu |"));
        assert!(!md.contains("Pertanyaan Terbuka"));
        assert!(md.contains("## Perlu Dicek"));

        let out = format!(r#"{{"is_error":false,"structured_output":{}}}"#, serde_json::to_string(&m).unwrap());
        assert_eq!(parse_claude_code(&out).unwrap().title, "Rapat");
        assert!(parse_claude_code(r#"{"is_error":true,"result":"Please run /login"}"#).unwrap_err().0.contains("not logged in"));
        assert_eq!(schema()["required"].as_array().unwrap().len(), 10);
    }
}
