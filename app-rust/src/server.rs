//! Local web server for the page: the same /api endpoints as the Python app.

use crate::{minutes, pipeline, recorder, store};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;

pub const ADDR: &str = "127.0.0.1:8777";
const PAGE: &str = include_str!("../../src/notetaker/static/index.html");

type ApiResult<T> = Result<T, (StatusCode, Json<Value>)>;

fn err(code: StatusCode, detail: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({"detail": detail.into()})))
}

fn locked(status: &str) -> bool {
    pipeline::BUSY.contains(&status) || status == "recording"
}

fn meta_or_404(id: &str) -> ApiResult<store::Meta> {
    store::read_meta(id).map_err(|_| err(StatusCode::NOT_FOUND, "Meeting not found"))
}

fn status_of(meta: &store::Meta) -> &str {
    meta.get("status").and_then(|s| s.as_str()).unwrap_or("")
}

fn check_language(language: &str) -> ApiResult<()> {
    if language == "id" || language == "en" {
        Ok(())
    } else {
        Err(err(StatusCode::UNPROCESSABLE_ENTITY, "Unknown language"))
    }
}

/// Run blocking work (files, processes) off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("task panicked")
}

pub fn router() -> Router {
    Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route("/api/meetings", get(meetings).post(upload))
        .route("/api/meetings/{id}", get(meeting).delete(delete))
        .route("/api/meetings/{id}/minutes", put(edit_minutes))
        .route("/api/meetings/{id}/speakers", put(name_speakers))
        .route("/api/meetings/{id}/regenerate", post(regenerate))
        .route("/api/meetings/{id}/download/{kind}", get(download))
        .route("/api/recording", get(recording_status).post(start_recording))
        .route("/api/recording/stop", post(stop_recording))
        .route("/api/recording/check", get(recording_check))
        .route("/api/recording/devices", get(recording_devices))
        .route("/api/settings", get(get_settings))
        .route("/api/settings/key", put(put_key))
        .route("/api/settings/engine", put(put_engine))
        .route("/api/settings/transcriber", put(put_transcriber))
        .route("/api/settings/gemini-key", put(put_gemini_key))
        .route("/api/settings/deepgram-key", put(put_deepgram_key))
        .route("/api/settings/elevenlabs-key", put(put_elevenlabs_key))
        .route("/api/settings/groq-key", put(put_groq_key))
        .route("/api/settings/assemblyai-key", put(put_assemblyai_key))
        .route("/api/settings/gladia-key", put(put_gladia_key))
        .route("/api/settings/speechmatics-key", put(put_speechmatics_key))
        .route("/api/glossary", get(get_glossary).put(put_glossary))
        .route("/api/kamus", put(put_kamus))
        .route("/api/search", get(search))
        .route("/api/email", post(email))
        .route("/api/settings/recordings", get(get_keep).put(put_keep))
        .route("/api/clipboard", post(clipboard))
        .layer(DefaultBodyLimit::disable())
}

/// Start the server in the background; returns once it is listening.
pub fn spawn() -> anyhow::Result<()> {
    pipeline::mark_interrupted();
    recorder::recover_interrupted();
    std::thread::spawn(|| loop {
        store::clean_old_recordings();
        std::thread::sleep(std::time::Duration::from_secs(3600));
    });
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let listener = rt.block_on(tokio::net::TcpListener::bind(ADDR))?;
    std::thread::spawn(move || {
        rt.block_on(async move {
            let _ = axum::serve(listener, router()).await;
        })
    });
    Ok(())
}

async fn meetings() -> Json<Vec<store::Meta>> {
    Json(blocking(store::list_meetings).await)
}

