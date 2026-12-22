"""Local web app: record or upload a meeting, get a transcript and MoM."""

from __future__ import annotations

import os
import shutil
import tempfile
import threading
import webbrowser
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager, suppress
from importlib.resources import files
from pathlib import Path
from typing import Any, Literal

from fastapi import FastAPI, File, Form, HTTPException, UploadFile
from fastapi.responses import FileResponse, HTMLResponse
from pydantic import BaseModel

from . import pipeline, recorder, store
from .claude_code import find_claude

DOWNLOADS = {
    "docx": ("minutes.docx", "MoM"),
    "pdf": ("minutes.pdf", "MoM"),
    "md": ("minutes.md", "MoM"),
    "transcript": ("transcript.txt", "Transcript"),
}
BUSY = {"queued", "waiting", "transcribing", "minutes"}
LOCKED = BUSY | {"recording"}  # cannot be changed or deleted right now


def _cleanup_loop() -> None:
    import time

    while True:
        with suppress(OSError):
            store.clean_old_recordings()
        time.sleep(3600)


@asynccontextmanager
async def lifespan(_: FastAPI) -> AsyncIterator[None]:
    """Meetings that were mid-way when the app was closed can't resume."""
    for meta in store.list_meetings():
        if meta.get("status") in BUSY:
            store.update_meta(
                meta["id"],
                status="error",
                error="The app was closed before this finished. Please upload again.",
            )
    recorder.recover_interrupted()
    threading.Thread(target=_cleanup_loop, daemon=True).start()
    yield
    if recorder.status().get("active"):
        recorder.stop()


app = FastAPI(title="Meeting Notetaker", lifespan=lifespan)


def _meta_or_404(meeting_id: str) -> dict[str, Any]:
    try:
        return store.read_meta(meeting_id)
    except KeyError as exc:
        raise HTTPException(404, "Meeting not found") from exc


@app.get("/", response_class=HTMLResponse)
def index() -> str:
    return files("notetaker").joinpath("static/index.html").read_text(encoding="utf-8")


@app.get("/api/meetings")
def meetings() -> list[dict[str, Any]]:
    return store.list_meetings()


class EmailIn(BaseModel):
    subject: str
    body: str


MAILTO_MAX_BODY = 12000


@app.post("/api/email")
def email(body: EmailIn) -> dict[str, str]:
    """Open a new message in the computer's mail app, with the minutes as text."""
    from urllib.parse import quote

    text = body.body
    if len(text) > MAILTO_MAX_BODY:
        text = (
            text[:MAILTO_MAX_BODY]
            + "\n\n[…] (full minutes: download the Word or PDF file)"
        )
    url = f"mailto:?subject={quote(body.subject)}&body={quote(text)}"
    if not webbrowser.open(url):
        raise HTTPException(500, "No mail app was found on this computer")
    return {"status": "opened"}


class KeepIn(BaseModel):
    days: int


@app.get("/api/settings/recordings")
def get_keep() -> dict[str, int]:
    return {"days": store.read_keep_days()}


@app.put("/api/settings/recordings")
def put_keep(body: KeepIn) -> dict[str, int]:
    try:
        store.write_keep_days(body.days)
    except ValueError:
        raise HTTPException(
            422, "Please choose 7, 30 or 90 days, or keep forever"
        ) from None
    threading.Thread(target=store.clean_old_recordings, daemon=True).start()
    return {"days": store.read_keep_days()}


@app.get("/api/search")
def search(q: str = "") -> list[dict[str, Any]]:
    return store.search(q)


@app.post("/api/meetings")
def upload(
    file: UploadFile = File(...),  # noqa: B008 (FastAPI style)
    title: str = Form(""),
    language: Literal["id", "en"] = Form("id"),
) -> dict[str, str]:
    with tempfile.NamedTemporaryFile(
        delete=False, dir=store.home(), suffix=".upload"
    ) as tmp:
        shutil.copyfileobj(file.file, tmp)
    meeting_id = pipeline.create_meeting(
        title,
        file.filename or "recording",
        Path(tmp.name),
        language,
        store.read_glossary(),
    )
    return {"id": meeting_id}


class RecordIn(BaseModel):
    title: str = ""
    mode: Literal["offline", "online", "hybrid"]
    language: Literal["id", "en"] = "id"


@app.post("/api/recording")
def start_recording(body: RecordIn) -> dict[str, str]:
    try:
        return {"id": recorder.start(body.title, body.mode, body.language)}
    except recorder.RecordingError as exc:
        raise HTTPException(400, str(exc)) from exc


