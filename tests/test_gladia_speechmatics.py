from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import numpy as np
import pytest

from notetaker import gladia, pipeline, speechmatics, store
from notetaker.transcribe import SAMPLE_RATE

GLOSSARY = ["RUPTL", " ", "PLTU  Batam", "RUPTL", "x" * 51]


def _audio(monkeypatch: pytest.MonkeyPatch, module: Any) -> None:
    tone = np.sin(np.arange(3 * SAMPLE_RATE) * 0.05).astype(np.float32) * 0.3
    audio = np.concatenate([tone, np.zeros(SAMPLE_RATE, np.float32), tone])
    monkeypatch.setattr(module, "load_audio", lambda p: audio)
    monkeypatch.setattr(module, "write_flac", lambda a, p: Path(p).write_bytes(b"AU"))


# --- Gladia ---------------------------------------------------------------

GLADIA_DONE = {
    "status": "done",
    "result": {
        "transcription": {
            "utterances": [
                {
                    "speaker": 1,
                    "start": 1.0,
                    "end": 1.5,
                    "words": [
                        {"word": " Iya", "start": 1.0, "end": 1.2},
                        {"word": " pak.", "start": 1.2, "end": 1.5},
                    ],
                },
                {
                    "speaker": 0,
                    "start": 0.1,
                    "end": 0.9,
                    "words": [
                        {"word": "Halo,", "start": 0.1, "end": 0.4},
                        {"word": " semua.", "start": 0.4, "end": 0.9},
                    ],
                },
            ]
        }
    },
}


class FakeGladia:
    def __init__(self) -> None:
        self.bodies: list[dict[str, Any]] = []
        self.polls = 0

    def upload(self, audio: bytes) -> str:
        assert audio == b"AU"
        return "https://gladia/u1"

    def submit(self, body: dict[str, Any]) -> str:
        self.bodies.append(body)
        return "j1"

    def get(self, job_id: str) -> dict[str, Any]:
        self.polls += 1
        return GLADIA_DONE if self.polls > 1 else {"status": "processing"}


def test_gladia_request() -> None:
    body = gladia.request_body("u", GLOSSARY)
    assert body["language_config"]["languages"] == ["id"]
    assert body["diarization"] is True
    assert body["custom_vocabulary_config"]["vocabulary"] == ["RUPTL", "PLTU Batam"]
    assert "custom_vocabulary" not in gladia.request_body("u", [])


def test_gladia_transcribes_with_speakers(monkeypatch: pytest.MonkeyPatch) -> None:
    _audio(monkeypatch, gladia)
    fake = FakeGladia()
    monkeypatch.setattr(gladia, "Client", lambda key: fake)
    monkeypatch.setattr(gladia.time, "sleep", lambda s: None)
    segs = gladia.transcribe_gladia("x.wav", "k", ["PLN"])
    assert [(s.text, s.speaker) for s in segs] == [
        ("Halo, semua.", "0:0"),
        ("Iya pak.", "0:1"),
    ]
    with pytest.raises(gladia.GladiaError, match="not set up"):
        gladia.transcribe_gladia("x.wav", "")


def test_gladia_errors() -> None:
    class Failing(FakeGladia):
        def get(self, job_id: str) -> dict[str, Any]:
            return {"status": "error", "error_code": 401}

    with pytest.raises(gladia.GladiaError, match="did not accept the key"):
        gladia.run(Failing(), b"AU", [], lambda s: None)
    assert "credit has run out" in str(gladia._friendly(400, "Not enough credits"))


# --- Speechmatics ---------------------------------------------------------

