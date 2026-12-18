"""Write Minutes of Meeting (MoM) from a transcript using Claude."""

from __future__ import annotations

import os
from datetime import datetime, timedelta
from typing import Literal

import anthropic
from pydantic import BaseModel, Field

MODEL = "claude-opus-5-5"
Language = Literal["id", "en"]


class Point(BaseModel):
    text: str
    timestamp: str = Field(
        description="Transcript timestamp where this was said, e.g. 12:34, or '' "
        "if it spans the meeting"
    )


class Section(BaseModel):
    heading: str = Field(
        description="A short, specific heading for one theme of the discussion, "
        "e.g. 'Jawa-Bali Results' or 'Budget Instagram Ads', not 'Discussion'"
    )
    points: list[Point] = Field(description="2-8 concise bullets for this theme")


class Participant(BaseModel):
    name: str
    role: str = Field(
        description="Their role in this meeting if clear (e.g. 'presenter', "
        "'chair', 'client'), else ''"
    )


class Decision(BaseModel):
    decision: str
    timestamp: str


class ActionItem(BaseModel):
    task: str
    owner: str = Field(
        description="Person or team responsible, or 'Belum ditentukan'/'Unassigned'"
    )
    due: str = Field(
        description="Due date as said in the meeting, or 'Belum ditetapkan'/'Not set'"
    )


class Minutes(BaseModel):
    title: str = Field(description="The meeting title as given, unchanged")
    overview: str = Field(
        description="One paragraph of 2-4 sentences: what the meeting was for, "
        "what was presented and the main outcome. Shorter for short meetings."
    )
    participants: list[Participant] = Field(
        description="People clearly present (speaking, or named as present). "
        "People only mentioned, e.g. someone a task is sent to, are not "
        "participants. Empty if unknown."
    )
    notes: list[str] = Field(
        description="Short caveats a reader should know, e.g. that speakers could "
        "not be told apart or that names are spelled as heard. Empty if none."
    )
    sections: list[Section] = Field(
        description="The discussion grouped into themes, in meeting order. One "
        "section for a short meeting; usually 3-8 for a long one."
    )
    decisions: list[Decision]
    action_items: list[ActionItem]
    open_questions: list[str]
    next_steps: list[str] = Field(
        description="What happens next: next meeting, deadlines, follow-up "
        "decisions still to make. Empty if none."
    )
    check_terms: list[str] = Field(
        default_factory=list,
        description="Names, abbreviations or terms in the transcript that look "
        "misheard by speech recognition and are not in the glossary, each with a "
        "likely meaning, e.g. 'WBTC (kemungkinan: WB Data Center)'. Empty if none.",
    )


SYSTEM = """You are an experienced corporate secretary writing Minutes of \
Meeting (MoM) from a meeting transcript.

The transcript comes from speech recognition. It may be in English, Indonesian, \
or a mix of both in one sentence, and it can mishear names and abbreviations. \
Use the glossary for correct spellings: if a transcript word is clearly a \
glossary term heard wrong, write the glossary spelling.

What goes where:
- Decisions: only things the group explicitly agreed or chose in the meeting \
("kita putuskan", "sepakat", "oke, kita pakai X", "agreed"). Status updates, \
plans or announcements by one person are not decisions; put them in the summary \
or as action items.
- Action items: concrete tasks someone will do. If the owner or due date was \
not said, write that it was not set instead of guessing. If someone commits in \
the first person and their name is unknown, the owner is "Pembicara" \
(Indonesian) or "Speaker" (English).
- Open questions: only questions or uncertainties the participants raised and \
left unresolved. Never add questions about the transcript or the minutes \
themselves (such as who attended).
- Who said what: lines may carry a speaker tag such as [Speaker 2] or a name \
the user gave (e.g. [Pak Budi]). Speaker numbers come from telling voices \
apart, so they can occasionally be wrong. Use given names; for a numbered \
speaker, use a real name only when the transcript makes it clear (someone is \
addressed by name or introduces themself), otherwise don't name them. Without \
tags, only attribute something to a person when the transcript makes it clear.
- Source tags: [Me] is the person who recorded, [Room] is people in the meeting \
room, [Online] is people on the call. Use them to tell groups apart; don't \
invent names.

Style:
- Natural, professional language, the way minutes are written in an \
Indonesian or international office. Common business terms used in the meeting \
(follow up, budget, dispatch, deadline) may stay in English.
- Leave out small talk, jokes, microphone tests and filler.
- Short and proportional: a 1-minute talk gets a few lines, not a full page. \
Never pad a section; an empty list is fine.
- Write the discussion as themed sections with specific headings, like a \
consultant's meeting report. Each bullet is one complete, concrete point: \
keep the numbers, names, dates and reasons that were said.
- If a number or name is unclear in the transcript, keep it and add \
"(verify)" / "(perlu dicek)" rather than guessing or dropping it.
- Never invent anything that was not said. Every decision and discussion point \
gets the transcript timestamp where it happened, so the reader can check it."""

