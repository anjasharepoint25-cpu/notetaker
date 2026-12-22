"""Where meetings live on disk: one folder per meeting."""

from __future__ import annotations

import json
import os
import re
import time
from datetime import datetime
from importlib.resources import files
from pathlib import Path
from typing import Any

from .terms import Corrector, is_easy, term_of

ID_PATTERN = re.compile(r"^[0-9]{8}-[0-9]{6}-[a-z0-9-]{0,40}$")


def home() -> Path:
    root = Path(os.environ.get("NOTETAKER_HOME", Path.home() / "Notetaker"))
    (root / "meetings").mkdir(parents=True, exist_ok=True)
    return root


def slugify(text: str) -> str:
    slug = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    return slug[:40].strip("-")


def new_meeting_id(title: str, now: datetime | None = None) -> str:
    now = now or datetime.now()
    return f"{now:%Y%m%d-%H%M%S}-{slugify(title)}"


def meeting_dir(meeting_id: str) -> Path:
    if not ID_PATTERN.match(meeting_id):
        raise KeyError(meeting_id)
    return home() / "meetings" / meeting_id


def read_meta(meeting_id: str) -> dict[str, Any]:
    path = meeting_dir(meeting_id) / "meta.json"
    if not path.exists():
        raise KeyError(meeting_id)
    data: dict[str, Any] = json.loads(path.read_text(encoding="utf-8"))
    return data


def write_meta(meeting_id: str, meta: dict[str, Any]) -> None:
    folder = meeting_dir(meeting_id)
    folder.mkdir(parents=True, exist_ok=True)
    tmp = folder / "meta.json.tmp"
    tmp.write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")
    tmp.replace(folder / "meta.json")


def update_meta(meeting_id: str, **changes: Any) -> dict[str, Any]:
    meta = read_meta(meeting_id)
    meta.update(changes)
    write_meta(meeting_id, meta)
    return meta


def list_meetings() -> list[dict[str, Any]]:
    items = []
    for folder in sorted((home() / "meetings").iterdir(), reverse=True):
        if folder.is_dir() and (folder / "meta.json").exists():
            try:
                items.append(read_meta(folder.name))
            except (KeyError, json.JSONDecodeError):
                continue
    return items


def _snippet(text: str, q: str) -> str | None:
    """About a line of text around the first match, or None."""
    flat = " ".join(re.sub(r"[#*_|>]+", " ", text).split())
    i = flat.lower().find(q.lower())
    if i < 0:
        return None
    start, end = max(0, i - 60), min(len(flat), i + len(q) + 80)
    return ("…" if start else "") + flat[start:end] + ("…" if end < len(flat) else "")


def search(q: str, limit: int = 50) -> list[dict[str, Any]]:
    """Meetings whose title, minutes or transcript mention q, newest first."""
    q = q.strip()
    if not q:
        return []
    found = []
    for meta in list_meetings():
        folder = meeting_dir(str(meta["id"]))
        title = str(meta.get("title") or "")
        snippet = None
        for name in ("minutes.md", "transcript.txt"):
            path = folder / name
            if path.exists():
                snippet = _snippet(
                    path.read_text(encoding="utf-8", errors="replace"), q
                )
                if snippet:
                    break
        if snippet or q.lower() in title.lower():
            found.append({**meta, "snippet": snippet or ""})
            if len(found) >= limit:
                break
    return found


def read_glossary() -> list[str]:
    path = home() / "glossary.txt"
    if not path.exists():
        return []
    return [
        w.strip() for w in path.read_text(encoding="utf-8").splitlines() if w.strip()
    ]


def write_glossary(words: list[str]) -> None:
    cleaned = [w.strip() for w in words if w.strip()]
    (home() / "glossary.txt").write_text("\n".join(cleaned) + "\n", encoding="utf-8")


def _key_path() -> Path:
    return home() / "claude_key.txt"


def read_api_key() -> str:
    """The Claude key saved in the app, if any (the environment wins)."""
    env = os.environ.get("ANTHROPIC_API_KEY", "").strip()
    if env:
        return env
    path = _key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_api_key(key: str) -> None:
    path = _key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _settings() -> dict[str, Any]:
    path = home() / "settings.json"
    if path.exists():
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
            return data if isinstance(data, dict) else {}
        except json.JSONDecodeError:
            pass
    return {}


def _save_setting(key: str, value: Any) -> None:
    data = _settings()
    data[key] = value
    (home() / "settings.json").write_text(json.dumps(data), encoding="utf-8")


def read_engine() -> str:
    """How minutes are written: 'claude_code' (login) or 'api_key'."""
    engine = _settings().get("engine")
    if engine in ("claude_code", "api_key"):
        return str(engine)
    return "api_key" if read_api_key() else "claude_code"