async fn upload(mut form: Multipart) -> ApiResult<Json<Value>> {
    let (mut title, mut language, mut filename) = (String::new(), "id".to_string(), String::from("recording"));
    let mut saved: Option<tempfile::TempPath> = None;
    let bad = |e: axum::extract::multipart::MultipartError| err(StatusCode::BAD_REQUEST, e.body_text());
    while let Some(mut field) = form.next_field().await.map_err(bad)? {
        match field.name().unwrap_or("") {
            "title" => title = field.text().await.map_err(bad)?,
            "language" => language = field.text().await.map_err(bad)?,
            "file" => {
                if let Some(name) = field.file_name() {
                    filename = name.to_string();
                }
                let fail = |e: std::io::Error| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
                std::fs::create_dir_all(store::home()).map_err(fail)?;
                let mut tmp = tempfile::Builder::new().suffix(".upload").tempfile_in(store::home()).map_err(fail)?;
                while let Some(chunk) = field.chunk().await.map_err(bad)? {
                    tmp.write_all(&chunk).map_err(fail)?;
                }
                tmp.flush().map_err(fail)?;
                saved = Some(tmp.into_temp_path());
            }
            _ => {}
        }
    }
    check_language(&language)?;
    let tmp = saved.ok_or_else(|| err(StatusCode::UNPROCESSABLE_ENTITY, "No file was sent"))?;
    let id = blocking(move || {
        let path = tmp.keep()?;
        pipeline::create_meeting(&title, &filename, &path, &language)
    })
    .await
    .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({"id": id})))
}

async fn meeting(Path(id): Path<String>) -> ApiResult<Json<store::Meta>> {
    blocking(move || {
        let mut meta = meta_or_404(&id)?;
        let folder = store::meeting_dir(&id).map_err(|_| err(StatusCode::NOT_FOUND, "Meeting not found"))?;
        for (key, name) in [("transcript", "transcript.txt"), ("minutes", "minutes.md")] {
            meta.insert(key.into(), json!(std::fs::read_to_string(folder.join(name)).unwrap_or_default()));
        }
        meta.insert("voices".into(), json!(pipeline::voices(&id)));
        Ok(Json(meta))
    })
    .await
}

#[derive(Deserialize)]
struct MinutesEdit {
    markdown: String,
}

async fn edit_minutes(Path(id): Path<String>, Json(body): Json<MinutesEdit>) -> ApiResult<Json<Value>> {
    blocking(move || {
        meta_or_404(&id)?;
        pipeline::save_minutes(&id, &body.markdown).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(json!({"status": "saved"})))
    })
    .await
}

#[derive(Deserialize)]
struct Regenerate {
    language: String,
}

async fn regenerate(Path(id): Path<String>, Json(body): Json<Regenerate>) -> ApiResult<Json<Value>> {
    check_language(&body.language)?;
    blocking(move || {
        let meta = meta_or_404(&id)?;
        if locked(status_of(&meta)) {
            return Err(err(StatusCode::CONFLICT, "This meeting is still being processed"));
        }
        let folder = store::meeting_dir(&id).map_err(|_| err(StatusCode::NOT_FOUND, "Meeting not found"))?;
        if !folder.join("transcript.txt").exists() {
            return Err(err(StatusCode::BAD_REQUEST, "There is no transcript yet"));
        }
        let _ = store::update_meta(&id, &[
            ("status", json!("minutes")),
            ("message", json!("Writing the minutes…")),
            ("error", Value::Null),
        ]);
        pipeline::regenerate(&id, &body.language);
        Ok(Json(json!({"status": "started"})))
    })
    .await
}

async fn download(Path((id, kind)): Path<(String, String)>) -> ApiResult<Response> {
    blocking(move || {
        let meta = meta_or_404(&id)?;
        let (name, label, mime) = match kind.as_str() {
            "docx" => ("minutes.docx", "MoM", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
            "pdf" => ("minutes.pdf", "MoM", "application/pdf"),
            "md" => ("minutes.md", "MoM", "text/markdown; charset=utf-8"),
            "transcript" => ("transcript.txt", "Transcript", "text/plain; charset=utf-8"),
            _ => return Err(err(StatusCode::NOT_FOUND, "Unknown file")),
        };
        let path = store::meeting_dir(&id).map_err(|_| err(StatusCode::NOT_FOUND, "Meeting not found"))?.join(name);
        let data = std::fs::read(&path).map_err(|_| err(StatusCode::NOT_FOUND, "File not ready yet"))?;
        let title = meta.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let slug = match store::slugify(title) {
            s if s.is_empty() => "meeting".to_string(),
            s => s,
        };
        let ext = std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
        let nice = format!("{label} - {slug}.{ext}");
        let disposition = format!("attachment; filename=\"{nice}\"");
        Ok(([(header::CONTENT_TYPE, mime.to_string()), (header::CONTENT_DISPOSITION, disposition)], data).into_response())
    })
    .await
}

async fn delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let meta = meta_or_404(&id)?;
        if locked(status_of(&meta)) {
            return Err(err(StatusCode::CONFLICT, "This meeting is still being processed"));
        }
        let folder = store::meeting_dir(&id).map_err(|_| err(StatusCode::NOT_FOUND, "Meeting not found"))?;
        std::fs::remove_dir_all(folder).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(json!({"status": "deleted"})))
    })
    .await
}

