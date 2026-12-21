from __future__ import annotations

import io
import urllib.error
from email.message import Message
from pathlib import Path
from typing import Any

import numpy as np
import pytest

from notetaker import groq, pipeline, store
from notetaker.transcribe import SAMPLE_RATE


def _response(words: list[tuple[str, float, float]]) -> dict[str, Any]:
    return {
        "text": " ".join(w for w, _, _ in words),
        "words": [{"word": f" {w}", "start": s, "end": e} for w, s, e in words],
    }


def test_form_asks_for_indonesian_words_and_terms() -> None:
    fields = groq.form_fields(["RUPTL", " ", "PLTU  Batam", "RUPTL"])
    assert ("model", "whisper-large-v3") in fields
    assert ("language", "id") in fields
    assert ("response_format", "verbose_json") in fields
    assert ("timestamp_granularities[]", "word") in fields
    assert ("prompt", "RUPTL, PLTU Batam") in fields
    assert not any(k == "prompt" for k, _ in groq.form_fields([]))
    assert len(groq.prompt([f"Term{i}" for i in range(500)])) <= groq.PROMPT_CHARS


def test_words() -> None:
    words = groq.words_of(_response([("Halo,", 0.1, 0.4), ("semua.", 0.4, 0.9)]))
    assert [w["text"] for w in words] == ["Halo,", "semua."]
    assert groq.words_of({}) == []


def test_pieces_and_offsets(monkeypatch: pytest.MonkeyPatch) -> None:
    tone = np.sin(np.arange(3 * SAMPLE_RATE) * 0.05).astype(np.float32) * 0.3
    audio = np.concatenate([tone, np.zeros(SAMPLE_RATE, np.float32), tone])
    monkeypatch.setattr(groq, "load_audio", lambda p: audio)
    monkeypatch.setattr(groq, "write_flac", lambda a, p: p.write_bytes(b"f"))
    monkeypatch.setattr(groq, "PIECE_SECONDS", 3.5)
    calls: list[list[str]] = []

    def fake_send(f: Path, key: str, glossary: list[str]) -> dict[str, Any]:
        calls.append(glossary)
        return _response([("Halo", 0.2, 0.5), ("RUPTL.", 0.5, 1.0)])

    monkeypatch.setattr(groq, "_send", fake_send)
    segs = groq.transcribe_groq("x.wav", "k", ["RUPTL"])
    assert len(calls) == 2
    assert [s.text for s in segs] == ["Halo RUPTL.", "Halo RUPTL."]
    assert segs[1].start > 3.0 and segs[0].speaker == ""
    with pytest.raises(groq.GroqError, match="not set up"):
        groq.transcribe_groq("x.wav", "")


def test_waits_for_the_hourly_limit() -> None:
    tries = iter([groq.RateLimited(120), groq.RateLimited(30), {"words": []}])

    def send() -> dict[str, Any]:
        r = next(tries)
        if isinstance(r, Exception):
            raise r
        return r

    said: list[str] = []
    slept: list[float] = []
    assert groq.send_waiting(send, said.append, slept.append) == {"words": []}
    assert slept == [120, 30] and "waiting 2 min" in said[0]

    def always() -> dict[str, Any]:
        raise groq.RateLimited(40 * 60)

    with pytest.raises(groq.RateLimited):
        groq.send_waiting(always, said.append, slept.append)


@pytest.mark.parametrize(
    ("code", "retry", "kind", "message"),
    [
        (401, None, groq.GroqError, "did not accept the key"),
        (429, "75", groq.RateLimited, "free limit"),
        (500, None, groq.GroqError, "error 500"),
    ],
)
def test_friendly_errors(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    code: int,
    retry: str | None,
    kind: type[Exception],
    message: str,
) -> None:
    def refuse(request: Any, timeout: float) -> Any:
        assert request.headers["Authorization"] == "Bearer bad"
        headers = Message()
        if retry:
            headers["retry-after"] = retry
        raise urllib.error.HTTPError(
            request.full_url, code, "no", headers, io.BytesIO(b"{}")
        )

    monkeypatch.setattr(groq.urllib.request, "urlopen", refuse)
    f = tmp_path / "a.flac"
    f.write_bytes(b"x")
    with pytest.raises(kind, match=message) as info:
        groq._send(f, "bad", [])
    if retry:
        assert isinstance(info.value, groq.RateLimited) and info.value.wait == 75


def test_chosen_in_settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("GROQ_API_KEY", raising=False)
    st = TestClient(app).put("/api/settings/groq-key", json={"key": " gsk "}).json()
    assert st["has_groq_key"] is True and st["transcriber"] == "groq"
    assert store.read_groq_key() == "gsk"

    updates: dict[str, Any] = {}
    monkeypatch.setattr(store, "update_meta", lambda mid, **kw: updates.update(kw))
    monkeypatch.setattr(pipeline, "transcribe_groq", lambda *a, **k: [])
    pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert updates["transcribed_with"] == "groq"