LANGUAGE_NAMES = {"id": "Bahasa Indonesia", "en": "English"}
LABELS = {
    "id": {
        "date": "Tanggal",
        "overview": "Ringkasan Rapat",
        "details": "Detail Rapat",
        "when": "Tanggal dan waktu",
        "about": "sekitar {n} menit",
        "participants": "Peserta",
        "note": "Catatan",
        "decisions": "Keputusan",
        "actions": "Tindak Lanjut",
        "action": "Tindakan",
        "owner": "PIC",
        "due": "Tenggat",
        "questions": "Pertanyaan Terbuka",
        "next": "Langkah Selanjutnya",
        "check": "Perlu Dicek (mungkin salah dengar)",
        "check_hint": "Tambahkan ejaan yang benar di Names & terms agar "
        "ke depannya tepat.",
        "none": "Tidak ada",
        "unknown": "Tidak disebutkan",
        "months": "Januari Februari Maret April Mei Juni Juli Agustus September "
        "Oktober November Desember",
        "days": "Senin Selasa Rabu Kamis Jumat Sabtu Minggu",
    },
    "en": {
        "date": "Date",
        "overview": "Meeting Overview",
        "details": "Meeting Details",
        "when": "Date and time",
        "about": "about {n} minutes",
        "participants": "Participants",
        "note": "Note",
        "decisions": "Decisions",
        "actions": "Action Items",
        "action": "Action",
        "owner": "Owner",
        "due": "Due",
        "questions": "Open Questions",
        "next": "Next Steps",
        "check": "Please Check (possibly misheard)",
        "check_hint": "Add the correct spelling under Names & terms "
        "so it's right next time.",
        "none": "None",
        "unknown": "Not mentioned",
        "months": "January February March April May June July August September "
        "October November December",
        "days": "Monday Tuesday Wednesday Thursday Friday Saturday Sunday",
    },
}


class MinutesError(RuntimeError):
    """A problem writing the minutes, explained in plain words."""


def build_prompt(
    transcript: str, title: str, language: Language, glossary: list[str] | None
) -> str:
    glossary_line = ", ".join(glossary or []) or "-"
    return (
        f"Meeting title: {title}\n"
        f"Glossary (correct spellings): {glossary_line}\n"
        f"Write the minutes in {LANGUAGE_NAMES[language]}.\n\n"
        f"<transcript>\n{transcript}\n</transcript>"
    )


def generate_minutes(
    transcript: str,
    title: str,
    language: Language = "id",
    glossary: list[str] | None = None,
    client: anthropic.Anthropic | None = None,
    api_key: str = "",
) -> Minutes:
    if not transcript.strip():
        raise MinutesError("The transcript is empty, so there is nothing to summarise.")
    if client is None:
        key = api_key or os.environ.get("ANTHROPIC_API_KEY", "")
        if not key and not os.environ.get("ANTHROPIC_AUTH_TOKEN"):
            raise MinutesError(
                "The Claude key is not set up yet. Click 'Settings' and paste your key."
            )
        client = anthropic.Anthropic(api_key=key or None)
    prompt = build_prompt(transcript, title, language, glossary)
    try:
        response = client.messages.parse(
            model=MODEL,
            max_tokens=16000,
            system=SYSTEM,
            messages=[{"role": "user", "content": prompt}],
            output_config={"effort": "high"},
            output_format=Minutes,
            extra_headers={"anthropic-beta": "server-side-fallback-2026-07-01"},
            extra_body={"fallbacks": "default"},
        )
    except anthropic.AuthenticationError as exc:
        raise MinutesError("The Claude API key is missing or not valid.") from exc
    except anthropic.RateLimitError as exc:
        raise MinutesError(
            "Claude is busy right now. Please try again in a minute."
        ) from exc
    except anthropic.APIConnectionError as exc:
        raise MinutesError(
            "Could not reach Claude. Check the internet connection."
        ) from exc
    except anthropic.APIStatusError as exc:
        raise MinutesError(f"Claude returned an error: {exc.message}") from exc

    if response.stop_reason == "refusal":
        raise MinutesError("Claude declined to write minutes for this transcript.")
    if response.stop_reason == "max_tokens":
        raise MinutesError("The meeting is too long to summarise in one go.")
    if response.parsed_output is None:
        raise MinutesError("Claude's answer could not be read. Please try again.")
    return response.parsed_output