#[derive(Deserialize)]
struct RecordIn {
    #[serde(default)]
    title: String,
    mode: String,
    #[serde(default = "default_language")]
    language: String,
    /// the microphone to record from (Windows); empty or missing means the default
    #[serde(default)]
    mic: Option<String>,
}

fn default_language() -> String {
    "id".into()
}

async fn start_recording(Json(body): Json<RecordIn>) -> ApiResult<Json<Value>> {
    check_language(&body.language)?;
    blocking(move || recorder::start(&body.title, &body.mode, &body.language, body.mic.as_deref()))
        .await
        .map(|id| Json(json!({"id": id})))
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.0))
}

async fn recording_status() -> Json<Value> {
    Json(blocking(recorder::status).await)
}

async fn stop_recording() -> ApiResult<Json<Value>> {
    blocking(recorder::stop).await.map(|id| Json(json!({"id": id}))).map_err(|e| err(StatusCode::BAD_REQUEST, e.0))
}

async fn recording_check() -> Json<Value> {
    Json(blocking(recorder::permission_check).await)
}

async fn recording_devices() -> Json<Value> {
    Json(blocking(recorder::devices).await)
}

fn settings() -> Value {
    let engine = store::read_engine();
    let has_key = !store::read_api_key().is_empty();
    let has_cc = minutes::find_claude().is_some();
    let ready = if engine == "claude_code" { has_cc } else { has_key };
    json!({
        "engine": engine, "has_key": has_key, "has_claude_code": has_cc, "ready": ready,
        "transcriber": store::read_transcriber(),
        "has_gemini_key": !store::read_gemini_key().is_empty(),
        "has_deepgram_key": !store::read_deepgram_key().is_empty(),
        "has_elevenlabs_key": !store::read_elevenlabs_key().is_empty(),
        "has_groq_key": !store::read_groq_key().is_empty(),
        "has_assemblyai_key": !store::read_assemblyai_key().is_empty(),
        "has_gladia_key": !store::read_gladia_key().is_empty(),
        "has_speechmatics_key": !store::read_speechmatics_key().is_empty(),
    })
}

async fn get_settings() -> Json<Value> {
    Json(blocking(settings).await)
}

#[derive(Deserialize)]
struct KeyIn {
    key: String,
}

async fn put_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_api_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let _ = store::write_engine("api_key");
        Ok(Json(settings()))
    })
    .await
}

#[derive(Deserialize)]
struct EngineIn {
    engine: String,
}

async fn put_engine(Json(body): Json<EngineIn>) -> ApiResult<Json<Value>> {
    if body.engine != "claude_code" && body.engine != "api_key" {
        return Err(err(StatusCode::UNPROCESSABLE_ENTITY, "Unknown engine"));
    }
    blocking(move || {
        let _ = store::write_engine(&body.engine);
        Ok(Json(settings()))
    })
    .await
}

#[derive(Deserialize)]
struct TranscriberIn {
    transcriber: String,
}

async fn put_transcriber(Json(body): Json<TranscriberIn>) -> ApiResult<Json<Value>> {
    blocking(move || {
        store::write_transcriber(&body.transcriber).map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
        Ok(Json(settings()))
    })
    .await
}

async fn put_gemini_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_gemini_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let _ = store::write_transcriber("gemini");
        Ok(Json(settings()))
    })
    .await
}

async fn put_deepgram_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_deepgram_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("deepgram");
        }
        Ok(Json(settings()))
    })
    .await
}

async fn put_elevenlabs_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_elevenlabs_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("elevenlabs");
        }
        Ok(Json(settings()))
    })
    .await
}

async fn put_groq_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_groq_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("groq");
        }
        Ok(Json(settings()))
    })
    .await
}

async fn put_assemblyai_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_assemblyai_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("assemblyai");
        }
        Ok(Json(settings()))
    })
    .await
}

async fn put_gladia_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_gladia_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("gladia");
        }
        Ok(Json(settings()))
    })
    .await
}

