"""Speech-to-text with Gladia (optional, needs a key).

New Gladia accounts get free credit (about 50 euro, a year to use it). The
recording is uploaded in one piece and transcribed in Indonesian with Names &
terms as custom vocabulary; Gladia tells the voices apart itself, so its
speakers are used instead of the ones found on this computer. On the free
plan Gladia may use the audio to train its models (it can be switched off
under Settings > Data retention on gladia.io).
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

from .elevenlabs import multipart, to_segments
from .gemini import plan_pieces, write_flac
from .transcribe import SAMPLE_RATE, ProgressFn, Segment, load_audio, split_points

BASE = "https://api.gladia.io/v2"
MODEL = "solaria-1"
LANGUAGE = "id"  # Indonesian
MAX_TERMS = 100
MAX_TERM_CHARS = 50
PIECE_SECONDS = 2 * 60 * 60  # stay well inside Gladia's per-file limit
POLL_SECONDS = 3.0
MAX_POLL_SECONDS = 3 * 60 * 60
TIMEOUT = 30 * 60


class GladiaError(RuntimeError):
    pass


class _HTTPError(GladiaError):
    def __init__(self, code: int, body: str) -> None:
        super().__init__(body)
        self.code = code
        self.body = body


def vocabulary(glossary: list[str]) -> list[str]:
    out: list[str] = []
    for term in glossary:
        t = " ".join(term.split())
        if t and len(t) <= MAX_TERM_CHARS and t not in out:
            out.append(t)
        if len(out) == MAX_TERMS:
            break
    return out


def request_body(audio_url: str, glossary: list[str]) -> dict[str, Any]:
    body: dict[str, Any] = {
        "audio_url": audio_url,
        "model": MODEL,
        "language_config": {"languages": [LANGUAGE], "code_switching": False},
        "diarization": True,
    }
    terms = vocabulary(glossary)
    if terms:
        body["custom_vocabulary"] = True
        body["custom_vocabulary_config"] = {"vocabulary": terms}
    return body


def words_of(job: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words, with their speaker, from a finished job."""
    result = job.get("result") or {}
    transcription = result.get("transcription") or {}
    out: list[dict[str, Any]] = []
    for utt in transcription.get("utterances") or []:
        if not isinstance(utt, dict):
            continue
        speaker = utt.get("speaker")
        for w in utt.get("words") or []:
            text = str(w.get("word") or "").strip()
            if text and isinstance(w.get("start"), (int, float)):
                out.append(
                    {
                        "text": text,
                        "start": float(w["start"]),
                        "end": float(w.get("end") or w["start"]),
                        "speaker": "" if speaker is None else str(speaker),
                    }
                )
    out.sort(key=lambda w: w["start"])
    return out


def _friendly(code: int, body: str) -> GladiaError:
    low = body.lower()
    if code == 402 or "credit" in low or "quota" in low or "balance" in low:
        return GladiaError("Gladia's credit has run out. Top it up at gladia.io.")
    if code in (401, 403):
        return GladiaError("Gladia did not accept the key. Check it under Settings.")
    if code == 429:
        return GladiaError("Gladia is busy (too many requests). Try again in a minute.")
    return GladiaError(
        f"Gladia could not transcribe the recording (error {code}): {body[:300]}"
    )


class Client:
    def __init__(self, api_key: str) -> None:
        self.api_key = api_key

    def _call(
        self, path: str, data: bytes | None = None, content_type: str = ""
    ) -> dict[str, Any]:
        headers = {"x-gladia-key": self.api_key, "User-Agent": "notetaker"}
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
            raise GladiaError(f"Could not reach Gladia: {exc.reason}") from exc

    def upload(self, audio: bytes) -> str:
        body, ctype = multipart([], audio, "piece.flac", field="audio")
        return str(self._call("upload", body, ctype)["audio_url"])

    def submit(self, body: dict[str, Any]) -> str:
        data = json.dumps(body).encode()
        return str(self._call("pre-recorded", data, "application/json")["id"])

    def get(self, job_id: str) -> dict[str, Any]:
        return self._call(f"pre-recorded/{job_id}")


def run(
    client: Any,
    audio: bytes,
    glossary: list[str],
    sleep: Callable[[float], None] | None = None,
) -> dict[str, Any]:
    """Upload, start the job and wait for it to finish."""
    try:
        job_id = client.submit(request_body(client.upload(audio), glossary))
        waited = 0.0
        while True:
            job = client.get(job_id)
            status = job.get("status")
            if status == "done":
                return dict(job)
            if status == "error":
                raise _friendly(
                    int(job.get("error_code") or 500), json.dumps(job)[:300]
                )
            if waited >= MAX_POLL_SECONDS:
                raise GladiaError("Gladia took too long. Try again later.")
            (sleep or time.sleep)(POLL_SECONDS)
            waited += POLL_SECONDS
    except _HTTPError as exc:
        raise _friendly(exc.code, exc.body) from exc


def transcribe_gladia(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise GladiaError("The Gladia key is not set up yet. Add it under Settings.")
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
                    f"Sending to Gladia… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to Gladia…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)
            try:
                data = piece.read_bytes()
            finally:
                piece.unlink(missing_ok=True)
            segs = to_segments(
                words_of(run(client, data, glossary or [])), s / SAMPLE_RATE
            )
            for seg in segs:  # speakers of different pieces are not the same
                seg.speaker = f"{i}:{seg.speaker}" if seg.speaker else ""
            segments.extend(segs)
    if progress:
        progress(1.0, "Transcription finished")
    return segments
