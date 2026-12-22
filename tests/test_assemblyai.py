from __future__ import annotations

from pathlib import Path
from typing import Any

import numpy as np
import pytest

from notetaker import assemblyai, pipeline, store
from notetaker.transcribe import SAMPLE_RATE


def _transcript(words: list[tuple[str, int, int, str]]) -> dict[str, Any]:
    return {
        "status": "completed",
        "words": [
            {"text": w, "start": s, "end": e, "speaker": spk, "confidence": 0.9}
            for w, s, e, spk in words
        ],
    }


class FakeClient:
    def __init__(self, refuse_terms: bool = False) -> None:
        self.refuse_terms = refuse_terms
        self.bodies: list[dict[str, Any]] = []
        self.polls = 0

    def upload(self, audio: bytes) -> str:
        assert audio == b"AUDIO"
        return "https://cdn/u1"

    def submit(self, body: dict[str, Any]) -> str:
        self.bodies.append(dict(body))
        if self.refuse_terms and "keyterms_prompt" in body:
            raise assemblyai._HTTPError(
                400, '{"error":"keyterms_prompt not supported"}'
            )
        return "t1"

    def get(self, tid: str) -> dict[str, Any]:
        self.polls += 1
        if self.polls < 3:
            return {"status": "processing"}
        return _transcript(
            [
                ("Halo,", 100, 400, "A"),
                ("semua.", 400, 900, "A"),
                ("Iya", 1000, 1200, "B"),
                ("pak.", 1200, 1500, "B"),
            ]
        )


def test_request_asks_for_indonesian_speakers_and_terms() -> None:
    body = assemblyai.request_body(
        "u", ["RUPTL", " ", "PLTU  Batam", "RUPTL", "a b c d e f g", "x" * 51]
    )
    assert body["language_code"] == "id"
    assert body["speaker_labels"] is True
    assert body["speech_models"][-1] == "universal-2"
    assert body["keyterms_prompt"] == ["RUPTL", "PLTU Batam"]
    assert "keyterms_prompt" not in assemblyai.request_body("u", [])


def test_waits_and_reads_words_in_seconds() -> None:
    client = FakeClient()
    slept: list[float] = []
    result = assemblyai.run(client, b"AUDIO", ["PLN"], slept.append)
    assert client.polls == 3 and len(slept) == 2
    words = assemblyai.words_of(result)
    assert words[0] == {"text": "Halo,", "start": 0.1, "end": 0.4, "speaker": "A"}
    segs = assemblyai.to_segments(words, 0.0)
    assert [(s.text, s.speaker) for s in segs] == [
        ("Halo, semua.", "A"),
        ("Iya pak.", "B"),
    ]


def test_asks_again_without_refused_terms() -> None:
    client = FakeClient(refuse_terms=True)
    assemblyai.run(client, b"AUDIO", ["PLN"], lambda s: None)
    assert "keyterms_prompt" in client.bodies[0]
    assert "keyterms_prompt" not in client.bodies[1]


def test_errors() -> None:
    class Failing(FakeClient):
        def get(self, tid: str) -> dict[str, Any]:
            return {"status": "error", "error": "Audio file is empty"}

    with pytest.raises(assemblyai.AssemblyAIError, match="Audio file is empty"):
        assemblyai.run(Failing(), b"AUDIO", [], lambda s: None)

    class BadKey(FakeClient):
        def upload(self, audio: bytes) -> str:
            raise assemblyai._HTTPError(401, '{"error":"Invalid API key"}')

    with pytest.raises(assemblyai.AssemblyAIError, match="did not accept the key"):
        assemblyai.run(BadKey(), b"AUDIO", [], lambda s: None)
    msg = str(assemblyai._friendly(400, "Your account balance is negative"))
    assert "credit has run out" in msg


def test_whole_recording(monkeypatch: pytest.MonkeyPatch) -> None:
    tone = np.sin(np.arange(3 * SAMPLE_RATE) * 0.05).astype(np.float32) * 0.3
    audio = np.concatenate([tone, np.zeros(SAMPLE_RATE, np.float32), tone])
    monkeypatch.setattr(assemblyai, "load_audio", lambda p: audio)
    monkeypatch.setattr(
        assemblyai, "write_flac", lambda a, p: Path(p).write_bytes(b"AUDIO")
    )
    fake = FakeClient()
    monkeypatch.setattr(assemblyai, "Client", lambda key: fake)
    monkeypatch.setattr(assemblyai.time, "sleep", lambda s: None)
    segs = assemblyai.transcribe_assemblyai("x.wav", "k", ["RUPTL"])
    assert len(fake.bodies) == 1
    assert [s.speaker for s in segs] == ["0:A", "0:B"]
    with pytest.raises(assemblyai.AssemblyAIError, match="not set up"):
        assemblyai.transcribe_assemblyai("x.wav", "")


def test_chosen_in_settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("ASSEMBLYAI_API_KEY", raising=False)
    client = TestClient(app)
    st = client.put("/api/settings/assemblyai-key", json={"key": " aai "}).json()
    assert st["has_assemblyai_key"] is True and st["transcriber"] == "assemblyai"
    assert store.read_assemblyai_key() == "aai"

    updates: dict[str, Any] = {}
    monkeypatch.setattr(store, "update_meta", lambda mid, **kw: updates.update(kw))
    monkeypatch.setattr(pipeline, "transcribe_assemblyai", lambda *a, **k: [])
    pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert updates["transcribed_with"] == "assemblyai"
