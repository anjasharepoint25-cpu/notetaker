"""Names & Terms fixing misheard words, checked against tests/eval."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from notetaker import pipeline, store
from notetaker.evaluate import clean, main, score_folder, term_recall, wer
from notetaker.terms import Corrector, Entry, parse_entry, term_of
from notetaker.transcribe import Segment, build_prompt

EVAL = Path(__file__).parent / "eval"
CASES = json.loads((EVAL / "term_cases.json").read_text(encoding="utf-8"))


def all_kamus_corrector() -> Corrector:
    ids = [d["id"] for d in store.kamus_domains()]
    return Corrector.from_lines(
        CASES["terms"] + store.kamus_terms(ids), store.kamus_heard_as(ids)
    )


CORRECTOR = all_kamus_corrector()


@pytest.mark.parametrize(("heard", "expected"), CASES["fix"])
def test_misheard_terms_are_fixed(heard: str, expected: str) -> None:
    assert CORRECTOR.fix(heard) == expected


@pytest.mark.parametrize("line", CASES["keep"])
def test_ordinary_words_are_left_alone(line: str) -> None:
    assert CORRECTOR.fix(line) == line


def test_fixing_twice_changes_nothing() -> None:
    for heard, _ in CASES["fix"]:
        once = CORRECTOR.fix(heard)
        assert CORRECTOR.fix(once) == once


def test_parse_entry() -> None:
    assert parse_entry("RUPTL = ruptel, rup tl; rupetel") == Entry(
        "RUPTL", ("ruptel", "rup tl", "rupetel")
    )
    assert parse_entry("  Budi Santoso ") == Entry("Budi Santoso")
    assert term_of("PT Maju = pete maju") == "PT Maju"


def test_kamus_is_well_formed() -> None:
    domains = store.kamus_domains()
    ids = [d["id"] for d in domains]
    assert len(ids) == len(set(ids))
    for d in domains:
        assert d["label"] and d["terms"]
        assert len(d["terms"]) == len(set(d["terms"])), d["id"]
        for term, heard in d.get("heard_as", {}).items():
            assert term in d["terms"], term
            assert heard and all(isinstance(h, str) and h.strip() for h in heard)


def test_title_switches_on_government_kamus() -> None:
    assert "pemerintahan" in store.detect_kamus("Rapat dengan Kementerian ESDM")


def test_glossary_with_spellings(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("NOTETAKER_HOME", str(tmp_path))
    store.write_kamus(["kantor"])
    store.write_glossary(["RUPTL = rup tl, ruptel", "Pak Hendra"])
    meta = {"title": "Weekly", "glossary": ["WB Data Center = wb dc"]}

    # the speech model and the minutes only get the right spellings
    glossary = store.combined_glossary(meta)
    assert glossary[:3] == ["WB Data Center", "RUPTL", "Pak Hendra"]
    assert not any("=" in w for w in glossary)

    # own terms first, then hard dictionary terms, plain words last
    speech = store.speech_glossary(meta)
    assert speech[:3] == ["WB Data Center", "RUPTL", "Pak Hendra"]
    assert speech.index("PIC") < speech.index("deadline")
    assert "rup tl" not in build_prompt(speech)

    fixer = store.term_corrector(meta)
    assert fixer.fix("cek ruptel dan wb dc") == "cek RUPTL dan WB Data Center"


def test_pipeline_fixes_segments() -> None:
    segs = [
        Segment(0, 2, "Update R U P T L dari pln", "id"),
        Segment(2, 4, "Oke siap", "id"),
    ]
    fixer = Corrector.from_lines(["RUPTL", "PLN"])
    assert pipeline.fix_terms(segs, fixer) == 1
    assert segs[0].text == "Update RUPTL dari PLN"


def test_wer_and_term_recall() -> None:
    assert wer("satu dua tiga empat", "satu dua tiga empat") == 0
    assert wer("satu dua tiga empat", "satu tiga empat lima") == 0.5
    assert term_recall("PLN dan PLN", "PLN dan pln", ["PLN"]) == 0.5
    assert term_recall("tidak ada istilah", "x", ["PLN"]) is None
    assert clean("[00:01] [Speaker 1] Halo semua") == "Halo semua"


def test_eval_set_gets_better(capsys: pytest.CaptureFixture[str]) -> None:
    ids = [d["id"] for d in store.kamus_domains()]
    (s,) = score_folder(EVAL, store.kamus_terms(ids))
    assert s.recall_before is not None and s.recall_after is not None
    assert s.recall_after > s.recall_before + 0.3
    assert s.wer_after < s.wer_before
    assert main([str(EVAL)]) == 0
    assert "sample-energi" in capsys.readouterr().out