SM_TRANSCRIPT = {
    "results": [
        {
            "type": "word",
            "start_time": 0.1,
            "end_time": 0.4,
            "alternatives": [{"content": "Halo", "speaker": "S1"}],
        },
        {
            "type": "punctuation",
            "start_time": 0.4,
            "end_time": 0.4,
            "attaches_to": "previous",
            "alternatives": [{"content": ",", "speaker": "S1"}],
        },
        {
            "type": "word",
            "start_time": 0.4,
            "end_time": 0.9,
            "alternatives": [{"content": "semua", "speaker": "S1"}],
        },
        {
            "type": "punctuation",
            "start_time": 0.9,
            "end_time": 0.9,
            "attaches_to": "previous",
            "alternatives": [{"content": ".", "speaker": "S1"}],
        },
        {
            "type": "word",
            "start_time": 1.0,
            "end_time": 1.2,
            "alternatives": [{"content": "Iya", "speaker": "S2"}],
        },
        {
            "type": "word",
            "start_time": 1.2,
            "end_time": 1.5,
            "alternatives": [{"content": "pak", "speaker": "S2"}],
        },
    ]
}


class FakeSM:
    def __init__(self) -> None:
        self.configs: list[dict[str, Any]] = []
        self.polls = 0

    def submit(self, audio: bytes, cfg: dict[str, Any]) -> str:
        assert audio == b"AU"
        self.configs.append(cfg)
        return "j1"

    def status(self, job_id: str) -> dict[str, Any]:
        self.polls += 1
        return {"status": "done" if self.polls > 1 else "running"}

    def transcript(self, job_id: str) -> dict[str, Any]:
        return SM_TRANSCRIPT


def test_speechmatics_config() -> None:
    tc = speechmatics.config(GLOSSARY)["transcription_config"]
    assert tc["language"] == "id" and tc["diarization"] == "speaker"
    assert tc["additional_vocab"] == [{"content": "RUPTL"}, {"content": "PLTU Batam"}]
    assert "additional_vocab" not in speechmatics.config([])["transcription_config"]


def test_speechmatics_transcribes_with_speakers(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _audio(monkeypatch, speechmatics)
    fake = FakeSM()
    monkeypatch.setattr(speechmatics, "Client", lambda key: fake)
    monkeypatch.setattr(speechmatics.time, "sleep", lambda s: None)
    segs = speechmatics.transcribe_speechmatics("x.wav", "k", ["PLN"])
    assert [(s.text, s.speaker) for s in segs] == [
        ("Halo, semua.", "0:S1"),
        ("Iya pak", "0:S2"),
    ]


def test_speechmatics_errors() -> None:
    class Rejected(FakeSM):
        def status(self, job_id: str) -> dict[str, Any]:
            return {"status": "rejected", "errors": [{"message": "bad audio"}]}

    with pytest.raises(speechmatics.SpeechmaticsError, match="bad audio"):
        speechmatics.run(Rejected(), b"AU", [], lambda s: None)

    class BadKey(FakeSM):
        def submit(self, audio: bytes, cfg: dict[str, Any]) -> str:
            raise speechmatics._HTTPError(401, "unauthorized")

    with pytest.raises(speechmatics.SpeechmaticsError, match="did not accept"):
        speechmatics.run(BadKey(), b"AU", [], lambda s: None)


def test_multipart_has_config_and_file() -> None:
    from notetaker.elevenlabs import multipart

    cfg = speechmatics.config(["PLN"])
    body, _ = multipart(
        [("config", json.dumps(cfg))], b"AU", "p.flac", field="data_file"
    )
    assert b'name="config"' in body and b'name="data_file"; filename="p.flac"' in body


@pytest.mark.parametrize("name", ["gladia", "speechmatics"])
def test_chosen_in_settings(
    name: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv(f"{name.upper()}_API_KEY", raising=False)
    st = TestClient(app).put(f"/api/settings/{name}-key", json={"key": " k1 "}).json()
    assert st[f"has_{name}_key"] is True and st["transcriber"] == name
    updates: dict[str, Any] = {}
    monkeypatch.setattr(store, "update_meta", lambda mid, **kw: updates.update(kw))
    monkeypatch.setattr(pipeline, f"transcribe_{name}", lambda *a, **k: [])
    pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert updates["transcribed_with"] == name
