"""Measure transcript accuracy against a corrected reference.

Put pairs of files in one folder: `<name>.ref.txt` is what was really said
(typed or corrected by hand), `<name>.hyp.txt` is the transcript Notetaker
made (a copy of the meeting's transcript.txt is fine; timestamps and speaker
tags are ignored). Then run:

    python -m notetaker.evaluate path/to/folder [--kamus energi,kantor]
        [--terms "RUPTL = ruptel" --terms PLN ...]

For each pair it prints the word error rate (WER, lower is better) and how
many glossary terms came out spelled right (term recall, higher is better),
before and after Names & Terms fix the transcript.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

from . import store
from .terms import Corrector, term_of

_TAGS = re.compile(r"^\s*(\[[^\]]*\]\s*)+")  # [00:12] [Speaker 1]


def clean(text: str) -> str:
    """Transcript text without timestamps and speaker tags."""
    return "\n".join(_TAGS.sub("", line) for line in text.splitlines()).strip()


def words(text: str) -> list[str]:
    return re.findall(r"[\w/]+(?:[-'][\w/]+)*", text.lower())


def wer(reference: str, hypothesis: str) -> float:
    """Word error rate: (substitutions + deletions + insertions) / words said."""
    ref, hyp = words(reference), words(hypothesis)
    if not ref:
        return 0.0 if not hyp else 1.0
    row = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        prev, row[0] = row[0], i
        for j, h in enumerate(hyp, 1):
            cur = min(row[j] + 1, row[j - 1] + 1, prev + (r != h))
            prev, row[j] = row[j], cur
    return row[-1] / len(ref)


def _count(term: str, text: str) -> int:
    pattern = r"(?<![\w-])" + re.escape(term) + r"(?![\w])"
    return len(re.findall(pattern, text))


def term_recall(reference: str, hypothesis: str, terms: list[str]) -> float | None:
    """Share of the glossary terms said in the meeting that the transcript
    spells exactly right (capitals included). None if no term was said."""
    said = Counter({t: _count(t, reference) for t in terms})
    total = sum(said.values())
    if not total:
        return None
    found = sum(min(n, _count(t, hypothesis)) for t, n in said.items() if n)
    return found / total


@dataclass
class Score:
    name: str
    wer_before: float
    wer_after: float
    recall_before: float | None
    recall_after: float | None


def score(
    name: str, reference: str, hypothesis: str, corrector: Corrector, terms: list[str]
) -> Score:
    reference, hypothesis = clean(reference), clean(hypothesis)
    fixed = corrector.fix(hypothesis)
    return Score(
        name,
        wer(reference, hypothesis),
        wer(reference, fixed),
        term_recall(reference, hypothesis, terms),
        term_recall(reference, fixed, terms),
    )


def score_folder(folder: Path, lines: list[str]) -> list[Score]:
    corrector = Corrector.from_lines(lines, _heard_as())
    terms = list(dict.fromkeys(term_of(w) for w in lines))
    out = []
    for ref in sorted(folder.glob("*.ref.txt")):
        name = ref.name[: -len(".ref.txt")]
        hyp = ref.with_name(f"{name}.hyp.txt")
        if hyp.exists():
            out.append(
                score(
                    name,
                    ref.read_text(encoding="utf-8"),
                    hyp.read_text(encoding="utf-8"),
                    corrector,
                    terms,
                )
            )
    return out


def _heard_as() -> dict[str, list[str]]:
    return store.kamus_heard_as([d["id"] for d in store.kamus_domains()])


def _pct(x: float | None) -> str:
    return "   -  " if x is None else f"{x * 100:5.1f}%"


def report(scores: list[Score]) -> str:
    head = f"{'meeting':<28} {'WER':^13}   {'terms right':^13}"
    rows = [head, f"{'':<28} {'before  after':^13}   {'before  after':^13}"]
    for s in scores:
        rows.append(
            f"{s.name[:28]:<28} {_pct(s.wer_before)} {_pct(s.wer_after)}"
            f"   {_pct(s.recall_before)} {_pct(s.recall_after)}"
        )
    return "\n".join(rows)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("folder", type=Path)
    parser.add_argument(
        "--kamus",
        default="all",
        help="dictionaries to use, e.g. energi,kantor (default: all)",
    )
    parser.add_argument(
        "--terms", action="append", default=[], help="extra Names & Terms line"
    )
    args = parser.parse_args(argv)
    ids = [d["id"] for d in store.kamus_domains()]
    if args.kamus != "all":
        ids = [i for i in ids if i in args.kamus.split(",")]
    lines = args.terms + store.kamus_terms(ids)
    scores = score_folder(args.folder, lines)
    if not scores:
        print(f"No <name>.ref.txt + <name>.hyp.txt pairs in {args.folder}")
        return 1
    print(report(scores))
    return 0


if __name__ == "__main__":
    sys.exit(main())
