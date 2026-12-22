from __future__ import annotations

import io
import json
import urllib.error
from pathlib import Path
from typing import Any

import numpy as np
import pytest

from notetaker import elevenlabs, gemini, pipeline, speakers, store
from notetaker.transcribe import SAMPLE_RATE, Segment


def _response(words: list[tuple[str, float, float, str]]) -> dict[str, Any]:
    out: list[dict[str, Any]] = []
    for w, s, e, spk in words:
        if out:
            out.append({"text": " ", "type": "spacing", "start": s, "end": s})
        out.append({"text": w, "type": "word", "start": s, "end": e, "speaker_id": spk})
    out.append({"text": "(tawa)", "type": "audio_event", "start": 9.0, "end": 9.5})
    return {"language_code": "ind", "text": "", "words": out}


def test_form_asks_for_indonesian_speakers_and_terms() -> None:
    fields = elevenlabs.form_fields(
        [
            "RUPTL",
            " ",
            "PLTU  Batam",
            "RUPTL",
            "a [b]",
            "x" * 51,
            "satu dua tiga empat lima enam",
        ]
    )
    assert ("model_id", "scribe_v3") in fields
    assert ("language_code", "ind") in fields
    assert ("diarize", "true") in fields
    terms = [v for k, v in fields if k == "keyterms"]
    assert terms == ["RUPTL", "PLTU Batam"]
    many = elevenlabs.key_terms([f"T{i}" for i in range(80)])
    assert len(many) == elevenlabs.MAX_TERMS


def test_multipart_body() -> None:
    body, ctype = elevenlabs.multipart(
        [("model_id", "scribe_v3"), ("keyterms", "A"), ("keyterms", "B")],
        b"FLACDATA",
        "p.flac",
    )
    boundary = ctype.split("boundary=")[1]
    assert body.startswith(f"--{boundary}\r\n".encode())
    assert body.endswith(f"--{boundary}--\r\n".encode())
    assert body.count(b'name="keyterms"') == 2
    assert b'name="file"; filename="p.flac"' in body and b"FLACDATA" in body


def test_words_and_lines_split_by_speaker() -> None:
    words = elevenlabs.words_of(
        _response(
            [
                ("Halo,", 0.1, 0.4, "speaker_0"),
                ("semua.", 0.4, 0.9, "speaker_0"),
                ("Iya", 1.0, 1.2, "speaker_1"),
                ("pak.", 1.2, 1.5, "speaker_1"),
            ]
        )
    )
    assert [w["text"] for w in words] == ["Halo,", "semua.", "Iya", "pak."]
    segs = elevenlabs.to_segments(words, 10.0)
    assert [(s.text, s.speaker) for s in segs] == [
        ("Halo, semua.", "speaker_0"),
        ("Iya pak.", "speaker_1"),
    ]
    assert segs[0].start == pytest.approx(10.1)
    assert elevenlabs.words_of({}) == []


def test_renumber_cloud_speakers() -> None:
    segs = [
        Segment(0, 1, "a", "id", speaker="0:speaker_3"),
        Segment(1, 2, "b", "id", speaker="0:speaker_0"),
        Segment(2, 3, "c", "id", speaker="0:speaker_3"),
    ]
    assert speakers.renumber(segs, 2) == 2
    assert [s.speaker for s in segs] == ["Speaker 2", "Speaker 3", "Speaker 2"]
    one = [Segment(0, 1, "a", "id", speaker="0:speaker_0")]
    assert speakers.renumber(one) == 0 and one[0].speaker == ""


