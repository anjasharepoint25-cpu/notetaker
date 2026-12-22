"""Speech-to-text with AssemblyAI (optional, needs a key).

New AssemblyAI accounts get free credit. The recording is uploaded in one
piece (from the first to the last speech), transcribed in Indonesian with
Names & terms as key terms, and AssemblyAI tells the voices apart itself, so
its speakers are used instead of the ones found on this computer.
"""

from __future__ import annotations

import json
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Any

import numpy as np

from .elevenlabs import to_segments
from .gemini import plan_pieces, write_flac
from .transcribe import SAMPLE_RATE, ProgressFn, Segment, load_audio, split_points

BASE = "https://api.assemblyai.com/v2"
# AssemblyAI's newest model, and Universal-2 for languages it doesn't have.
MODELS = ["assemblyai-stt-3-7", "universal-2"]
LANGUAGE = "id"  # Indonesian
MAX_TERMS = 100  # Universal-2 takes up to 200
MAX_TERM_CHARS = 50
MAX_TERM_WORDS = 6
PIECE_SECONDS = 10 * 60 * 60  # AssemblyAI takes files of up to 10 hours
POLL_SECONDS = 3.0
MAX_POLL_SECONDS = 3 * 60 * 60
TIMEOUT = 30 * 60


class AssemblyAIError(RuntimeError):
    pass


class _HTTPError(AssemblyAIError):
    def __init__(self, code: int, body: str) -> None:
        super().__init__(body)
        self.code = code
        self.body = body


def key_terms(glossary: list[str]) -> list[str]:
    out: list[str] = []
    for term in glossary:
        t = " ".join(term.split())
        if (
            t
            and len(t) <= MAX_TERM_CHARS
            and len(t.split()) <= MAX_TERM_WORDS
            and t not in out
        ):
            out.append(t)
        if len(out) == MAX_TERMS:
            break
    return out


def request_body(audio_url: str, glossary: list[str]) -> dict[str, Any]:
    body: dict[str, Any] = {
        "audio_url": audio_url,
        "speech_models": MODELS,
        "language_code": LANGUAGE,
        "speaker_labels": True,
        "punctuate": True,
        "format_text": True,
    }
    terms = key_terms(glossary)
    if terms:
        body["keyterms_prompt"] = terms
    return body


def words_of(transcript: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words (seconds), with their speaker ("A"), from a transcript."""
    out = []
    for w in transcript.get("words") or []:
        if not isinstance(w, dict):
            continue
        text = str(w.get("text") or "").strip()
        if text and isinstance(w.get("start"), (int, float)):
            start = float(w["start"]) / 1000
            end = w.get("end")
            out.append(
                {
                    "text": text,
                    "start": start,
                    "end": float(end) / 1000
                    if isinstance(end, (int, float))
                    else start,
                    "speaker": str(w.get("speaker") or ""),
                }
            )
    return out


def _friendly(code: int, body: str) -> AssemblyAIError:
    low = body.lower()
    if code == 402 or "balance" in low or "credit" in low:
        return AssemblyAIError(
            "AssemblyAI's credit has run out. Top it up at assemblyai.com."
        )
    if code in (401, 403):
        return AssemblyAIError(
            "AssemblyAI did not accept the key. Check it under Settings."
        )
    if code == 429:
        return AssemblyAIError(
            "AssemblyAI is busy (too many requests). Try again in a minute."
        )
    return AssemblyAIError(
        f"AssemblyAI could not transcribe the recording (error {code}): {body[:300]}"
    )


class Client:
    def __init__(self, api_key: str) -> None:
        self.api_key = api_key

    def _call(
        self, path: str, data: bytes | None = None, content_type: str = ""
    ) -> dict[str, Any]:
        headers = {"authorization": self.api_key, "User-Agent": "notetaker"}
        if content_type:
            headers["Content-Type"] = content_type
        request = urllib.request.Request(
            f"{BASE}/{path}",
            data=data,
            method="POST" if data is not None else "GET",
            headers=headers,
        )
        try:
            with urllib.request.urlopen(request, timeout=TIMEOUT) as resp:
                return dict(json.loads(resp.read().decode("utf-8")))
        except urllib.error.HTTPError as exc:
            raise _HTTPError(exc.code, exc.read().decode("utf-8", "ignore")) from exc
        except urllib.error.URLError as exc:
            raise AssemblyAIError(f"Could not reach AssemblyAI: {exc.reason}") from exc

    def upload(self, audio: bytes) -> str:
        return str(
            self._call("upload", audio, "application/octet-stream")["upload_url"]
        )

    def submit(self, body: dict[str, Any]) -> str:
        data = json.dumps(body).encode()
        return str(self._call("transcript", data, "application/json")["id"])

    def get(self, transcript_id: str) -> dict[str, Any]:
        return self._call(f"transcript/{transcript_id}")


def run(
    client: Any,
    audio: bytes,
    glossary: list[str],
    sleep: Callable[[float], None] | None = None,
) -> dict[str, Any]:
    """Upload, ask for the transcript and wait for it. If the key terms are
    refused (not every model takes them in every language), ask again
    without them."""
    try:
        url = client.upload(audio)
        body = request_body(url, glossary)
        try:
            tid = client.submit(body)
        except _HTTPError as exc:
            if exc.code != 400 or "keyterm" not in exc.body.lower():
                raise
            body.pop("keyterms_prompt", None)
            tid = client.submit(body)
        waited = 0.0
        while True:
            result = client.get(tid)
            status = result.get("status")
            if status == "completed":
                return dict(result)
            if status == "error":
                raise AssemblyAIError(
                    f"AssemblyAI could not transcribe the recording: "
                    f"{result.get('error') or 'unknown error'}"
                )
            if waited >= MAX_POLL_SECONDS:
                raise AssemblyAIError("AssemblyAI took too long. Try again later.")
            (sleep or time.sleep)(POLL_SECONDS)
            waited += POLL_SECONDS
    except _HTTPError as exc:
        raise _friendly(exc.code, exc.body) from exc


def transcribe_assemblyai(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise AssemblyAIError(
            "The AssemblyAI key is not set up yet. Add it under Settings."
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
    client = Client(api_key)
    segments: list[Segment] = []
    with tempfile.TemporaryDirectory(prefix="notetaker-") as tmp:
        for i, (s, e) in enumerate(pieces):
            if progress:
                progress(
                    0.05 + 0.95 * i / len(pieces),
                    f"Sending to AssemblyAI… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to AssemblyAI…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)
            try:
                data = piece.read_bytes()
            finally:
                piece.unlink(missing_ok=True)
            result = run(client, data, glossary or [])
            segs = to_segments(words_of(result), s / SAMPLE_RATE)
            for seg in segs:  # speakers of different pieces are not the same
                seg.speaker = f"{i}:{seg.speaker}" if seg.speaker else ""
            segments.extend(segs)
    if progress:
        progress(1.0, "Transcription finished")
    return segments
