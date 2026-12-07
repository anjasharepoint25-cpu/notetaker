from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace
from typing import Any

import numpy as np
import pytest

from notetaker import gemini, store
from notetaker.transcribe import SAMPLE_RATE


def _word(text: str, start: float, end: float) -> dict[str, Any]:
    return {
        "type": "word_info",
        "text": text,
        "start_offset": f"{start:.3f}s",
        "end_offset": f"{end:.3f}s",
    }


def _response(words: list[dict[str, Any]], text: str = "") -> dict[str, Any]:
    return {
        "id": "x",
        "status": "completed",
        "steps": [
            {
                "type": "model_output",
                "content": [{"type": "text", "text": text, "annotations": words}],
            }
        ],
    }


def test_plan_pieces_stays_under_the_limit() -> None:
    sr = SAMPLE_RATE
    # 300 s in pieces of 10 s
    ranges = [(i * 10 * sr, (i + 1) * 10 * sr) for i in range(30)]
    pieces = gemini.plan_pieces(ranges, piece_seconds=100)
    assert all(e - s <= 100 * sr for s, e in pieces)
    assert pieces[0][0] == 0 and pieces[-1][1] == 300 * sr
    assert all(a[1] == b[0] for a, b in zip(pieces, pieces[1:], strict=False))


def test_words_become_lines() -> None:
    words = [
        _word("Oke,", 0.0, 0.3), _word("kita", 0.3, 0.5), _word("mulai.", 0.5, 0.9),
        _word("Morning", 1.0, 1.3), _word("everyone!", 1.3, 1.8),
        _word("Jadi", 4.0, 4.2), _word("untuk", 4.2, 4.4), _word("RUPTL", 4.4, 4.9),
    ]  # fmt: skip
    found, _ = gemini.words_and_text(
        _response(words, "Oke, kita mulai. Morning everyone! Jadi untuk RUPTL")
    )
    lines = gemini.words_to_segments(found, offset=60.0)
    assert [s.text for s in lines] == [
        "Oke, kita mulai.",
        "Morning everyone!",
        "Jadi untuk RUPTL",
    ]
    assert [s.language for s in lines] == ["id", "en", "id"]
    assert lines[0].start == 60.0 and lines[2].start == 64.0 and lines[2].end == 64.9


def test_guess_language() -> None:
    assert (
        gemini.guess_language("Kita perlu follow up sama client minggu depan") == "id"
    )
    assert (
        gemini.guess_language("Let's finalize the timeline and we can review it")
        == "en"
    )


def test_transcribe_gemini_uploads_each_piece(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    sr = SAMPLE_RATE
    tone = (np.sin(np.arange(3 * sr) * 0.05) * 0.3).astype(np.float32)
    audio = np.concatenate([tone, np.zeros(sr, np.float32), tone])
    monkeypatch.setattr(gemini, "load_audio", lambda path: audio)
    monkeypatch.setattr(gemini, "PIECE_SECONDS", 3.5)  # force two pieces
    monkeypatch.setattr(gemini, "_write_flac", lambda a, p: p.write_bytes(b"fLaC"))

    calls: list[str] = []
    deleted: list[str] = []

    class Files:
        def upload(self, file: str, config: dict[str, Any]) -> Any:
            calls.append(Path(file).name)
            return SimpleNamespace(
                name=f"files/{len(calls)}", uri=f"uri{len(calls)}", state="ACTIVE"
            )

        def delete(self, name: str) -> None:
            deleted.append(name)

    class Interactions:
        def create(self, **kw: Any) -> Any:
            cfg = kw["generation_config"]["transcription_config"]
            assert kw["model"] == "gemini-3.5-transcribe"
            assert (
                cfg["timestamp_granularities"] == ["word"]
                and "custom_vocabulary" not in cfg
            )
            n = kw["input"][0]["uri"]
            words = [_word("Halo", 0.2, 0.5), _word(f"semua {n}.", 0.5, 1.0)]
            return SimpleNamespace(model_dump=lambda mode: _response(words))

    client = SimpleNamespace(files=Files(), interactions=Interactions())
    monkeypatch.setattr(gemini, "_client", lambda key: client)

    segs = gemini.transcribe_gemini("x.wav", "key")
    assert calls == ["piece0.flac", "piece1.flac"]
    assert deleted == ["files/1", "files/2"]
    assert [s.text for s in segs] == ["Halo semua uri1.", "Halo semua uri2."]
    # the second piece keeps its place in time
    assert segs[0].start == 0.2 and segs[1].start > 3.0


def test_transcribe_gemini_needs_a_key() -> None:
    with pytest.raises(gemini.GeminiError):
        gemini.transcribe_gemini("x.wav", "")


def test_transcriber_setting(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("GEMINI_API_KEY", raising=False)
    client = TestClient(app)
    st = client.get("/api/settings").json()
    assert st["transcriber"] == "local" and st["has_gemini_key"] is False
    st = client.put("/api/settings/gemini-key", json={"key": " AIza-test "}).json()
    assert st["transcriber"] == "gemini" and st["has_gemini_key"] is True
    assert store.read_gemini_key() == "AIza-test"
    st = client.put("/api/settings/transcriber", json={"transcriber": "local"}).json()
    assert st["transcriber"] == "local"
    assert client.put("/api/settings/gemini-key", json={"key": " "}).status_code == 400


def test_client_uses_v1beta(monkeypatch: pytest.MonkeyPatch) -> None:
    from google import genai

    seen: dict[str, Any] = {}
    monkeypatch.setattr(genai, "Client", lambda **kw: seen.update(kw))
    gemini._client("key")
    assert seen["api_key"] == "key"
    assert seen["http_options"]["api_version"] == "v1beta"