async fn put_speechmatics_key(Json(body): Json<KeyIn>) -> ApiResult<Json<Value>> {
    if body.key.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "Please paste a key"));
    }
    blocking(move || {
        store::write_speechmatics_key(&body.key).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if store::read_transcriber() == "local" {
            let _ = store::write_transcriber("speechmatics");
        }
        Ok(Json(settings()))
    })
    .await
}

#[derive(Deserialize)]
struct Glossary {
    words: Vec<String>,
}

fn glossary_state() -> Value {
    let chosen = store::read_kamus();
    let kamus: Vec<Value> = store::kamus_domains()
        .into_iter()
        .map(|d| {
            json!({"id": d.id, "label": d.label, "count": d.terms.len(),
                   "sample": d.terms.iter().take(8).collect::<Vec<_>>(), "on": chosen.contains(&d.id)})
        })
        .collect();
    json!({"words": store::read_glossary(), "kamus": kamus})
}

async fn get_glossary() -> Json<Value> {
    Json(blocking(glossary_state).await)
}

async fn put_glossary(Json(body): Json<Glossary>) -> ApiResult<Json<Value>> {
    blocking(move || {
        store::write_glossary(&body.words).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(glossary_state()))
    })
    .await
}

#[derive(Deserialize)]
struct KamusIn {
    ids: Vec<String>,
}

async fn put_kamus(Json(body): Json<KamusIn>) -> ApiResult<Json<Value>> {
    blocking(move || {
        store::write_kamus(&body.ids).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(glossary_state()))
    })
    .await
}

#[derive(Deserialize)]
struct ClipIn {
    text: String,
}

async fn clipboard(Json(body): Json<ClipIn>) -> ApiResult<Json<Value>> {
    blocking(move || {
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(body.text))
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(Json(json!({"status": "copied"})))
    })
    .await
}

#[derive(Deserialize)]
struct SearchIn {
    #[serde(default)]
    q: String,
}

async fn search(Query(p): Query<SearchIn>) -> Json<Vec<store::Meta>> {
    Json(tokio::task::spawn_blocking(move || store::search(&p.q, 50)).await.unwrap_or_default())
}

#[derive(Deserialize)]
struct KeepIn {
    days: u64,
}

async fn get_keep() -> Json<Value> {
    Json(json!({ "days": store::read_keep_days() }))
}

async fn put_keep(Json(body): Json<KeepIn>) -> ApiResult<Json<Value>> {
    store::write_keep_days(body.days).map_err(|e| err(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string()))?;
    std::thread::spawn(store::clean_old_recordings);
    Ok(Json(json!({ "days": store::read_keep_days() })))
}

#[derive(Deserialize)]
struct EmailIn {
    subject: String,
    body: String,
}

const MAILTO_MAX_BODY: usize = 12000;

fn mail_escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Open a new message in the computer's mail app, with the minutes as text.
async fn email(Json(body): Json<EmailIn>) -> ApiResult<Json<Value>> {
    let mut text = body.body;
    if text.chars().count() > MAILTO_MAX_BODY {
        text = text.chars().take(MAILTO_MAX_BODY).collect::<String>() + "\n\n[…] (full minutes: download the Word or PDF file)";
    }
    let url = format!("mailto:?subject={}&body={}", mail_escape(&body.subject), mail_escape(&text));
    #[cfg(target_os = "macos")]
    let opened = std::process::Command::new("open").arg(&url).status();
    #[cfg(windows)]
    let opened = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).status();
    #[cfg(not(any(target_os = "macos", windows)))]
    let opened = std::process::Command::new("xdg-open").arg(&url).status();
    match opened {
        Ok(s) if s.success() => Ok(Json(json!({"status": "opened"}))),
        _ => Err(err(StatusCode::INTERNAL_SERVER_ERROR, "No mail app was found on this computer")),
    }
}

#[derive(Deserialize)]
struct SpeakerNames {
    names: std::collections::HashMap<String, String>,
}

async fn name_speakers(Path(id): Path<String>, Json(body): Json<SpeakerNames>) -> ApiResult<Json<store::Meta>> {
    let id2 = id.clone();
    blocking(move || {
        let meta = meta_or_404(&id2)?;
        let status = meta.get("status").and_then(|s| s.as_str()).unwrap_or("");
        if pipeline::BUSY.contains(&status) || status == "recording" {
            return Err(err(StatusCode::CONFLICT, "Please wait until this meeting is ready"));
        }
        pipeline::rename_speakers(&id2, &body.names).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    })
    .await?;
    meeting(Path(id)).await
}