def write_engine(engine: str) -> None:
    if engine not in ("claude_code", "api_key"):
        raise ValueError(engine)
    _save_setting("engine", engine)


def _gemini_key_path() -> Path:
    return home() / "gemini_key.txt"


def read_gemini_key() -> str:
    """The Google Gemini key saved in the app, if any (the environment wins)."""
    env = os.environ.get("GEMINI_API_KEY", "").strip()
    if env:
        return env
    path = _gemini_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_gemini_key(key: str) -> None:
    path = _gemini_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _deepgram_key_path() -> Path:
    return home() / "deepgram_key.txt"


def read_deepgram_key() -> str:
    """The Deepgram key saved in the app, if any (the environment wins)."""
    env = os.environ.get("DEEPGRAM_API_KEY", "").strip()
    if env:
        return env
    path = _deepgram_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_deepgram_key(key: str) -> None:
    path = _deepgram_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _elevenlabs_key_path() -> Path:
    return home() / "elevenlabs_key.txt"


def read_elevenlabs_key() -> str:
    """The ElevenLabs key saved in the app, if any (the environment wins)."""
    env = os.environ.get("ELEVENLABS_API_KEY", "").strip()
    if env:
        return env
    path = _elevenlabs_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_elevenlabs_key(key: str) -> None:
    path = _elevenlabs_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _groq_key_path() -> Path:
    return home() / "groq_key.txt"


def read_groq_key() -> str:
    """The Groq key saved in the app, if any (the environment wins)."""
    env = os.environ.get("GROQ_API_KEY", "").strip()
    if env:
        return env
    path = _groq_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_groq_key(key: str) -> None:
    path = _groq_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _assemblyai_key_path() -> Path:
    return home() / "assemblyai_key.txt"


def read_assemblyai_key() -> str:
    """The AssemblyAI key saved in the app, if any (the environment wins)."""
    env = os.environ.get("ASSEMBLYAI_API_KEY", "").strip()
    if env:
        return env
    path = _assemblyai_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_assemblyai_key(key: str) -> None:
    path = _assemblyai_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _gladia_key_path() -> Path:
    return home() / "gladia_key.txt"


def read_gladia_key() -> str:
    """The Gladia key saved in the app, if any (the environment wins)."""
    env = os.environ.get("GLADIA_API_KEY", "").strip()
    if env:
        return env
    path = _gladia_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_gladia_key(key: str) -> None:
    path = _gladia_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


def _speechmatics_key_path() -> Path:
    return home() / "speechmatics_key.txt"


def read_speechmatics_key() -> str:
    """The Speechmatics key saved in the app, if any (the environment wins)."""
    env = os.environ.get("SPEECHMATICS_API_KEY", "").strip()
    if env:
        return env
    path = _speechmatics_key_path()
    return path.read_text(encoding="utf-8").strip() if path.exists() else ""


def write_speechmatics_key(key: str) -> None:
    path = _speechmatics_key_path()
    path.write_text(key.strip() + "\n", encoding="utf-8")
    path.chmod(0o600)  # readable only by this Mac user


TRANSCRIBERS = (
    "local",
    "gemini",
    "deepgram",
    "elevenlabs",
    "groq",
    "assemblyai",
    "gladia",
    "speechmatics",
)


def read_transcriber() -> str:
    """Where speech becomes text: 'local' (Whisper), 'gemini', 'deepgram',
    'elevenlabs', 'groq', 'assemblyai', 'gladia' or 'speechmatics'."""
    value = _settings().get("transcriber")
    return str(value) if value in TRANSCRIBERS else "local"


def write_transcriber(value: str) -> None:
    if value not in TRANSCRIBERS:
        raise ValueError(value)
    _save_setting("transcriber", value)


# Built-in dictionaries ("kamus") per field, shared with the Rust version.
DEFAULT_KAMUS = ["kantor"]


def kamus_domains() -> list[dict[str, Any]]:
    text = files("notetaker").joinpath("static/kamus.json").read_text(encoding="utf-8")
    return list(json.loads(text)["domains"])


def read_kamus() -> list[str]:
    """Ids of the dictionaries that are switched on."""
    chosen = _settings().get("kamus", DEFAULT_KAMUS)
    known = {d["id"] for d in kamus_domains()}
    return [k for k in chosen if k in known] if isinstance(chosen, list) else []


def write_kamus(ids: list[str]) -> None:
    known = [d["id"] for d in kamus_domains()]
    _save_setting("kamus", [k for k in known if k in ids])


def kamus_terms(ids: list[str]) -> list[str]:
    """Terms of the chosen dictionaries, taking turns so each field's most-used
    terms come first (the speech model only reads the top of the list)."""
    lists = [d["terms"] for d in kamus_domains() if d["id"] in ids]
    out: list[str] = []
    for i in range(max((len(t) for t in lists), default=0)):
        out += [t[i] for t in lists if i < len(t)]
    return list(dict.fromkeys(out))


