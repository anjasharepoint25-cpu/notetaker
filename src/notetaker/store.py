"""Where meetings live on disk: one folder per meeting."""

from __future__ import annotations

import json
from importlib.resources import files
import os
import re
from datetime import datetime
from pathlib import Path
from typing import Any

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


def combined_glossary(meta: dict[str, Any]) -> list[str]:
    """The meeting's own terms, then the current Names & Terms, then the chosen
    dictionaries; your own terms always come first."""
    words = (meta.get("glossary") or []) + read_glossary() + kamus_terms(read_kamus())
    return list(dict.fromkeys(w for w in words if w.strip()))
