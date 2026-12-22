"""Speech-to-text with ElevenLabs Scribe (optional, needs a key).

ElevenLabs' free plan includes the API, with a few hours of audio a month.
The recording goes in one piece (from the first to the last speech), in
Indonesian, with Names & terms as key terms. ElevenLabs also tells the
voices apart, so its speakers are used instead of the ones found on this computer.
"""

from __future__ import annotations

import json
import tempfile
import urllib.error
import urllib.request
import uuid
from pathlib import Path
from typing import Any

import numpy as np

from .gemini import plan_pieces, words_to_segments, write_flac
from .transcribe import SAMPLE_RATE, ProgressFn, Segment, load_audio, split_points

URL = "https://api.elevenlabs.io/v1/speech-to-text"
MODEL = "scribe_v3"
LANGUAGE = "ind"  # Indonesian; English words in between still come through
# ElevenLabs takes up to 1000 key terms but charges 20% more with any, and a
# 20-second minimum per request above 100; the top 50 are the ones that matter.
MAX_TERMS = 50
MAX_TERM_CHARS = 50
MAX_TERM_WORDS = 5
_BAD_TERM_CHARS = set("<>{}[]\\")
# Scribe takes files of up to 15 hours; one piece keeps the speakers the same
# through the whole meeting.
PIECE_SECONDS = 10 * 60 * 60
TIMEOUT = 60 * 60


class ElevenLabsError(RuntimeError):
    pass


def key_terms(glossary: list[str]) -> list[str]:
    """The terms ElevenLabs accepts, in order, at most MAX_TERMS."""
    out: list[str] = []
    for term in glossary:
        t = " ".join(term.split())
        if (
            t
            and len(t) <= MAX_TERM_CHARS
            and len(t.split()) <= MAX_TERM_WORDS
            and not _BAD_TERM_CHARS & set(t)
            and t not in out
        ):
            out.append(t)
        if len(out) == MAX_TERMS:
            break
    return out


def form_fields(glossary: list[str]) -> list[tuple[str, str]]:
    fields = [
        ("model_id", MODEL),
        ("language_code", LANGUAGE),
        ("diarize", "true"),
        ("tag_audio_events", "false"),
        ("timestamps_granularity", "word"),
    ]
    return fields + [("keyterms", t) for t in key_terms(glossary)]


def multipart(
    fields: list[tuple[str, str]], audio: bytes, filename: str, field: str = "file"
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
        f'--{boundary}\r\nContent-Disposition: form-data; name="{field}"; '
        f'filename="{filename}"\r\nContent-Type: audio/flac\r\n\r\n'.encode()
        + audio
        + b"\r\n"
    )
    parts.append(f"--{boundary}--\r\n".encode())
    return b"".join(parts), f"multipart/form-data; boundary={boundary}"


def words_of(response: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words, with their speaker, from a /speech-to-text response."""
    out = []
    for w in response.get("words") or []:
        if not isinstance(w, dict) or w.get("type", "word") != "word":
            continue
        text = str(w.get("text") or "").strip()
        if text and isinstance(w.get("start"), (int, float)):
            out.append(
                {
                    "text": text,
                    "start": float(w["start"]),
                    "end": float(w.get("end") or w["start"]),
                    "speaker": str(w.get("speaker_id") or ""),
                }
            )
    return out


def to_segments(words: list[dict[str, Any]], offset: float) -> list[Segment]:
    """Lines as for the other transcribers, with a new line whenever the
    speaker changes; each line keeps ElevenLabs' speaker ("speaker_0")."""
    out: list[Segment] = []
    run: list[dict[str, Any]] = []

    def flush() -> None:
        if run:
            for seg in words_to_segments(run, offset):
                seg.speaker = run[0]["speaker"]
                out.append(seg)
            run.clear()

    for w in words:
        if run and w["speaker"] != run[-1]["speaker"]:
            flush()
        run.append(w)
    flush()
    return out


def _friendly(code: int, body: str) -> ElevenLabsError:
    low = body.lower()
    if "quota" in low or "credits" in low or code == 402:
        return ElevenLabsError(
            "ElevenLabs' monthly quota has run out. It refills next month, or "
            "upgrade at elevenlabs.io."
        )
    if code in (401, 403):
        return ElevenLabsError(
            "ElevenLabs did not accept the key. Check it under Settings "
            "(it needs Speech to Text access)."
        )
    if code == 429:
        return ElevenLabsError(
            "ElevenLabs is busy (too many requests). Try again in a minute."
        )
    return ElevenLabsError(
        f"ElevenLabs could not transcribe the recording (error {code}): {body[:300]}"
    )


def _send(audio_file: Path, api_key: str, glossary: list[str]) -> dict[str, Any]:
    body, content_type = multipart(
        form_fields(glossary), audio_file.read_bytes(), audio_file.name
    )
    request = urllib.request.Request(
        URL,
        data=body,
        method="POST",
        headers={"xi-api-key": api_key, "Content-Type": content_type},
    )
    try:
        with urllib.request.urlopen(request, timeout=TIMEOUT) as resp:
            return dict(json.loads(resp.read().decode("utf-8")))
    except urllib.error.HTTPError as exc:
        raise _friendly(exc.code, exc.read().decode("utf-8", "ignore")) from exc
    except urllib.error.URLError as exc:
        raise ElevenLabsError(f"Could not reach ElevenLabs: {exc.reason}") from exc


def transcribe_elevenlabs(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise ElevenLabsError(
            "The ElevenLabs key is not set up yet. Add it under Settings."
        )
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
            if progress:
                progress(
                    0.05 + 0.95 * i / len(pieces),
                    f"Sending to ElevenLabs… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to ElevenLabs…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)
            try:
                response = _send(piece, api_key, glossary or [])
            finally:
                piece.unlink(missing_ok=True)
            segs = to_segments(words_of(response), s / SAMPLE_RATE)
            for seg in segs:  # speakers of different pieces are not the same
                seg.speaker = f"{i}:{seg.speaker}" if seg.speaker else ""
            segments.extend(segs)
    if progress:
        progress(1.0, "Transcription finished")
    return segments