def test_whole_recording_in_one_request(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    tone = np.sin(np.arange(3 * SAMPLE_RATE) * 0.05).astype(np.float32) * 0.3
    audio = np.concatenate([np.zeros(SAMPLE_RATE, np.float32), tone, tone])
    monkeypatch.setattr(elevenlabs, "load_audio", lambda p: audio)
    monkeypatch.setattr(elevenlabs, "write_flac", lambda a, p: p.write_bytes(b"f"))
    sent: list[list[str]] = []

    def fake_send(f: Path, key: str, glossary: list[str]) -> dict[str, Any]:
        sent.append(glossary)
        return _response(
            [("Halo", 0.2, 0.5, "speaker_0"), ("RUPTL.", 0.5, 1.0, "speaker_1")]
        )

    monkeypatch.setattr(elevenlabs, "_send", fake_send)
    segs = elevenlabs.transcribe_elevenlabs("x.wav", "k", ["RUPTL"])
    assert sent == [["RUPTL"]]
    assert [s.speaker for s in segs] == ["0:speaker_0", "0:speaker_1"]

    with pytest.raises(elevenlabs.ElevenLabsError, match="not set up"):
        elevenlabs.transcribe_elevenlabs("x.wav", "")


@pytest.mark.parametrize(
    ("code", "body", "message"),
    [
        (401, b'{"detail":{"status":"invalid_api_key"}}', "did not accept the key"),
        (401, b'{"detail":{"status":"quota_exceeded"}}', "quota has run out"),
        (429, b"{}", "busy"),
        (500, b"oops", "error 500"),
    ],
)
def test_friendly_errors(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    code: int,
    body: bytes,
    message: str,
) -> None:
    def refuse(request: Any, timeout: float) -> Any:
        assert request.headers["Xi-api-key"] == "bad"
        raise urllib.error.HTTPError(request.full_url, code, "no", {}, io.BytesIO(body))  # type: ignore[arg-type]

    monkeypatch.setattr(elevenlabs.urllib.request, "urlopen", refuse)
    f = tmp_path / "a.flac"
    f.write_bytes(b"x")
    with pytest.raises(elevenlabs.ElevenLabsError, match=message):
        elevenlabs._send(f, "bad", [])


def test_send_reads_json(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    class Resp(io.BytesIO):
        def __enter__(self) -> Resp:
            return self

        def __exit__(self, *a: Any) -> None:
            pass

    def ok(request: Any, timeout: float) -> Any:
        assert request.full_url == elevenlabs.URL
        assert b'name="diarize"' in request.data
        return Resp(json.dumps({"words": []}).encode())

    monkeypatch.setattr(elevenlabs.urllib.request, "urlopen", ok)
    f = tmp_path / "a.flac"
    f.write_bytes(b"x")
    assert elevenlabs._send(f, "k", ["PLN"]) == {"words": []}


def test_chosen_and_as_gemini_backup(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    for var in ("GEMINI_API_KEY", "DEEPGRAM_API_KEY", "ELEVENLABS_API_KEY"):
        monkeypatch.delenv(var, raising=False)
    updates: dict[str, Any] = {}
    monkeypatch.setattr(store, "update_meta", lambda mid, **kw: updates.update(kw))

    def gemini_fails(*a: Any, **k: Any) -> list[Segment]:
        raise gemini.GeminiError("Gemini's usage limit was reached.")

    monkeypatch.setattr(pipeline, "transcribe_gemini", gemini_fails)
    monkeypatch.setattr(
        pipeline,
        "transcribe_elevenlabs",
        lambda *a, **k: [Segment(0, 1, "Halo", "id")],
    )
    store.write_elevenlabs_key("el-key")
    store.write_transcriber("elevenlabs")
    pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert updates["transcribed_with"] == "elevenlabs"

    updates.clear()
    store.write_transcriber("gemini")
    segs = pipeline.speech_to_text("m1", "x.wav", [], lambda f, m: None)
    assert [s.text for s in segs] == ["Halo"]
    assert updates["transcribed_with"] == "elevenlabs"
    assert "ElevenLabs takes over" in updates["message"]


def test_elevenlabs_key_setting(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("ELEVENLABS_API_KEY", raising=False)
    client = TestClient(app)
    st = client.put("/api/settings/elevenlabs-key", json={"key": " el "}).json()
    assert st["has_elevenlabs_key"] is True and st["transcriber"] == "elevenlabs"
    assert store.read_elevenlabs_key() == "el"
