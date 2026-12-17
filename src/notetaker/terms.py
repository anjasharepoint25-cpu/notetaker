"""Fix names and terms that speech recognition got wrong, using Names & Terms.

Speech models often get a term almost right: "pln" for PLN, "R U P T L" or
"er u pe te el" for a spelled-out RUPTL, "RUPTLENG" when the next word sticks
to it, or a spelling the user taught ("RUPTL = ruptel"). This runs over the
transcript before the minutes are written, so the transcript itself is right
and the minutes model starts from cleaner text. It works the same for every
transcriber (on this computer, Gemini or Deepgram); Gemini cannot take a word
list at all, so for Gemini this is the only place Names & Terms help.

Only safe fixes are made. Ordinary words are never touched: a term is only
re-cased when it has a capital inside it (PLN, MoM, kWh, GitHub), never for
very short terms, and not when its lower-case form is a common word ("api" is
Indonesian for fire, "sop" for soup).
"""

from __future__ import annotations

import re
from collections.abc import Iterable
from dataclasses import dataclass, field
from typing import Protocol

# How Indonesian speakers say each letter, as speech models tend to write it.
LETTER_NAMES: dict[str, tuple[str, ...]] = {
    "A": ("a",), "B": ("be",), "C": ("ce", "se"), "D": ("de",), "E": ("e",),
    "F": ("ef",), "G": ("ge",), "H": ("ha",), "I": ("i",), "J": ("je",),
    "K": ("ka",), "L": ("el",), "M": ("em",), "N": ("en",), "O": ("o",),
    "P": ("pe",), "Q": ("ki", "kiu"), "R": ("er",), "S": ("es",), "T": ("te",),
    "U": ("u",), "V": ("ve", "fe"), "W": ("we",), "X": ("eks",), "Y": ("ye",),
    "Z": ("zet",),
}  # fmt: skip

# Lower-case forms of terms that are also everyday words; never re-cased.
COMMON_WORDS = frozenset(
    {"api", "ken", "kek", "sop", "sap", "mom", "bus", "pas", "man"}
)

# Indonesian endings that may stick to a term: "RUPTLNYA" -> "RUPTL-nya".
SUFFIXES = ("nya", "lah", "kah", "pun")

_SEP = r"[\s.\-]*"
_WORD_START = r"(?<![\w-])"
_WORD_END = r"(?![\w])"


@dataclass(frozen=True)
class Entry:
    """One Names & Terms line: the right spelling and how it may be heard."""

    term: str
    heard_as: tuple[str, ...] = field(default=())


def parse_entry(line: str) -> Entry:
    """'RUPTL = ruptel, rup tl' -> Entry('RUPTL', ('ruptel', 'rup tl'))."""
    term, _, rest = line.partition("=")
    aliases = tuple(a.strip() for a in re.split(r"[,;]", rest) if a.strip())
    return Entry(term.strip(), aliases)


def term_of(line: str) -> str:
    """Just the right spelling of a Names & Terms line."""
    return parse_entry(line).term


def is_acronym(term: str) -> bool:
    return 3 <= len(term) <= 8 and term.isascii() and term.isalpha() and term.isupper()


def has_inner_capital(term: str) -> bool:
    """PLN, MoM, kWh, GitHub, Power BI: capitals a speech model may drop."""
    return any(c.isupper() for c in term[1:])


def is_easy(term: str) -> bool:
    """Plain lower-case words ("deadline", "follow up") that speech models
    already spell right, so they are the least useful as hints."""
    return bool(re.fullmatch(r"[a-z ]+", term))


def _flex(text: str) -> str:
    """A phrase pattern where any run of spaces may also be a hyphen."""
    return r"[\s\-]+".join(re.escape(part) for part in text.split())


def _spelled(term: str) -> str:
    """Pattern for an acronym said letter by letter: 'R U P T L', 'R.U.P.T.L',
    'RUP TL', 'er u pe te el', or a mix."""
    parts = []
    for letter in term:
        names = "|".join(LETTER_NAMES[letter])
        parts.append(f"(?:{letter}|(?i:{names}){_WORD_END})")
    return _WORD_START + _SEP.join(parts) + _WORD_END


class _Rule(Protocol):
    def __call__(self, text: str) -> str: ...


def _sub(pattern: str, replacement: str, flags: int = 0) -> _Rule:
    compiled = re.compile(pattern, flags)

    def rule(text: str) -> str:
        return compiled.sub(lambda m: replacement, text)

    return rule


def _glued(acronyms: list[str]) -> _Rule:
    """'RUPTLENG' -> 'RUPTL', 'RUPTLNYA' -> 'RUPTL-nya': an unknown all-caps
    word that starts with a known term of 4+ letters plus up to 3 letters."""
    known = set(acronyms)
    longest_first = sorted(
        (a for a in acronyms if len(a) >= 4), key=len, reverse=True
    )

    def fix(m: re.Match[str]) -> str:
        word = m.group(0)
        if word in known:
            return word
        for term in longest_first:
            rest = word[len(term) :]
            if word.startswith(term) and 1 <= len(rest) <= 3:
                return f"{term}-{rest.lower()}" if rest.lower() in SUFFIXES else term
        return word

    pattern = re.compile(r"(?<![\w-])[A-Z]{5,11}(?![\w])")
    return lambda text: pattern.sub(fix, text)


class Corrector:
    """Applies Names & Terms to transcript text."""

    def __init__(self, entries: Iterable[Entry]) -> None:
        aliases: list[tuple[str, str]] = []
        terms: list[str] = []
        for e in entries:
            if not e.term:
                continue
            if e.term not in terms:
                terms.append(e.term)
            aliases += [(a, e.term) for a in e.heard_as if a.lower() != e.term.lower()]
        acronyms = [t for t in terms if is_acronym(t) and t.lower() not in COMMON_WORDS]

        rules: list[_Rule] = []
        # 1. spellings taught by the user or the dictionaries, longest first
        for alias, term in sorted(aliases, key=lambda a: len(a[0]), reverse=True):
            pattern = _WORD_START + _flex(alias) + _WORD_END
            rules.append(_sub(pattern, term, re.IGNORECASE))
        # 2. acronyms said letter by letter
        for a in sorted(acronyms, key=len, reverse=True):
            rules.append(_sub(_spelled(a), a))
        # 3. a known acronym with a few letters stuck to it
        rules.append(_glued(acronyms))
        # 4. the right capitals: pln -> PLN, github -> GitHub, power bi -> Power BI
        for term in sorted(terms, key=len, reverse=True):
            low = term.lower()
            if len(term) >= 3 and has_inner_capital(term) and low not in COMMON_WORDS:
                pattern = _WORD_START + _flex(term) + _WORD_END
                rules.append(_sub(pattern, term, re.IGNORECASE))
        self._rules = rules

    @classmethod
    def from_lines(
        cls, lines: Iterable[str], heard_as: dict[str, list[str]] | None = None
    ) -> Corrector:
        """From Names & Terms lines plus the dictionaries' known mishearings."""
        heard_as = heard_as or {}
        entries = []
        for line in lines:
            e = parse_entry(line)
            entries.append(Entry(e.term, e.heard_as + tuple(heard_as.get(e.term, []))))
        return cls(entries)

    def fix(self, text: str) -> str:
        for rule in self._rules:
            text = rule(text)
        return text