@app.get("/api/recording")
def recording_status() -> dict[str, Any]:
    return recorder.status()


@app.post("/api/recording/stop")
def stop_recording() -> dict[str, str]:
    try:
        return {"id": recorder.stop()}
    except recorder.RecordingError as exc:
        raise HTTPException(400, str(exc)) from exc


@app.get("/api/recording/check")
def recording_check() -> dict[str, str]:
    return recorder.permission_check()


@app.get("/api/meetings/{meeting_id}")
def meeting(meeting_id: str) -> dict[str, Any]:
    meta = _meta_or_404(meeting_id)
    folder = store.meeting_dir(meeting_id)
    for key, name in (("transcript", "transcript.txt"), ("minutes", "minutes.md")):
        path = folder / name
        meta[key] = path.read_text(encoding="utf-8") if path.exists() else ""
    meta["voices"] = _voices(folder, meta.get("speakers") or {})
    return meta


def _voices(folder: Path, names: dict[str, str]) -> list[dict[str, Any]]:
    """The speakers found in the transcript, each with a line they said."""
    path = folder / "transcript.json"
    if not path.exists():
        return []
    import json

    found: dict[str, dict[str, Any]] = {}
    for seg in json.loads(path.read_text(encoding="utf-8")):
        label = seg.get("speaker") or ""
        if not label:
            continue
        v = found.setdefault(
            label,
            {"label": label, "name": names.get(label, ""), "lines": 0, "sample": ""},
        )
        v["lines"] += 1
        if (
            len(seg.get("text", "")) > len(v["sample"])
            and len(seg.get("text", "")) < 160
        ):
            v["sample"] = seg["text"]
    return sorted(
        found.values(),
        key=lambda v: (
            int(v["label"].split()[-1]) if v["label"].split()[-1].isdigit() else 0
        ),
    )


class SpeakerNames(BaseModel):
    names: dict[str, str]


@app.put("/api/meetings/{meeting_id}/speakers")
def name_speakers(meeting_id: str, body: SpeakerNames) -> dict[str, Any]:
    meta = _meta_or_404(meeting_id)
    if meta.get("status") in LOCKED:
        raise HTTPException(409, "Please wait until this meeting is ready")
    pipeline.rename_speakers(meeting_id, body.names)
    return meeting(meeting_id)


class MinutesEdit(BaseModel):
    markdown: str


@app.put("/api/meetings/{meeting_id}/minutes")
def edit_minutes(meeting_id: str, body: MinutesEdit) -> dict[str, str]:
    _meta_or_404(meeting_id)
    pipeline.save_minutes(meeting_id, body.markdown)
    return {"status": "saved"}


class Regenerate(BaseModel):
    language: Literal["id", "en"]


@app.post("/api/meetings/{meeting_id}/regenerate")
def regenerate(meeting_id: str, body: Regenerate) -> dict[str, str]:
    meta = _meta_or_404(meeting_id)
    if meta.get("status") in LOCKED:
        raise HTTPException(409, "This meeting is still being processed")
    if not (store.meeting_dir(meeting_id) / "transcript.txt").exists():
        raise HTTPException(400, "There is no transcript yet")
    store.update_meta(
        meeting_id, status="minutes", message="Writing the minutes…", error=None
    )
    pipeline.regenerate(meeting_id, body.language)
    return {"status": "started"}


@app.get("/api/meetings/{meeting_id}/download/{kind}")
def download(meeting_id: str, kind: str) -> FileResponse:
    meta = _meta_or_404(meeting_id)
    if kind not in DOWNLOADS:
        raise HTTPException(404, "Unknown file")
    name, label = DOWNLOADS[kind]
    path = store.meeting_dir(meeting_id) / name
    if not path.exists():
        raise HTTPException(404, "File not ready yet")
    nice = f"{label} - {store.slugify(meta['title']) or 'meeting'}{path.suffix}"
    return FileResponse(path, filename=nice)


@app.delete("/api/meetings/{meeting_id}")
def delete(meeting_id: str) -> dict[str, str]:
    meta = _meta_or_404(meeting_id)
    if meta.get("status") in LOCKED:
        raise HTTPException(409, "This meeting is still being processed")
    shutil.rmtree(store.meeting_dir(meeting_id))
    return {"status": "deleted"}


class Glossary(BaseModel):
    words: list[str]


