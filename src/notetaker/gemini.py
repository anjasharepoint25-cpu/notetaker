"""Speech-to-text with Google's Gemini 3.5 Transcribe (optional, needs a key).

Faster and usually more accurate than Whisper on this Mac, but the audio is
sent to Google. The recording is cut at pauses into pieces of at most 25
minutes (Gemini takes 30 minutes at most when it also gives word times), each
piece is uploaded, transcribed word by word with times, and the words are put
back together into lines. Telling voices apart still happens on this Mac.

Gemini does not allow custom vocabulary together with word times, so the
Names & Terms list is not sent here; Claude still uses it for the minutes.
"""

from __future__ import annotations

import contextlib
import re
import subprocess
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import numpy as np

from .transcribe import (
    SAMPLE_RATE,
    ProgressFn,
    Segment,
    is_hallucination,
    load_audio,
    split_points,
    split_sentences,
)

MODEL = "gemini-transcribe-1"  # replaces gemini-3.5-transcribe, same requests
PIECE_SECONDS = 25 * 60  # Gemini's limit with word times is 30 minutes
LANGUAGES = ["id-ID", "en-US"]  # a hint; Gemini still writes each as spoken
LINE_PAUSE = 1.0  # a silence this long between words starts a new line
LINE_MAX_SECONDS = 30.0

# common little words, to label each line's language (Gemini doesn't say)
_ID_TEXT = (
    "yang dan di ini itu untuk dengan tidak ada kita saya akan dari ke juga sudah "
    "bisa kalau jadi nya ya kami mereka pada atau dalam sama lagi belum harus "
    "karena tapi apa gimana nanti sih dong kan aja udah gak nggak enggak"
)
_EN_TEXT = (
    "the and is to of we you that it for this are have will be on with not "
    "can what so if they our was would just there do your about which "
    "everyone morning good thank thanks please yes let lets"
)
_ID_WORDS = frozenset(_ID_TEXT.split())
_EN_WORDS = frozenset(_EN_TEXT.split())


class GeminiError(RuntimeError):
    pass


def plan_pieces(
    ranges: list[tuple[int, int]], piece_seconds: float | None = None
) -> list[tuple[int, int]]:
    """Join utterance ranges into pieces no longer than piece_seconds."""
    limit = int((piece_seconds or PIECE_SECONDS) * SAMPLE_RATE)
    pieces: list[tuple[int, int]] = []
    for s, e in ranges:
        if pieces and e - pieces[-1][0] <= limit:
            pieces[-1] = (pieces[-1][0], e)
        else:
            pieces.append((s, e))
    return pieces


def guess_language(text: str) -> str:
    words = re.findall(r"[a-z]+", text.lower())
    en = sum(w in _EN_WORDS for w in words)
    idn = sum(w in _ID_WORDS for w in words)
    return "en" if en > idn else "id"


def _seconds(offset: Any) -> float | None:
    """'1.250s' -> 1.25"""
    if offset is None:
        return None
    m = re.match(r"^\s*(-?[\d.]+)\s*s?\s*$", str(offset))
    return float(m.group(1)) if m else None


def _walk(node: Any) -> Iterator[dict[str, Any]]:
    if isinstance(node, dict):
        yield node
        for value in node.values():
            yield from _walk(value)
    elif isinstance(node, list):
        for item in node:
            yield from _walk(item)


def words_and_text(response: dict[str, Any]) -> tuple[list[dict[str, Any]], str]:
    """The timed words and the plain transcript in an interaction response."""
    words, texts = [], []
    for node in _walk(response.get("steps") or response.get("outputs") or response):
        if node.get("type") == "word_info":
            start, end = (
                _seconds(node.get("start_offset")),
                _seconds(node.get("end_offset")),
            )
            text = str(node.get("text") or "").strip()
            if text and start is not None:
                words.append(
                    {"text": text, "start": start, "end": end if end else start}
                )
        elif node.get("type") == "text" and isinstance(node.get("text"), str):
            texts.append(node["text"])
    return words, " ".join(t.strip() for t in texts if t.strip())


def words_to_segments(words: list[dict[str, Any]], offset: float) -> list[Segment]:
    """Put timed words back into lines: a new line after a sentence ends,
    after a pause, or when a line gets long."""
    out: list[Segment] = []
    line: list[dict[str, Any]] = []

    def flush() -> None:
        if not line:
            return
        text = " ".join(w["text"] for w in line)
        text = re.sub(r"\s+([,.!?;:%)])", r"\1", text).strip()
        if re.search(r"\w", text) and not is_hallucination(text):
            out.append(
                Segment(
                    round(offset + line[0]["start"], 2),
                    round(offset + max(line[-1]["end"], line[-1]["start"]), 2),
                    text,
                    guess_language(text),
                )
            )
        line.clear()

    for i, word in enumerate(words):
        if line and (
            word["start"] - line[-1]["end"] >= LINE_PAUSE
            or word["start"] - line[0]["start"] >= LINE_MAX_SECONDS
        ):
            flush()
        line.append(word)
        nxt = words[i + 1] if i + 1 < len(words) else None
        ends_sentence = re.search(r"[.!?]$", word["text"]) is not None
        if ends_sentence and (
            nxt is None or nxt["text"][:1].isupper() or not nxt["text"][:1].isalpha()
        ):
            flush()
    flush()
    return out


