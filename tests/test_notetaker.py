from __future__ import annotations

from pathlib import Path
from types import SimpleNamespace
from typing import Any

import numpy as np
import pytest

from notetaker import store
from notetaker.export import inline_runs, parse_lines, to_docx, to_pdf
from notetaker.minutes import (
    ActionItem,
    Decision,
    Minutes,
    MinutesError,
    Participant,
    Point,
    Section,
    generate_minutes,
    minutes_markdown,
)
from notetaker.transcribe import (
    SAMPLE_RATE,
    Segment,
    format_time,
    split_points,
    transcript_text,
)


def tone(seconds: float) -> np.ndarray:
    t = np.arange(int(seconds * SAMPLE_RATE)) / SAMPLE_RATE
    return (0.3 * np.sin(2 * np.pi * 220 * t)).astype(np.float32)


def silence(seconds: float) -> np.ndarray:
    return np.zeros(int(seconds * SAMPLE_RATE), dtype=np.float32)


def test_split_points_cuts_at_pauses() -> None:
    audio = np.concatenate([tone(4), silence(0.6), tone(5), silence(0.6), tone(3)])
    ranges = split_points(audio)
    assert len(ranges) == 3
    assert ranges[0][0] == 0 and ranges[-1][1] == len(audio)
    # every cut lies inside a pause
    for _, end in ranges[:-1]:
        assert np.abs(audio[end]) < 1e-6


def test_split_points_joins_very_short_pieces() -> None:
    audio = np.concatenate([tone(0.5), silence(0.5), tone(4)])
    assert len(split_points(audio)) == 1


def test_split_points_limits_long_pieces() -> None:
    audio = tone(70)
    ranges = split_points(audio)
    assert all((b - a) <= 30 * SAMPLE_RATE for a, b in ranges)
    assert ranges[-1][1] == len(audio)


def test_transcript_text_and_time() -> None:
    assert format_time(65) == "01:05"
    assert format_time(3725) == "1:02:05"
    segs = [Segment(0, 2, "Halo semua", "id"), Segment(65, 70, "Let's start", "en")]
    assert transcript_text(segs) == "[00:00] Halo semua\n[01:05] Let's start"


def sample_minutes() -> Minutes:
    return Minutes(
        title="Rapat Mingguan",
        overview="Tim membahas kampanye Q1 yang terlambat.",
        participants=[
            Participant(name="Rina", role="pemimpin rapat"),
            Participant(name="Budi", role=""),
        ],
        notes=[],
        sections=[
            Section(
                heading="Kampanye Q1",
                points=[Point(text="Desain terlambat dua minggu", timestamp="00:20")],
            )
        ],
        decisions=[Decision(decision="Pakai freelancer", timestamp="00:35")],
        action_items=[
            ActionItem(task="Cari freelancer | desain", owner="Budi", due="Rabu")
        ],
        open_questions=[],
        next_steps=["Rapat lagi Senin depan 10:00"],
    )


def test_minutes_markdown_indonesian() -> None:
    md = minutes_markdown(sample_minutes(), "2026-12-02 09:19", "id", 92 * 60)
    assert md.startswith("# MoM – Rapat Mingguan\n\nTanggal: 2 Desember 2026")
    assert (
        "- **Tanggal dan waktu:** Rabu, 2 Desember 2026, 09:19–10:51 (sekitar 92 menit)"
        in md
    )
    assert "- **Peserta:** Rina (pemimpin rapat), Budi" in md
    assert "## Kampanye Q1\n\n- Desain terlambat dua minggu _(00:20)_" in md
    assert "| Cari freelancer / desain | Budi | Rabu |" in md
    assert "Pertanyaan Terbuka" not in md
    upload = minutes_markdown(sample_minutes(), "2026-12-02 09:19", "en", 70, False)
    assert "- **Date and time:** Wednesday, 2 December 2026 (about 1 minute)" in upload
    assert "## Langkah Selanjutnya" in md


def test_parse_and_inline() -> None:
    kinds = [
        k
        for k, _ in parse_lines(
            "# T\n\n## H\n- a\ntext\n| A | B |\n| --- | --- |\n| 1 | 2 |"
        )
    ]
    assert kinds == ["h1", "blank", "h2", "bullet", "para", "row", "row"]
    assert inline_runs("**Task** — x _(01:00)_") == [
        ("b", "Task"),
        ("", " — x "),
        ("i", "(01:00)"),
    ]


def test_exports(tmp_path: Path) -> None:
    md = minutes_markdown(sample_minutes(), "2026-12-01", "en")
    assert "| Action | Owner | Due |" in md
    to_docx(md, tmp_path / "m.docx")
    to_pdf(md, tmp_path / "m.pdf")
    assert (tmp_path / "m.docx").stat().st_size > 1000
    assert (tmp_path / "m.pdf").read_bytes().startswith(b"%PDF")