def _when(
    date: str, duration: float, language: Language, exact: bool = True
) -> tuple[str, str]:
    """('2 December 2026', 'Wednesday, 2 December 2026, 09:19–10:51 (about 92
    minutes)') from the meeting's 'YYYY-MM-DD HH:MM' date and length in seconds.
    Without `exact` (an uploaded file, so the date is the upload time) the clock
    times are left out."""
    t = LABELS[language]
    try:
        start = datetime.strptime(date.strip()[:16], "%Y-%m-%d %H:%M")
        has_time = True
    except ValueError:
        try:
            start = datetime.strptime(date.strip()[:10], "%Y-%m-%d")
            has_time = False
        except ValueError:
            return date, date
    day = f"{start.day} {t['months'].split()[start.month - 1]} {start.year}"
    long = f"{t['days'].split()[start.weekday()]}, {day}"
    minutes = round(duration / 60)
    about = t["about"].format(n=minutes)
    if language == "en" and minutes == 1:
        about = "about 1 minute"
    if has_time and exact:
        long += f", {start:%H:%M}"
        if minutes:
            end = start + timedelta(seconds=duration)
            long += f"–{end:%H:%M} ({about})"
    elif minutes:
        long += f" ({about})"
    return day, long


def _cell(text: str) -> str:
    return " ".join(text.replace("|", "/").split()) or "-"


def _stamp(timestamp: str) -> str:
    return f" _({timestamp.strip()})_" if timestamp.strip() else ""


def minutes_markdown(
    m: Minutes,
    date: str,
    language: Language = "id",
    duration: float = 0.0,
    exact_time: bool = True,
) -> str:
    """Render minutes as simple Markdown (headings, bullets, bold, one table)."""
    t = LABELS[language]
    day, when = _when(date, duration, language, exact_time)

    def bullets(items: list[str]) -> list[str]:
        return [f"- {x}" for x in items] if items else [f"- {t['none']}"]

    people = ", ".join(
        f"{p.name} ({p.role})" if p.role.strip() else p.name for p in m.participants
    )
    lines = [f"# MoM – {m.title}", "", f"{t['date']}: {day}", ""]
    lines += [f"## {t['overview']}", "", m.overview.strip(), ""]
    lines += [f"## {t['details']}", "", f"- **{t['when']}:** {when}"]
    lines += [f"- **{t['participants']}:** {people or t['unknown']}"]
    lines += [f"- **{t['note']}:** {note}" for note in m.notes] + [""]
    for section in m.sections:
        lines += [f"## {section.heading}", ""]
        lines += [f"- {p.text}{_stamp(p.timestamp)}" for p in section.points] + [""]
    lines += [f"## {t['decisions']}", ""]
    lines += bullets([f"{d.decision}{_stamp(d.timestamp)}" for d in m.decisions])
    lines += ["", f"## {t['actions']}", ""]
    if m.action_items:
        lines += [
            f"| {t['action']} | {t['owner']} | {t['due']} |",
            "| --- | --- | --- |",
        ]
        lines += [
            f"| {_cell(a.task)} | {_cell(a.owner)} | {_cell(a.due)} |"
            for a in m.action_items
        ]
    else:
        lines += [f"- {t['none']}"]
    lines += [""]
    if m.open_questions:
        lines += [f"## {t['questions']}", ""] + bullets(m.open_questions) + [""]
    if m.next_steps:
        lines += [f"## {t['next']}", ""] + bullets(m.next_steps) + [""]
    if m.check_terms:
        lines += [f"## {t['check']}", ""] + bullets(m.check_terms)
        lines += ["", f"_{t['check_hint']}_", ""]
    return "\n".join(lines)
