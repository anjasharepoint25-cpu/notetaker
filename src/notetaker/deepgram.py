"""Speech-to-text with Deepgram Nova-3 (optional, needs a key).

Used when chosen under Settings, or as a backup when Gemini fails (for
example when its free limit is reached). New Deepgram accounts get free
credit. The recording is sent in pieces of at most 25 minutes, in Deepgram's
Indonesian mode (English words in between still come through); Names & terms
go along as key terms. Telling voices apart still happens on this computer.
"""

from __future__ import annotations

import json
import re
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

import numpy as np

from .gemini import plan_pieces, words_to_segments, write_flac
from .transcribe import SAMPLE_RATE, ProgressFn, Segment, load_audio, split_points

URL = "https://api.deepgram.com/v1/listen"
MAX_TERMS = 50  # Deepgram advises the 20-50 most important terms
MAX_EXTRA = 3  # letters Deepgram may tack onto an acronym ("RUPTLENG")
_CAPS_WORD = re.compile(r"^([A-Z]+)(\W*)$")
TIMEOUT = 30 * 60


class DeepgramError(RuntimeError):
    pass


def query(glossary: list[str]) -> str:
    params: list[tuple[str, str]] = [
        ("model", "nova-3"),
        # Indonesian, not the mixed-language mode: on real meetings it splits
        # sentences properly and hears Indonesian better, and still writes
        # the English words people drop in ("restart", "start server").
        ("language", "id"),
        ("smart_format", "true"),
        ("punctuate", "true"),
    ]
    terms = [t.strip() for t in glossary if t.strip()][:MAX_TERMS]
    params += [("keyterm", t) for t in terms]
    return urllib.parse.urlencode(params)


def words_of(response: dict[str, Any]) -> list[dict[str, Any]]:
    """Timed words from a Deepgram /listen response."""
    try:
        alt = response["results"]["channels"][0]["alternatives"][0]
    except (KeyError, IndexError, TypeError):
        return []
    out = []
    for w in alt.get("words") or []:
        text = str(w.get("punctuated_word") or w.get("word") or "").strip()
        if text and isinstance(w.get("start"), (int, float)):
            out.append(
                {
                    "text": text,
                    "start": float(w["start"]),
                    "end": float(w.get("end") or w["start"]),
                }
            )
    return out


def snap_acronyms(words: list[dict[str, Any]], glossary: list[str]) -> None:
    """Cut letters Deepgram's Indonesian mode tacks onto ALL-CAPS terms.

    With key terms it sometimes runs the term into the next sound, so "RUPTL"
    comes back as "RUPTLENG". A word in capitals that starts with an ALL-CAPS
    term of 3+ letters and has at most 3 letters more is set back to the term.
    Terms that are in the list as they are ("PLTGU" next to "PLTG") stay, and
    an added "NYA" is written the Indonesian way ("PLN-nya").
    """
    caps = {t.strip() for t in glossary if t.strip().isalpha() and t.strip().isupper()}
    prefixes = sorted((t for t in caps if len(t) >= 3), key=len, reverse=True)
    for w in words:
        m = _CAPS_WORD.match(w["text"])
        if not m or m.group(1) in caps:
            continue
        core, tail = m.groups()
        for term in prefixes:
            if core.startswith(term) and len(core) - len(term) <= MAX_EXTRA:
                extra = core[len(term) :]
                w["text"] = term + ("-nya" if extra == "NYA" else "") + tail
                break


def _friendly(code: int, body: str) -> DeepgramError:
    if code in (401, 403):
        return DeepgramError(
            "Deepgram did not accept the key. Check it under Settings."
        )
    if code == 402 or "INSUFFICIENT" in body.upper():
        return DeepgramError(
            "Deepgram's credit has run out. Top it up at console.deepgram.com."
        )
    if code == 429:
        return DeepgramError(
            "Deepgram is busy (too many requests). Try again in a minute."
        )
    return DeepgramError(
        f"Deepgram could not transcribe the recording (error {code}): {body[:300]}"
    )


def _send(audio_file: Path, api_key: str, glossary: list[str]) -> dict[str, Any]:
    request = urllib.request.Request(
        f"{URL}?{query(glossary)}",
        data=audio_file.read_bytes(),
        method="POST",
        headers={"Authorization": f"Token {api_key}", "Content-Type": "audio/flac"},
    )
    try:
        with urllib.request.urlopen(request, timeout=TIMEOUT) as resp:
            return dict(json.loads(resp.read().decode("utf-8")))
    except urllib.error.HTTPError as exc:
        raise _friendly(exc.code, exc.read().decode("utf-8", "ignore")) from exc
    except urllib.error.URLError as exc:
        raise DeepgramError(f"Could not reach Deepgram: {exc.reason}") from exc


def transcribe_deepgram(
    path: str,
    api_key: str,
    glossary: list[str] | None = None,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    if not api_key:
        raise DeepgramError(
            "The Deepgram key is not set up yet. Add it under Settings."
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
    pieces = plan_pieces(ranges)
    segments: list[Segment] = []
    with tempfile.TemporaryDirectory(prefix="notetaker-") as tmp:
        for i, (s, e) in enumerate(pieces):
            if progress:
                progress(
                    0.05 + 0.95 * i / len(pieces),
                    f"Sending to Deepgram… {i + 1} of {len(pieces)}"
                    if len(pieces) > 1
                    else "Sending to Deepgram…",
                )
            piece = Path(tmp) / f"piece{i}.flac"
            write_flac(audio[s:e], piece)
            try:
                response = _send(piece, api_key, glossary or [])
            finally:
                piece.unlink(missing_ok=True)
            words = words_of(response)
            snap_acronyms(words, glossary or [])
            segments.extend(words_to_segments(words, s / SAMPLE_RATE))
    if progress:
        progress(1.0, "Transcription finished")
    return segments