def write_flac(audio: np.ndarray, path: Path) -> None:
    pcm = (np.clip(audio, -1.0, 1.0) * 32767).astype("<i2").tobytes()
    cmd = [
        "ffmpeg", "-nostdin", "-y", "-loglevel", "error",
        "-f", "s16le", "-ac", "1", "-ar", str(SAMPLE_RATE), "-i", "-",
        "-c:a", "flac", str(path),
    ]  # fmt: skip
    try:
        subprocess.run(cmd, input=pcm, capture_output=True, check=True)
    except FileNotFoundError as exc:
        raise RuntimeError("ffmpeg is not installed") from exc


def _client(api_key: str) -> Any:
    try:
        from google import genai
    except ImportError as exc:  # pragma: no cover - installed with the app
        raise GeminiError(
            "The Gemini library is missing. Run Start Notetaker again to install it."
        ) from exc
    # the transcribe model is only on the v1beta endpoints (the SDK uses v1)
    return genai.Client(api_key=api_key, http_options={"api_version": "v1beta"})


def _friendly(exc: Exception) -> GeminiError:
    text = str(exc)
    code = getattr(exc, "status_code", None) or getattr(exc, "code", None)
    if code in (401, 403) or "API key" in text or "API_KEY" in text:
        return GeminiError("Gemini did not accept the key. Check it under Settings.")
    if code == 429 or "RESOURCE_EXHAUSTED" in text or "quota" in text.lower():
        return GeminiError(
            "Gemini's usage limit was reached. Try again later or check your plan."
        )
    return GeminiError(f"Gemini could not transcribe the recording: {text[:300]}")


def _transcribe_piece(client: Any, path: Path) -> dict[str, Any]:
    uploaded = client.files.upload(file=str(path), config={"mime_type": "audio/flac"})
    try:
        for _ in range(60):  # audio is usually ready at once
            state = str(getattr(uploaded, "state", "") or "")
            if "PROCESSING" not in state.upper():
                break
            time.sleep(2)
            uploaded = client.files.get(name=uploaded.name)
        if "FAILED" in str(getattr(uploaded, "state", "")).upper():
            raise GeminiError("Gemini could not read the uploaded audio.")
        interaction = client.interactions.create(
            model=MODEL,
            input=[{"type": "audio", "uri": uploaded.uri, "mime_type": "audio/flac"}],
            generation_config={
                "transcription_config": {
                    "mode": {"type": "verbatim"},
                    "timestamp_granularities": ["word"],
                    "language_codes": LANGUAGES,
                }
            },
        )
    finally:
        # if this fails, Google deletes the file by itself after 48 hours
        with contextlib.suppress(Exception):
            client.files.delete(name=uploaded.name)
    if hasattr(interaction, "model_dump"):
        return dict(interaction.model_dump(mode="json"))
    return dict(interaction)


def transcribe_gemini(
    path: str, api_key: str, progress: ProgressFn | None = None
) -> list[Segment]:
    if not api_key:
        raise GeminiError("The Gemini key is not set up yet. Add it under Settings.")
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
    pieces = plan_pieces(ranges)
    client = _client(api_key)
    segments: list[Segment] = []
    with tempfile.TemporaryDirectory(prefix="notetaker-") as tmp:
        for i, (s, e) in enumerate(pieces):
            if progress:
                progress(
                    0.05 + 0.95 * i / len(pieces),
                    f"Sending to Gemini… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to Gemini…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)
            try:
                response = _transcribe_piece(client, piece)
            except GeminiError:
                raise
            except Exception as exc:
                raise _friendly(exc) from exc
            finally:
                piece.unlink(missing_ok=True)
            offset = s / SAMPLE_RATE
            words, text = words_and_text(response)
            if words:
                segments.extend(words_to_segments(words, offset))
            elif text.strip() and not is_hallucination(text):
                # no word times came back: keep the text for the whole piece
                whole = Segment(
                    round(offset, 2),
                    round(e / SAMPLE_RATE, 2),
                    text.strip(),
                    guess_language(text),
                )
                segments.extend(split_sentences(whole))
    if progress:
        progress(1.0, "Transcription finished")
    return segments