class FakeMessages:
    def __init__(self, response: Any) -> None:
        self.response = response
        self.kwargs: dict[str, Any] = {}

    def parse(self, **kwargs: Any) -> Any:
        self.kwargs = kwargs
        return self.response


def test_generate_minutes_uses_claude() -> None:
    fake = FakeMessages(
        SimpleNamespace(stop_reason="end_turn", parsed_output=sample_minutes())
    )
    client: Any = SimpleNamespace(messages=fake)
    result = generate_minutes("[00:00] Halo", "Rapat", "id", ["Budi"], client=client)
    assert result.title == "Rapat Mingguan"
    assert fake.kwargs["model"] == "claude-opus-5-5"
    assert "Bahasa Indonesia" in fake.kwargs["messages"][0]["content"]
    assert "Budi" in fake.kwargs["messages"][0]["content"]


def test_generate_minutes_refusal_and_empty() -> None:
    fake = FakeMessages(SimpleNamespace(stop_reason="refusal", parsed_output=None))
    client: Any = SimpleNamespace(messages=fake)
    with pytest.raises(MinutesError):
        generate_minutes("[00:00] Halo", "Rapat", client=client)
    with pytest.raises(MinutesError):
        generate_minutes("   ", "Rapat", client=client)


def test_store_rejects_bad_ids(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    with pytest.raises(KeyError):
        store.meeting_dir("../../etc")
    mid = store.new_meeting_id("Weekly Sync!")
    assert mid.endswith("-weekly-sync")
    store.write_meta(mid, {"id": mid, "title": "Weekly Sync!"})
    assert store.list_meetings()[0]["id"] == mid
    store.write_glossary(["Budi", " ", "PT Maju"])
    assert store.read_glossary() == ["Budi", "PT Maju"]


def test_app_minutes_edit_and_download(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from fastapi.testclient import TestClient

    from notetaker.app import app

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    mid = store.new_meeting_id("Demo")
    store.write_meta(
        mid, {"id": mid, "title": "Demo", "date": "2026-12-01", "status": "done"}
    )
    (store.meeting_dir(mid) / "transcript.txt").write_text(
        "[00:00] Halo", encoding="utf-8"
    )

    with TestClient(app) as http:
        assert http.get("/").status_code == 200
        r = http.put(
            f"/api/meetings/{mid}/minutes", json={"markdown": "# Demo\n- **Done**"}
        )
        assert r.status_code == 200
        data = http.get(f"/api/meetings/{mid}").json()
        assert data["minutes"].startswith("# Demo")
        assert http.get(f"/api/meetings/{mid}/download/pdf").content.startswith(b"%PDF")
        assert http.get(f"/api/meetings/{mid}/download/nope").status_code == 404
        assert http.get("/api/meetings/not-an-id").status_code == 404


def test_claude_code_result_parsing(monkeypatch: pytest.MonkeyPatch) -> None:
    import json

    from notetaker import claude_code

    ok = json.dumps(
        {"is_error": False, "structured_output": sample_minutes().model_dump()}
    )
    assert claude_code.parse_result(ok).title == "Rapat Mingguan"
    bad = json.dumps({"is_error": True, "result": "Not logged in · Please run /login"})
    with pytest.raises(MinutesError, match="not logged in"):
        claude_code.parse_result(bad)
    with pytest.raises(MinutesError):
        claude_code.parse_result("not json")

    monkeypatch.setenv("ANTHROPIC_API_KEY", "x")
    monkeypatch.setenv("CLAUDECODE", "1")
    env = claude_code._clean_env()
    assert "ANTHROPIC_API_KEY" not in env and "CLAUDECODE" not in env


def test_engine_setting(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    assert store.read_engine() == "claude_code"
    store.write_api_key("sk-test")
    assert store.read_engine() == "api_key"
    store.write_engine("claude_code")
    assert store.read_engine() == "claude_code"


def test_remove_echo_and_merge() -> None:
    from notetaker.transcribe import merge_tracks, remove_echo

    online = [Segment(10, 14, "Can you send the proposal by Friday?", "en", "Online")]
    room = [
        Segment(10.5, 14.2, "can you send the proposal by friday", "en", "Room"),
        Segment(15, 17, "Oke, saya kirim hari Jumat.", "id", "Room"),
    ]
    kept = remove_echo(room, online)
    assert [s.text for s in kept] == ["Oke, saya kirim hari Jumat."]
    merged = merge_tracks([kept, online])
    assert transcript_text(merged).splitlines() == [
        "[00:10] [Online] Can you send the proposal by Friday?",
        "[00:15] [Room] Oke, saya kirim hari Jumat.",
    ]


FAKE_RECORDER = """#!/usr/bin/env python3
import json, signal, sys, time
args = sys.argv[1:]
paths = [args[i + 1] for i, a in enumerate(args) if a in ("--mic", "--system")]
def stop(*_):
    for p in paths:
        open(p, "wb").write(b"fake")
    print(json.dumps({"event": "stopped", "seconds": 1.0}), flush=True)
    sys.exit(0)
signal.signal(signal.SIGINT, stop)
print(json.dumps({"event": "started"}), flush=True)
while True:
    lv = {"event": "level", "seconds": 0.5, "mic": 0.1, "system": 0.2}
    print(json.dumps(lv), flush=True)
    time.sleep(0.1)
"""


def test_recording_start_and_stop(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import time

    from notetaker import pipeline, recorder

    fake = tmp_path / "fake-recorder"
    fake.write_text(FAKE_RECORDER)
    fake.chmod(0o755)
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path / "home"))
    monkeypatch.setenv("NOTETAKER_RECORDER", str(fake))
    started: list[Any] = []
    monkeypatch.setattr(
        pipeline, "start_processing", lambda mid, tracks, lang: started.append(tracks)
    )

    mid = recorder.start("Hybrid sync", "hybrid", "en")
    time.sleep(0.4)
    st = recorder.status()
    assert st["active"] and st["mode"] == "hybrid" and st["levels"]["system"] == 0.2
    assert store.read_meta(mid)["status"] == "recording"
    with pytest.raises(recorder.RecordingError):
        recorder.start("Second", "offline", "en")

    assert recorder.stop() == mid
    tracks = started[0]
    assert [label for _, label in tracks] == ["Room", "Online"]
    assert all(path.read_bytes() == b"fake" for path, _ in tracks)
    assert recorder.status() == {"active": False}


def test_recording_reports_permission_problem(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from notetaker import recorder

    fake = tmp_path / "fake-recorder"
    fake.write_text(
        "#!/bin/sh\n"
        'echo \'{"event":"error","code":"system_permission","message":"x"}\'\n'
        "exit 1\n"
    )
    fake.chmod(0o755)
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path / "home"))
    monkeypatch.setenv("NOTETAKER_RECORDER", str(fake))
    with pytest.raises(recorder.RecordingError, match="Screen & System Audio"):
        recorder.start("Call", "online", "id")
    assert recorder.status() == {"active": False}


def test_title_switches_on_kamus():
    from notetaker import store

    assert store.detect_kamus("Rapat anggaran Q1") == ["keuangan"]
    assert store.detect_kamus("Sprint planning aplikasi") == ["it"]
    assert store.detect_kamus("Can we do it?") == []
    assert "energi" in store.detect_kamus("Kickoff proyek PLTS Bintan")


def test_old_recordings_are_cleaned(tmp_path, monkeypatch):
    import os
    import time

    from notetaker import store

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    folder = tmp_path / "meetings" / "20260101-100000-old"
    folder.mkdir(parents=True)
    store.write_meta(
        "20260101-100000-old",
        {"id": "20260101-100000-old", "title": "Old", "status": "done"},
    )
    for name in ("mic.caf", "recording.mp3", "minutes.md", "transcript.txt"):
        (folder / name).write_text("x")
    old = time.time() - 40 * 86400
    os.utime(folder / "minutes.md", (old, old))
    assert store.clean_old_recordings() == 0  # keep forever by default
    store.write_keep_days(30)
    assert store.clean_old_recordings() == 2
    assert sorted(p.name for p in folder.iterdir()) == [
        "meta.json",
        "minutes.md",
        "transcript.txt",
    ]
    assert store.read_meta("20260101-100000-old")["audio_removed"] is True


def test_speakers_are_assigned_and_renamed(tmp_path, monkeypatch):
    import json

    from notetaker import pipeline, speakers, store
    from notetaker.transcribe import Segment, transcript_text

    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    segs = [
        Segment(0, 4, "Halo semua", "id"),
        Segment(5, 8, "Iya halo", "id"),
        Segment(9, 12, "Lanjut", "id"),
    ]
    turns = [(0.0, 4.2, 7), (4.8, 8.1, 3), (8.9, 12.0, 7)]
    assert speakers.assign(segs, turns) == 2
    assert [s.speaker for s in segs] == ["Speaker 1", "Speaker 2", "Speaker 1"]
    assert (
        transcript_text(segs, {"Speaker 2": "Budi"}).splitlines()[1]
        == "[00:05] [Budi] Iya halo"
    )
    one = [Segment(0, 4, "Sendiri", "id")]
    assert speakers.assign(one, [(0.0, 4.0, 0)]) == 0 and one[0].speaker == ""
    mid = "20260101-100000-x"
    (tmp_path / "meetings" / mid).mkdir(parents=True)
    store.write_meta(mid, {"id": mid, "title": "X", "status": "done"})
    (tmp_path / "meetings" / mid / "transcript.json").write_text(
        json.dumps([s.to_dict() for s in segs])
    )
    pipeline.rename_speakers(mid, {"Speaker 1": " Ani ", "Speaker 9": "Nobody"})
    assert store.read_meta(mid)["speakers"] == {"Speaker 1": "Ani"}
    assert (
        (tmp_path / "meetings" / mid / "transcript.txt")
        .read_text()
        .startswith("[00:00] [Ani] Halo semua")
    )
