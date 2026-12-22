"""Run a meeting through: transcribe -> write MoM -> export files."""

from __future__ import annotations

import json
import threading
import traceback
from datetime import datetime
from pathlib import Path

from . import speakers, store
from .assemblyai import AssemblyAIError, transcribe_assemblyai
from .claude_code import generate_minutes_via_claude_code
from .deepgram import DeepgramError, transcribe_deepgram
from .elevenlabs import ElevenLabsError, transcribe_elevenlabs
from .export import to_docx, to_pdf
from .gemini import GeminiError, transcribe_gemini
from .gladia import GladiaError, transcribe_gladia
from .groq import GroqError, transcribe_groq
from .minutes import Language, MinutesError, generate_minutes, minutes_markdown
from .speechmatics import SpeechmaticsError, transcribe_speechmatics
from .terms import Corrector
from .transcribe import (
    ProgressFn,
    Segment,
    load_audio,
    merge_tracks,
    normalize,
    remove_echo,
    transcribe,
    transcript_text,
)

_transcribe_lock = threading.Lock()  # one transcription at a time (memory-heavy)


def save_minutes(meeting_id: str, markdown: str) -> None:
    folder = store.meeting_dir(meeting_id)
    (folder / "minutes.md").write_text(markdown, encoding="utf-8")
    to_docx(markdown, folder / "minutes.docx")
    to_pdf(markdown, folder / "minutes.pdf")


def write_minutes(meeting_id: str, language: Language) -> None:
    meta = store.read_meta(meeting_id)
    folder = store.meeting_dir(meeting_id)
    transcript = (folder / "transcript.txt").read_text(encoding="utf-8")
    # newly added Names & terms also fix older transcripts when rewriting
    transcript = store.term_corrector(meta).fix(transcript)
    store.update_meta(
        meeting_id,
        status="minutes",
        progress=0.0,
        message="Writing the minutes…",
        language=language,
        error=None,
    )
    # use the newest Names & terms too, so fixing a name and rewriting works
    glossary = store.combined_glossary(meta)
    if store.read_engine() == "claude_code":
        minutes = generate_minutes_via_claude_code(
            transcript, meta["title"], language, glossary
        )
    else:
        minutes = generate_minutes(
            transcript,
            meta["title"],
            language,
            glossary,
            api_key=store.read_api_key(),
        )
    (folder / "minutes.json").write_text(
        minutes.model_dump_json(indent=2), encoding="utf-8"
    )
    save_minutes(
        meeting_id,
        minutes_markdown(
            minutes,
            meta["date"],
            language,
            float(meta.get("duration") or 0),
            exact_time=not meta.get("source_file"),  # uploads: date is upload time
        ),
    )
    store.update_meta(meeting_id, status="done", progress=1.0, message="Ready")


Track = tuple[Path, str]  # (audio file, source label such as "Room" or "")


def speech_to_text(
    meeting_id: str, path: str, glossary: list[str], progress: ProgressFn
) -> list[Segment]:
    """Whisper on this computer or one of the cloud services, as chosen in
    Settings. When Gemini fails (e.g. its free limit is
    reached), Deepgram takes over if its key is saved, otherwise ElevenLabs if
    its key is."""
    choice = store.read_transcriber()

    def deepgram() -> list[Segment]:
        store.update_meta(meeting_id, transcribed_with="deepgram")
        return transcribe_deepgram(path, store.read_deepgram_key(), glossary, progress)

    def elevenlabs() -> list[Segment]:
        store.update_meta(meeting_id, transcribed_with="elevenlabs")
        return transcribe_elevenlabs(
            path, store.read_elevenlabs_key(), glossary, progress
        )

    if choice == "deepgram":
        return deepgram()
    if choice == "elevenlabs":
        return elevenlabs()
    if choice == "groq":
        store.update_meta(meeting_id, transcribed_with="groq")
        return transcribe_groq(path, store.read_groq_key(), glossary, progress)
    if choice == "gladia":
        store.update_meta(meeting_id, transcribed_with="gladia")
        return transcribe_gladia(path, store.read_gladia_key(), glossary, progress)
    if choice == "speechmatics":
        store.update_meta(meeting_id, transcribed_with="speechmatics")
        return transcribe_speechmatics(
            path, store.read_speechmatics_key(), glossary, progress
        )
    if choice == "assemblyai":
        store.update_meta(meeting_id, transcribed_with="assemblyai")
        return transcribe_assemblyai(
            path, store.read_assemblyai_key(), glossary, progress
        )
    if choice == "gemini":
        try:
            segs = transcribe_gemini(path, store.read_gemini_key(), progress=progress)
            store.update_meta(meeting_id, transcribed_with="gemini")
            return segs
        except GeminiError as exc:
            backup = (
                ("Deepgram", deepgram)
                if store.read_deepgram_key()
                else ("ElevenLabs", elevenlabs)
                if store.read_elevenlabs_key()
                else None
            )
            if backup is None:
                raise
            store.update_meta(
                meeting_id,
                gemini_problem=str(exc),
                message=f"Gemini didn't work, so {backup[0]} takes over…",
            )
            return backup[1]()
    store.update_meta(meeting_id, transcribed_with="local")
    return transcribe(path, glossary, progress=progress)


