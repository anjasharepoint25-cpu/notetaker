"""Speech-to-text with Speechmatics (optional, needs a key).

New Speechmatics accounts get free credit (100 dollars, no card needed, a
year to use it). The recording is uploaded in one piece and transcribed in
Indonesian with Names & terms as extra vocabulary; Speechmatics tells the
voices apart itself, so its speakers are used instead of the ones found on
this computer.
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

BASE = "https://eu1.asr.api.speechmatics.com/v2"
LANGUAGE = "id"  # Indonesian
OPERATING_POINT = "enhanced"  # the more accurate of the two classic models
MAX_TERMS = 100
MAX_TERM_CHARS = 50
PIECE_SECONDS = 2 * 60 * 60
POLL_SECONDS = 3.0
MAX_POLL_SECONDS = 3 * 60 * 60
TIMEOUT = 30 * 60


class SpeechmaticsError(RuntimeError):
    pass


class _HTTPError(SpeechmaticsError):
    def __init__(self, code: int, body: str) -> None:
        super().__init__(body)
        self.code = code
        self.body = body


def config(glossary: list[str]) -> dict[str, Any]:
    terms: list[str] = []
    for term in glossary:
        t = " ".join(term.split())
        if t and len(t) <= MAX_TERM_CHARS and t not in terms:
            terms.append(t)
        if len(terms) == MAX_TERMS:
            break
    tc: dict[str, Any] = {
        "language": LANGUAGE,
        "operating_point": OPERATING_POINT,
        "diarization": "speaker",
    }
    if terms:
        tc["additional_vocab"] = [{"content": t} for t in terms]
    return {"type": "transcription", "transcription_config": tc}


def words_of(transcript: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words, with their speaker ("S1"), from a json-v2 transcript.
    Punctuation is stuck to the word before it."""
    out: list[dict[str, Any]] = []
    for r in transcript.get("results") or []:
        if not isinstance(r, dict):
            continue
        alt = (r.get("alternatives") or [{}])[0]
        text = str(alt.get("content") or "").strip()
        if not text or not isinstance(r.get("start_time"), (int, float)):
            continue
        if r.get("type") == "punctuation" and out and r.get("attaches_to") != "next":
            out[-1]["text"] += text
            continue
        speaker = str(alt.get("speaker") or "")
        out.append(
            {
                "text": text,
                "start": float(r["start_time"]),
                "end": float(r.get("end_time") or r["start_time"]),
                "speaker": "" if speaker == "UU" else speaker,
            }
        )
    return out


def _friendly(code: int, body: str) -> SpeechmaticsError:
    low = body.lower()
    if code == 402 or "credit" in low or "balance" in low or "quota" in low:
        return SpeechmaticsError(
            "Speechmatics' credit has run out. Top it up at speechmatics.com."
        )
    if code in (401, 403):
        return SpeechmaticsError(
            "Speechmatics did not accept the key. Check it under Settings."
        )
    if code == 429:
        return SpeechmaticsError(
            "Speechmatics is busy (too many requests). Try again in a minute."
        )
    return SpeechmaticsError(
        f"Speechmatics could not transcribe the recording (error {code}): {body[:300]}"
    )


class Client:
    def __init__(self, api_key: str) -> None:
        self.api_key = api_key

    def _call(
        self, path: str, data: bytes | None = None, content_type: str = ""
    ) -> dict[str, Any]:
        headers = {"Authorization": f"Bearer {self.api_key}", "User-Agent": "notetaker"}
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
            raise SpeechmaticsError(
                f"Could not reach Speechmatics: {exc.reason}"
            ) from exc

    def submit(self, audio: bytes, cfg: dict[str, Any]) -> str:
        body, ctype = multipart(
            [("config", json.dumps(cfg))], audio, "piece.flac", field="data_file"
        )
        return str(self._call("jobs", body, ctype)["id"])

    def status(self, job_id: str) -> dict[str, Any]:
        return dict(self._call(f"jobs/{job_id}").get("job") or {})

    def transcript(self, job_id: str) -> dict[str, Any]:
        return self._call(f"jobs/{job_id}/transcript?format=json-v2")


def run(
    client: Any,
    audio: bytes,
    glossary: list[str],
    sleep: Callable[[float], None] | None = None,
) -> dict[str, Any]:
    """Send the audio, wait for the job and fetch the transcript."""
    try:
        job_id = client.submit(audio, config(glossary))
        waited = 0.0
        while True:
            job = client.status(job_id)
            status = job.get("status")
            if status == "done":
                return dict(client.transcript(job_id))
            if status in ("rejected", "deleted", "expired"):
                why = json.dumps(job.get("errors") or status)[:300]
                raise _friendly(400, why)
            if waited >= MAX_POLL_SECONDS:
                raise SpeechmaticsError("Speechmatics took too long. Try again later.")
            (sleep or time.sleep)(POLL_SECONDS)
            waited += POLL_SECONDS
    except _HTTPError as exc:
        raise _friendly(exc.code, exc.body) from exc


def transcribe_speechmatics(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise SpeechmaticsError(
            "The Speechmatics key is not set up yet. Add it under Settings."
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
                    f"Sending to Speechmatics… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to Speechmatics…",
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
