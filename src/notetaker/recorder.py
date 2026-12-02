"""Live recording: runs the small Mac recorder program and tracks its state.

Modes:
  offline - microphone only (everyone is in the room)
  online  - microphone (you) + computer sound (people on the call)
  hybrid  - microphone (people in the room) + computer sound (people online)
"""

from __future__ import annotations

import contextlib
import json
import os
import signal
import subprocess
import threading
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any, Literal

from . import pipeline, store
from .minutes import Language

Mode = Literal["offline", "online", "hybrid"]

# (recorder option, file name, source label) per mode
TRACKS: dict[str, list[tuple[str, str, str]]] = {
    "offline": [("mic", "mic.caf", "")],
    "online": [("mic", "mic.caf", "Me"), ("system", "system.caf", "Online")],
    "hybrid": [("mic", "mic.caf", "Room"), ("system", "system.caf", "Online")],
}


def _app_name() -> str:
    """Which app macOS asks permission for: the Notetaker app, or Terminal."""
    return "Notetaker" if os.environ.get("NOTETAKER_APP") else "Terminal"


def _message(code: str) -> str | None:
    app = _app_name()
    messages = {
        "mic_permission": (
            "The app is not allowed to use the microphone. Open System Settings → "
            f"Privacy & Security → Microphone, turn on {app}, then quit Notetaker "
            "and open it again."
        ),
        "system_permission": (
            "The app is not allowed to record the computer's sound yet. Open System "
            "Settings → Privacy & Security → Screen & System Audio Recording, turn on "
            f"{app}, then quit Notetaker and open it again."
        ),
        "no_mic": "No microphone was found. Plug one in or check the sound settings.",
    }
    return messages.get(code)


START_TIMEOUT = 90  # seconds; macOS may be showing a permission prompt


class RecordingError(RuntimeError):
    """A problem starting or stopping a recording, in plain words."""


def recorder_path() -> Path:
    env = os.environ.get("NOTETAKER_RECORDER")
    if env:
        return Path(env)
    return Path(__file__).resolve().parents[2] / "bin" / "notetaker-recorder"


@dataclass
class Recording:
    meeting_id: str
    mode: str
    language: Language
    proc: subprocess.Popen[str]
    started: threading.Event = field(default_factory=threading.Event)
    finished: threading.Event = field(default_factory=threading.Event)
    levels: dict[str, float] = field(default_factory=dict)
    seconds: float = 0.0
    error: str | None = None
    warnings: list[str] = field(default_factory=list)


_lock = threading.Lock()
_current: Recording | None = None


def _read_output(rec: Recording) -> None:
    assert rec.proc.stdout is not None
    for line in rec.proc.stdout:
        try:
            event: dict[str, Any] = json.loads(line)
        except json.JSONDecodeError:
            continue
        kind = event.get("event")
        if kind == "started":
            rec.started.set()
        elif kind == "level":
            rec.seconds = float(event.get("seconds", 0.0))
            rec.levels = {k: float(event[k]) for k in ("mic", "system") if k in event}
        elif kind == "error":
            code = str(event.get("code", ""))
            message = _message(code) or str(event.get("message", "Recording failed"))
            if rec.started.is_set():
                rec.warnings.append(message)
            else:
                rec.error = message
    rec.proc.wait()
    rec.finished.set()
    rec.started.set()  # release anyone waiting for the start


def start(title: str, mode: Mode, language: Language) -> str:
    global _current
    with _lock:
        if _current is not None:
            raise RecordingError("A recording is already running.")
        exe = recorder_path()
        if not exe.exists():
            raise RecordingError(
                "The recorder is not installed yet. Close the Notetaker window and "
                "start it again with 'Start Notetaker.command'."
            )
        title = title.strip() or "Meeting"
        meeting_id = store.new_meeting_id(title)
        folder = store.meeting_dir(meeting_id)
        folder.mkdir(parents=True, exist_ok=False)
        tracks = TRACKS[mode]
        store.write_meta(
            meeting_id,
            {
                "id": meeting_id,
                "title": title,
                "date": datetime.now().strftime("%Y-%m-%d %H:%M"),
                "source_file": None,
                "mode": mode,
                "tracks": [{"file": f, "label": label} for _, f, label in tracks],
                "language": language,
                "glossary": store.read_glossary(),
                "status": "recording",
                "progress": 0.0,
                "message": "Recording…",
                "error": None,
            },
        )
        cmd = [str(exe)]
        for kind, name, _ in tracks:
            cmd += [f"--{kind}", str(folder / name)]
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        rec = Recording(meeting_id, mode, language, proc)
        threading.Thread(target=_read_output, args=(rec,), daemon=True).start()
        rec.started.wait(START_TIMEOUT)
        if rec.error or rec.finished.is_set() or not rec.started.is_set():
            _stop_process(rec)
            message = rec.error or "The recording could not start."
            store.update_meta(meeting_id, status="error", error=message)
            raise RecordingError(message)
        _current = rec
        return meeting_id


def _stop_process(rec: Recording) -> None:
    if rec.proc.poll() is None:
        rec.proc.send_signal(signal.SIGINT)
        try:
            rec.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            rec.proc.kill()
    rec.finished.wait(5)


def stop() -> str:
    """Stop the recording, save the files, and start writing the minutes."""
    global _current
    with _lock:
        rec = _current
        if rec is None:
            raise RecordingError("Nothing is being recorded.")
        _current = None
    _stop_process(rec)
    folder = store.meeting_dir(rec.meeting_id)
    tracks = [(folder / name, label) for _, name, label in TRACKS[rec.mode]]
    store.update_meta(rec.meeting_id, duration=rec.seconds)
    pipeline.start_processing(rec.meeting_id, tracks, rec.language)
    return rec.meeting_id


def status() -> dict[str, Any]:
    rec = _current
    if rec is None:
        return {"active": False}
    if rec.finished.is_set():
        # the recorder stopped by itself: keep what was saved
        with contextlib.suppress(RecordingError):
            stop()
        return {"active": False}
    meta = store.read_meta(rec.meeting_id)
    return {
        "active": True,
        "id": rec.meeting_id,
        "title": meta["title"],
        "mode": rec.mode,
        "seconds": rec.seconds,
        "levels": rec.levels,
        "warnings": rec.warnings,
    }


def recover_interrupted() -> None:
    """Recordings cut off when the app closed: process whatever was saved."""
    for meta in store.list_meetings():
        if meta.get("status") != "recording":
            continue
        folder = store.meeting_dir(meta["id"])
        tracks = [(folder / t["file"], t["label"]) for t in meta.get("tracks", [])]
        pipeline.start_processing(meta["id"], tracks, meta.get("language", "id"))


def permission_check() -> dict[str, str]:
    exe = recorder_path()
    if not exe.exists():
        return {"mic": "missing", "system": "missing"}
    try:
        out = subprocess.run(
            [str(exe), "--check"], capture_output=True, text=True, timeout=10
        ).stdout
        data = json.loads(out.strip().splitlines()[-1])
        return {"mic": str(data["mic"]), "system": str(data["system"])}
    except (subprocess.SubprocessError, json.JSONDecodeError, KeyError, IndexError):
        return {"mic": "unknown", "system": "unknown"}