def process(meeting_id: str, tracks: list[Track], language: Language) -> None:
    folder = store.meeting_dir(meeting_id)
    meta = store.read_meta(meeting_id)
    try:
        store.update_meta(
            meeting_id,
            status="waiting",
            message="Waiting for another meeting to finish…",
        )
        tracks = [(p, label) for p, label in tracks if p.exists() and p.stat().st_size]
        if not tracks:
            store.update_meta(meeting_id, status="error", error="Nothing was recorded.")
            return
        per_track: dict[str, list[Segment]] = {}
        with _transcribe_lock:
            store.update_meta(
                meeting_id,
                status="transcribing",
                progress=0.0,
                message="Preparing the audio…",
            )
            for n, (path, label) in enumerate(tracks):

                def progress(fraction: float, message: str, n: int = n) -> None:
                    overall = (n + fraction) / len(tracks)
                    store.update_meta(
                        meeting_id, progress=round(overall, 3), message=message
                    )

                segs = speech_to_text(
                    meeting_id, str(path), store.speech_glossary(meta), progress
                )
                for seg in segs:
                    seg.source = label
                per_track[label] = segs
            # tell voices apart; "Me" is only the person recording
            store.update_meta(meeting_id, message="Recognizing speakers…")
            first = 1
            for path, label in tracks:
                segs = per_track.get(label) or []
                if label == "Me":
                    for seg in segs:
                        seg.speaker = ""
                elif any(seg.speaker for seg in segs):  # told apart in the cloud
                    first += speakers.renumber(segs, first)
                elif segs:
                    audio = normalize(load_audio(str(path)))
                    first += speakers.label_track(audio, segs, first)
        if "Online" in per_track:
            for local in ("Room", "Me"):
                if local in per_track:
                    per_track[local] = remove_echo(
                        per_track[local], per_track["Online"]
                    )
        segments = merge_tracks(list(per_track.values()))
        fix_terms(segments, store.term_corrector(meta))
        save_transcript(meeting_id, segments)
        if not segments:
            store.update_meta(
                meeting_id,
                status="error",
                error="No speech was found in this recording.",
            )
            return
        write_minutes(meeting_id, language)
    except (
        MinutesError,
        GeminiError,
        DeepgramError,
        ElevenLabsError,
        GroqError,
        AssemblyAIError,
        GladiaError,
        SpeechmaticsError,
    ) as exc:
        store.update_meta(meeting_id, status="error", error=str(exc))
    except Exception as exc:  # show any failure on screen instead of hanging
        (folder / "error.log").write_text(traceback.format_exc(), encoding="utf-8")
        store.update_meta(
            meeting_id, status="error", error=f"Something went wrong: {exc}"
        )


def fix_terms(segments: list[Segment], corrector: Corrector) -> int:
    """Put misheard names and terms right; returns how many lines changed."""
    changed = 0
    for seg in segments:
        fixed = corrector.fix(seg.text)
        if fixed != seg.text:
            seg.text = fixed
            changed += 1
    return changed


def start_processing(meeting_id: str, tracks: list[Track], language: Language) -> None:
    store.update_meta(meeting_id, status="queued", message="Starting…", error=None)
    threading.Thread(
        target=process, args=(meeting_id, tracks, language), daemon=True
    ).start()


def save_transcript(meeting_id: str, segments: list[Segment]) -> None:
    folder = store.meeting_dir(meeting_id)
    (folder / "transcript.json").write_text(
        json.dumps([s.to_dict() for s in segments], ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    names = store.read_meta(meeting_id).get("speakers") or {}
    (folder / "transcript.txt").write_text(
        transcript_text(segments, names), encoding="utf-8"
    )
    duration = segments[-1].end if segments else 0.0
    languages = sorted({s.language for s in segments if s.language})
    store.update_meta(meeting_id, duration=duration, languages=languages)


def create_meeting(
    title: str, filename: str, data_path: Path, language: Language, glossary: list[str]
) -> str:
    """Register an uploaded recording and start processing it in the background."""
    title = title.strip() or Path(filename).stem or "Meeting"
    meeting_id = store.new_meeting_id(title)
    folder = store.meeting_dir(meeting_id)
    folder.mkdir(parents=True, exist_ok=False)
    suffix = Path(filename).suffix.lower()[:8] or ".audio"
    audio_path = folder / f"recording{suffix}"
    data_path.replace(audio_path)
    store.write_meta(
        meeting_id,
        {
            "id": meeting_id,
            "title": title,
            "date": datetime.now().strftime("%Y-%m-%d %H:%M"),
            "source_file": filename,
            "language": language,
            "glossary": glossary,
            "status": "queued",
            "progress": 0.0,
            "message": "Starting…",
            "error": None,
        },
    )
    start_processing(meeting_id, [(audio_path, "")], language)
    return meeting_id


def regenerate(meeting_id: str, language: Language) -> None:
    def run() -> None:
        try:
            write_minutes(meeting_id, language)
        except MinutesError as exc:
            store.update_meta(meeting_id, status="error", error=str(exc))
        except Exception as exc:
            store.update_meta(
                meeting_id, status="error", error=f"Something went wrong: {exc}"
            )

    threading.Thread(target=run, daemon=True).start()


def rename_speakers(meeting_id: str, names: dict[str, str]) -> None:
    """Save the user's names for "Speaker 1", "Speaker 2", … and rewrite the
    transcript with them (the minutes follow on "Rewrite minutes")."""
    folder = store.meeting_dir(meeting_id)
    data = json.loads((folder / "transcript.json").read_text(encoding="utf-8"))
    segments = [
        Segment(**{k: v for k, v in d.items() if k in Segment.__dataclass_fields__})
        for d in data
    ]
    labels = {s.speaker for s in segments if s.speaker}
    clean = {k: v.strip()[:60] for k, v in names.items() if k in labels and v.strip()}
    store.update_meta(meeting_id, speakers=clean)
    (folder / "transcript.txt").write_text(
        transcript_text(segments, clean), encoding="utf-8"
    )