class Settings(BaseModel):
    engine: Literal["claude_code", "api_key"]
    has_key: bool
    has_claude_code: bool
    ready: bool
    transcriber: Literal[
        "local",
        "gemini",
        "deepgram",
        "elevenlabs",
        "groq",
        "assemblyai",
        "gladia",
        "speechmatics",
    ] = "local"
    has_gemini_key: bool = False
    has_deepgram_key: bool = False
    has_elevenlabs_key: bool = False
    has_groq_key: bool = False
    has_assemblyai_key: bool = False
    has_gladia_key: bool = False
    has_speechmatics_key: bool = False


class KeyIn(BaseModel):
    key: str


class EngineIn(BaseModel):
    engine: Literal["claude_code", "api_key"]


class TranscriberIn(BaseModel):
    transcriber: Literal[
        "local",
        "gemini",
        "deepgram",
        "elevenlabs",
        "groq",
        "assemblyai",
        "gladia",
        "speechmatics",
    ]


@app.get("/api/settings")
def get_settings() -> Settings:
    engine = store.read_engine()
    has_key = bool(store.read_api_key())
    has_cc = find_claude() is not None
    ready = has_cc if engine == "claude_code" else has_key
    return Settings(
        engine=engine,  # type: ignore[arg-type]
        has_key=has_key,
        has_claude_code=has_cc,
        ready=ready,
        transcriber=store.read_transcriber(),  # type: ignore[arg-type]
        has_gemini_key=bool(store.read_gemini_key()),
        has_deepgram_key=bool(store.read_deepgram_key()),
        has_elevenlabs_key=bool(store.read_elevenlabs_key()),
        has_groq_key=bool(store.read_groq_key()),
        has_assemblyai_key=bool(store.read_assemblyai_key()),
        has_gladia_key=bool(store.read_gladia_key()),
        has_speechmatics_key=bool(store.read_speechmatics_key()),
    )


@app.put("/api/settings/key")
def put_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_api_key(body.key)
    store.write_engine("api_key")
    return get_settings()


@app.put("/api/settings/engine")
def put_engine(body: EngineIn) -> Settings:
    store.write_engine(body.engine)
    return get_settings()


@app.put("/api/settings/transcriber")
def put_transcriber(body: TranscriberIn) -> Settings:
    store.write_transcriber(body.transcriber)
    return get_settings()


@app.put("/api/settings/gemini-key")
def put_gemini_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_gemini_key(body.key)
    store.write_transcriber("gemini")
    return get_settings()


@app.put("/api/settings/deepgram-key")
def put_deepgram_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_deepgram_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("deepgram")
    return get_settings()


@app.put("/api/settings/elevenlabs-key")
def put_elevenlabs_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_elevenlabs_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("elevenlabs")
    return get_settings()


@app.put("/api/settings/groq-key")
def put_groq_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_groq_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("groq")
    return get_settings()


@app.put("/api/settings/assemblyai-key")
def put_assemblyai_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_assemblyai_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("assemblyai")
    return get_settings()


@app.put("/api/settings/gladia-key")
def put_gladia_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_gladia_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("gladia")
    return get_settings()


@app.put("/api/settings/speechmatics-key")
def put_speechmatics_key(body: KeyIn) -> Settings:
    if not body.key.strip():
        raise HTTPException(400, "Please paste a key")
    store.write_speechmatics_key(body.key)
    if store.read_transcriber() == "local":
        store.write_transcriber("speechmatics")
    return get_settings()


class KamusIn(BaseModel):
    ids: list[str]


def _glossary_state() -> dict[str, Any]:
    chosen = store.read_kamus()
    return {
        "words": store.read_glossary(),
        "kamus": [
            {
                "id": d["id"],
                "label": d["label"],
                "count": len(d["terms"]),
                "sample": d["terms"][:8],
                "on": d["id"] in chosen,
            }
            for d in store.kamus_domains()
        ],
    }


@app.get("/api/glossary")
def get_glossary() -> dict[str, Any]:
    return _glossary_state()


@app.put("/api/glossary")
def put_glossary(body: Glossary) -> dict[str, Any]:
    store.write_glossary(body.words)
    return _glossary_state()


@app.put("/api/kamus")
def put_kamus(body: KamusIn) -> dict[str, Any]:
    store.write_kamus(body.ids)
    return _glossary_state()


def main() -> None:
    import uvicorn

    url = "http://127.0.0.1:8765"
    if not os.environ.get("NOTETAKER_NO_BROWSER"):
        threading.Timer(1.5, lambda: webbrowser.open(url)).start()
    uvicorn.run(app, host="127.0.0.1", port=8765, log_level="warning")


if __name__ == "__main__":
    main()
