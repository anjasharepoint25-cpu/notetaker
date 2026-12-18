from __future__ import annotations

import io
import json
import urllib.error
import urllib.parse
from pathlib import Path
from typing import Any

import numpy as np
import pytest

from notetaker import deepgram, gemini, pipeline, store
from notetaker.transcribe import SAMPLE_RATE, Segment


def _response(words: list[tuple[str, float, float]]) -> dict[str, Any]:
    return {
        "results": {
            "channels": [
                {
                    "alternatives": [
                        {
                            "words": [
                                {
                                    "word": w.lower(),
                                    "punctuated_word": w,
                                    "start": s,
                                    "end": e,
                                }
                                for w, s, e in words
                            ]
                        }
                    ]
                }
            ]
        }
    }


def test_query_asks_for_indonesian_and_english_with_terms() -> None:
    q = urllib.parse.parse_qs(deepgram.query(["RUPTL", "PLTU Batam", " "]))
    assert q["model"] == ["nova-3"] and q["language"] == ["id"]
    assert q["keyterm"] == ["RUPTL", "PLTU Batam"]


def test_words_of_reads_punctuated_words() -> None:
    words = deepgram.words_of(_response([("Halo,", 0.1, 0.4), ("semua.", 0.4, 0.9)]))
    assert words == [
        {"text": "Halo,", "start": 0.1, "end": 0.4},
        {"text": "semua.", "start": 0.4, "end": 0.9},
    ]
    assert deepgram.words_of({}) == []


def test_transcribe_deepgram_sends_each_piece(monkeypatch: pytest.MonkeyPatch) -> None:
    sr = SAMPLE_RATE
    tone = (np.sin(np.arange(3 * sr) * 0.05) * 0.3).astype(np.float32)
    audio = np.concatenate([tone, np.zeros(sr, np.float32), tone])
    monkeypatch.setattr(deepgram, "load_audio", lambda path: audio)
    monkeypatch.setattr(gemini, "PIECE_SECONDS", 3.5)
    monkeypatch.setattr(deepgram, "write_flac", lambda a, p: p.write_bytes(b"fLaC"))
    sent: list[str] = []

    def fake_urlopen(request: Any, timeout: float) -> Any:
        sent.append(request.full_url)
        assert request.headers["Authorization"] == "Token key"
        body = json.dumps(_response([("Halo", 0.2, 0.5), ("RUPTLENG.", 0.5, 1.0)]))
        return io.BytesIO(body.encode())

    monkeypatch.setattr(deepgram.urllib.request, "urlopen", fake_urlopen)
    segs = deepgram.transcribe_deepgram("x.wav", "key", ["RUPTL"])
    assert len(sent) == 2 and all("keyterm=RUPTL" in u for u in sent)
    assert [s.text for s in segs] == ["Halo RUPTL.", "Halo RUPTL."]
    assert segs[0].start == 0.2 and segs[1].start > 3.0


def test_acronyms_with_extra_letters_are_set_back() -> None:
    cases = {
        "RUPTLENG": "RUPTL",
        "RUPTLENG,": "RUPTL,",
        "PLTGU": "PLTGU",  # a term of its own, not PLTG + U
        "PLTGUX": "PLTGU",
        "PLNNYA": "PLN-nya",
        "COD.": "COD.",
        "RUPTLNYAX": "RUPTLNYAX",  # 4 letters more: left alone
        "Rupiah": "Rupiah",
        "OK": "OK",
        "PLN-nya": "PLN-nya",
        "MOU": "MOU",
    }
    words = [{"text": t, "start": 0.0, "end": 0.1} for t in cases]
    glossary = ["RUPTL", "PLTG", "PLTGU", "PLN", "COD", "MoM", "OK", "PLTU Batam"]
    deepgram.snap_acronyms(words, glossary)
    assert [w["text"] for w in words] == list(cases.values())


def test_deepgram_errors_are_plain(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    def refuse(request: Any, timeout: float) -> Any:
        raise urllib.error.HTTPError(request.full_url, 401, "no", {}, io.BytesIO(b"{}"))  # type: ignore[arg-type]

    monkeypatch.setattr(deepgram.urllib.request, "urlopen", refuse)
    f = tmp_path / "a.flac"
    f.write_bytes(b"x")
    with pytest.raises(deepgram.DeepgramError, match="did not accept the key"):
        deepgram._send(f, "bad", [])


def test_deepgram_takes_over_when_gemini_fails(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    for var in ("GEMINI_API_KEY", "DEEPGRAM_API_KEY"):
        monkeypatch.delenv(var, raising=False)
    updates: dict[str, Any] = {}
    monkeypatch.setattr(store, "update_meta", lambda mid, **kw: updates.update(kw))

    def gemini_fails(*a: Any, **k: Any) -> list[Segment]:
        raise gemini.GeminiError("Gemini's usage limit was reached.")

    monkeypatch.setattr(pipeline, "transcribe_gemini", gemini_fails)
    monkeypatch.setattr(
        pipeline, "transcribe_deepgram", lambda *a, **k: [Segment(0, 1, "Halo", "id")]
    )
    store.write_transcriber("gemini")

    # no Deepgram key: Gemini's problem is shown
    with pytest.raises(gemini.GeminiError):
        pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)

    store.write_deepgram_key("dg-key")
    segs = pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert [s.text for s in segs] == ["Halo"]
    assert updates["transcribed_with"] == "deepgram"
    assert "usage limit" in updates["gemini_problem"]


def test_deepgram_key_setting(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("DEEPGRAM_API_KEY", raising=False)
    client = TestClient(app)
    st = client.put("/api/settings/deepgram-key", json={"key": " dg "}).json()
    assert st["has_deepgram_key"] is True and st["transcriber"] == "deepgram"
    client.put("/api/settings/transcriber", json={"transcriber": "gemini"})
    st = client.put("/api/settings/deepgram-key", json={"key": "dg2"}).json()
    assert st["transcriber"] == "gemini"  # saving the backup key keeps Gemini chosen
    assert store.read_deepgram_key() == "dg2"