def _in_title(word: str, title: str) -> bool:
    """Whole-word match; ALL-CAPS words (IT, PLN) must match exactly, so the
    English word "it" doesn't count."""
    exact = word.isupper()
    if len(word) < (2 if exact else 3):
        return False
    pattern = r"(?<!\w)" + re.escape(word) + r"(?!\w)"
    return re.search(pattern, title, 0 if exact else re.IGNORECASE) is not None


def detect_kamus(title: str) -> list[str]:
    """Dictionaries whose field the meeting title mentions."""
    return [
        d["id"]
        for d in kamus_domains()
        if any(_in_title(w, title) for w in d.get("keywords", []) + d["terms"])
    ]


def meeting_kamus(meta: dict[str, Any]) -> list[str]:
    """The switched-on dictionaries plus the ones the title points to."""
    ids = set(read_kamus()) | set(detect_kamus(str(meta.get("title") or "")))
    return [d["id"] for d in kamus_domains() if d["id"] in ids]


def kamus_heard_as(ids: list[str]) -> dict[str, list[str]]:
    """Known mishearings of the chosen dictionaries' terms."""
    out: dict[str, list[str]] = {}
    for d in kamus_domains():
        if d["id"] in ids:
            for term, heard in (d.get("heard_as") or {}).items():
                out.setdefault(term, []).extend(heard)
    return out


def _own_lines(meta: dict[str, Any]) -> list[str]:
    """The meeting's own Names & Terms lines, then the current ones. A line may
    teach how a term gets misheard: "RUPTL = ruptel, rup tl"."""
    lines = (meta.get("glossary") or []) + read_glossary()
    return [w for w in lines if isinstance(w, str) and w.strip()]


def combined_glossary(meta: dict[str, Any]) -> list[str]:
    """The meeting's own terms, then the current Names & Terms, then the chosen
    dictionaries; your own terms always come first."""
    words = [term_of(w) for w in _own_lines(meta)] + kamus_terms(meeting_kamus(meta))
    return list(dict.fromkeys(w for w in words if w.strip()))


def speech_glossary(meta: dict[str, Any]) -> list[str]:
    """The terms in the order the speech model should get them: speech models
    only read the top of the list, so your own terms come first, then the
    dictionary terms that are hard to spell (PLN, Tanjung Sauh), and plain
    words they already know ("deadline", "follow up") last."""
    own = [term_of(w) for w in _own_lines(meta)]
    kamus = kamus_terms(meeting_kamus(meta))
    hard = [t for t in kamus if not is_easy(t)]
    ordered = own + hard + [t for t in kamus if is_easy(t)]
    return list(dict.fromkeys(w for w in ordered if w.strip()))


def term_corrector(meta: dict[str, Any]) -> Corrector:
    """Fixes misheard names and terms in this meeting's transcript."""
    ids = meeting_kamus(meta)
    return Corrector.from_lines(
        _own_lines(meta) + kamus_terms(ids), kamus_heard_as(ids)
    )


# Recordings can be deleted some days after the minutes are ready, to save
# space; the transcript and the minutes are always kept.
KEEP_DAYS_CHOICES = (0, 7, 30, 90)  # 0 = keep forever
AUDIO_EXT = {
    ".caf",
    ".wav",
    ".m4a",
    ".mp3",
    ".mp4",
    ".mov",
    ".aac",
    ".flac",
    ".ogg",
    ".opus",
    ".webm",
    ".mkv",
    ".m4v",
    ".avi",
    ".wma",
    ".3gp",
    ".audio",
}


def read_keep_days() -> int:
    days = _settings().get("keep_recordings_days", 0)
    return days if days in KEEP_DAYS_CHOICES else 0


def write_keep_days(days: int) -> None:
    if days not in KEEP_DAYS_CHOICES:
        raise ValueError(days)
    _save_setting("keep_recordings_days", days)


def is_recording_file(path: Path) -> bool:
    return path.is_file() and (
        path.suffix.lower() in AUDIO_EXT or path.name.startswith("recording.")
    )


def clean_old_recordings(now: float | None = None) -> int:
    """Delete recordings of finished meetings older than the chosen number of
    days. Returns how many files were removed."""
    days = read_keep_days()
    if not days:
        return 0
    cutoff = (now or time.time()) - days * 86400
    removed = 0
    for meta in list_meetings():
        if meta.get("status") != "done":
            continue
        folder = meeting_dir(str(meta["id"]))
        minutes = folder / "minutes.md"
        if not minutes.exists() or minutes.stat().st_mtime > cutoff:
            continue
        old = [p for p in folder.iterdir() if is_recording_file(p)]
        for p in old:
            p.unlink(missing_ok=True)
            removed += 1
        if old:
            update_meta(str(meta["id"]), audio_removed=True)
    return removed
