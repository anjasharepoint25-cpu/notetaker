"""Speech-to-text with Whisper large-v3 on Groq (optional, needs a key).

Groq's free plan includes the API: up to 30 minutes of audio an hour and 2
hours a day. The recording is sent in pieces of at most 10 minutes (Groq takes
files of up to 25 MB on the free plan), in Indonesian, with Names & terms as a
spelling hint. When the hourly limit is reached, Notetaker waits as long as
Groq says and carries on. Telling voices apart happens on this computer.
"""

from __future__ import annotations

import json
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

import numpy as np

from .gemini import plan_pieces, words_to_segments, write_flac
from .transcribe import SAMPLE_RATE, ProgressFn, Segment, load_audio, split_points

URL = "https://api.groq.com/openai/v1/audio/transcriptions"
MODEL = "whisper-large-v3"  # the most accurate; "-turbo" is faster but less so
LANGUAGE = "id"  # Indonesian; English words in between still come through
PIECE_SECONDS = 10 * 60
PROMPT_CHARS = 600  # Whisper reads at most 224 tokens of prompt
MAX_WAIT = 65 * 60  # the free limit is per hour
TIMEOUT = 15 * 60


class GroqError(RuntimeError):
    pass


class RateLimited(GroqError):
    def __init__(self, wait: float) -> None:
        super().__init__(
            "Groq's free limit is reached (30 minutes of audio an hour, "
            "2 hours a day). Try again later."
        )
        self.wait = wait


def prompt(glossary: list[str]) -> str:
    """Names & terms as a comma list, as many as fit."""
    out = ""
    for term in dict.fromkeys(" ".join(t.split()) for t in glossary):
        if not term:
            continue
        nxt = f"{out}, {term}" if out else term
        if len(nxt) > PROMPT_CHARS:
            break
        out = nxt
    return out


def form_fields(glossary: list[str]) -> list[tuple[str, str]]:
    fields = [
        ("model", MODEL),
        ("language", LANGUAGE),
        ("response_format", "verbose_json"),
        ("timestamp_granularities[]", "word"),
        ("temperature", "0"),
    ]
    hint = prompt(glossary)
    return fields + [("prompt", hint)] if hint else fields


def multipart(
    fields: list[tuple[str, str]], audio: bytes, filename: str
) -> tuple[bytes, str]:
    """A multipart/form-data body and its Content-Type."""
    boundary = uuid.uuid4().hex
    parts: list[bytes] = []
    for name, value in fields:
        parts.append(
            f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"'
            f"\r\n\r\n{value}\r\n".encode()
        )
    parts.append(
        f'--{boundary}\r\nContent-Disposition: form-data; name="file"; '
        f'filename="{filename}"\r\nContent-Type: audio/flac\r\n\r\n'.encode()
        + audio
        + b"\r\n"
    )
    parts.append(f"--{boundary}--\r\n".encode())
    return b"".join(parts), f"multipart/form-data; boundary={boundary}"


def words_of(response: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words from a verbose_json transcription."""
    out = []
    for w in response.get("words") or []:
        if not isinstance(w, dict):
            continue
        text = str(w.get("word") or "").strip()
        if text and isinstance(w.get("start"), (int, float)):
            out.append(
                {
                    "text": text,
                    "start": float(w["start"]),
                    "end": float(w.get("end") or w["start"]),
                }
            )
    return out


def _friendly(code: int, body: str, retry_after: str | None) -> GroqError:
    if code == 429:
        try:
            wait = float(retry_after or "")
        except ValueError:
            wait = 60.0
        return RateLimited(wait)
    if code in (401, 403):
        return GroqError("Groq did not accept the key. Check it under Settings.")
    if code == 413:
        return GroqError("The piece was too big for Groq.")
    return GroqError(
        f"Groq could not transcribe the recording (error {code}): {body[:300]}"
    )


def _send(audio_file: Path, api_key: str, glossary: list[str]) -> dict[str, Any]:
    body, content_type = multipart(
        form_fields(glossary), audio_file.read_bytes(), audio_file.name
    )
    request = urllib.request.Request(
        URL,
        data=body,
        method="POST",
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": content_type,
            "User-Agent": "notetaker",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=TIMEOUT) as resp:
            return dict(json.loads(resp.read().decode("utf-8")))
    except urllib.error.HTTPError as exc:
        raise _friendly(
            exc.code,
            exc.read().decode("utf-8", "ignore"),
            exc.headers.get("retry-after") if exc.headers else None,
        ) from exc
    except urllib.error.URLError as exc:
        raise GroqError(f"Could not reach Groq: {exc.reason}") from exc


def send_waiting(
    send: Callable[[], dict[str, Any]],
    say: Callable[[str], None],
    sleep: Callable[[float], None] = time.sleep,
) -> dict[str, Any]:
    """Send; when the hourly free limit is hit, wait as Groq asks (up to an
    hour, so a long meeting still gets done) and send again."""
    waited = 0.0
    while True:
        try:
            return send()
        except RateLimited as exc:
            wait = max(1.0, exc.wait)
            if waited + wait > MAX_WAIT:
                raise
            say(f"Groq's free hourly limit is reached, waiting {wait / 60:.0f} min…")
            sleep(wait)
            waited += wait


def transcribe_groq(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise GroqError("The Groq key is not set up yet. Add it under Settings.")
    if progress:
        progress(0.0, "Preparing the audio…")
    audio = load_audio(path)
    ranges = [
        (s, e)
        for s, e in split_points(audio)
        if np.abs(audio[s:e]).max(initial=0.0) >= 1e-3
    ]
    if not ranges:
        return []
    pieces = plan_pieces(ranges, PIECE_SECONDS)
    segments: list[Segment] = []
    with tempfile.TemporaryDirectory(prefix="notetaker-") as tmp:
        for i, (s, e) in enumerate(pieces):
            fraction = 0.05 + 0.95 * i / len(pieces)
            if progress:
                progress(
                    fraction,
                    f"Sending to Groq… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to Groq…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)

            def send(piece: Path = piece) -> dict[str, Any]:
                return _send(piece, api_key, glossary or [])

            def say(message: str, fraction: float = fraction) -> None:
                if progress:
                    progress(fraction, message)

            try:
                response = send_waiting(send, say)
            finally:
                piece.unlink(missing_ok=True)
            segments.extend(words_to_segments(words_of(response), s / SAMPLE_RATE))
    if progress:
        progress(1.0, "Transcription finished")
    return segments
