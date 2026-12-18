"""Speech-to-text for English, Indonesian, and mixed (code-switched) audio.

Whisper picks one language per 30-second window. If a window holds both an
English and an Indonesian speaker, Whisper *translates* one of them instead of
writing it down as spoken (we saw this in testing, including wrong numbers).
So we cut the audio at pauses into utterances, pack them into windows, and
only when a window's language is unclear do each utterance separately.
"""

from __future__ import annotations

import difflib
import math
import re
import subprocess
from collections.abc import Callable
from dataclasses import asdict, dataclass
from typing import Any

import numpy as np

SAMPLE_RATE = 16_000
FRAME_SECONDS = 0.03
MIN_PAUSE_SECONDS = 0.3  # a pause at least this long ends an utterance
MIN_PIECE_SECONDS = 1.5  # shorter pieces are joined to the next one
MAX_PIECE_SECONDS = (
    30.0  # Whisper's window; longer stretches are cut at the quietest spot
)
DEFAULT_MODEL = "mlx-community/whisper-large-v3-turbo"

# Phrases Whisper tends to invent on silence or noise (from its training videos)
HALLUCINATIONS = (
    "thank you for watching",
    "thanks for watching",
    "terima kasih telah menonton",
    "terima kasih sudah menonton",
    "jangan lupa subscribe",
    "like and subscribe",
    "sampai jumpa di video",
    "subtitles by",
    "amara org",
)

MIXED_LANGUAGE_HINT = (
    "Rapat ini campuran Bahasa Indonesia dan English. "
    "Kita perlu follow up sama client minggu depan, oke? "
    "Let's finalize the timeline dulu."
)


@dataclass
class Segment:
    start: float
    end: float
    text: str
    language: str
    source: str = ""  # e.g. "Room", "Online", "Me" when several tracks are recorded
    speaker: str = ""  # e.g. "Speaker 2" when voices were told apart

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


ProgressFn = Callable[[float, str], None]


def load_audio(path: str) -> np.ndarray:
    """Decode any audio/video file to 16 kHz mono float32 using ffmpeg."""
    cmd = [
        "ffmpeg",
        "-nostdin",
        "-i",
        path,
        "-f",
        "s16le",
        "-ac",
        "1",
        "-ar",
        str(SAMPLE_RATE),
        "-",
    ]
    try:
        out = subprocess.run(cmd, capture_output=True, check=True).stdout
    except FileNotFoundError as exc:
        raise RuntimeError("ffmpeg is not installed") from exc
    except subprocess.CalledProcessError as exc:
        msg = exc.stderr.decode(errors="ignore").strip().splitlines()[-1:]
        raise RuntimeError(f"Could not read the audio file: {' '.join(msg)}") from exc
    audio: np.ndarray = np.frombuffer(out, np.int16).astype(np.float32) / 32768.0
    return audio


def _frame_energy(audio: np.ndarray, sr: int) -> tuple[np.ndarray, int]:
    frame = max(int(FRAME_SECONDS * sr), 1)
    n = len(audio) // frame
    energy = np.sqrt((audio[: n * frame].reshape(n, frame) ** 2).mean(axis=1))
    return energy, frame


def normalize(audio: np.ndarray) -> np.ndarray:
    """Bring a quiet recording (mic far away or turned down) up to a normal
    level, so speech isn't mistaken for silence and the model needn't guess."""
    if audio.size == 0:
        return audio
    sample = np.abs(audio[:: max(1, audio.size // 200_000)])
    peak = float(np.quantile(sample, 0.999))  # ignore the loudest clicks
    gain = min(max(0.7 / peak, 1.0), 30.0) if peak > 1e-4 else 1.0
    if gain <= 1.05:
        return audio
    return np.clip(audio * gain, -1.0, 1.0).astype(np.float32)


def split_points(audio: np.ndarray, sr: int = SAMPLE_RATE) -> list[tuple[int, int]]:
    """Return (start, end) sample ranges, one per utterance, cut at pauses."""
    total = len(audio)
    if total == 0:
        return []
    energy, frame = _frame_energy(audio, sr)
    if len(energy) == 0:
        return [(0, total)]
    floor = float(np.percentile(energy, 10))  # background noise level
    loud = float(np.percentile(energy, 90))  # typical speech level
    quiet = energy < max(0.005, min(floor * 4, loud * 0.25))
    min_run = int(MIN_PAUSE_SECONDS / FRAME_SECONDS)

    cuts = [0]
    i = 0
    while i < len(quiet):
        if quiet[i]:
            j = i
            while j < len(quiet) and quiet[j]:
                j += 1
            if j - i >= min_run:
                cuts.append(((i + j) // 2) * frame)
            i = j
        else:
            i += 1
    cuts.append(total)

    # join pieces that are too short to recognise reliably
    merged: list[tuple[int, int]] = []
    pending = 0
    for a, b in zip(cuts, cuts[1:], strict=False):
        if b <= a:
            continue
        if (b - pending) < MIN_PIECE_SECONDS * sr and b != total:
            continue
        merged.append((pending, b))
        pending = b
    if pending < total:
        if merged:
            merged[-1] = (merged[-1][0], total)
        else:
            merged.append((0, total))

    # cut pieces that are too long at their quietest moment
    out: list[tuple[int, int]] = []
    max_len = int(MAX_PIECE_SECONDS * sr)
    for a, b in merged:
        while b - a > max_len:
            lo, hi = a + max_len // 2, a + max_len
            sub = energy[lo // frame : hi // frame]
            cut = lo + int(np.argmin(sub)) * frame if len(sub) else hi
            out.append((a, cut))
            a = cut
        out.append((a, b))
    return out


PROMPT_TERMS_CHARS = 420  # Whisper reads at most ~220 tokens of prompt


def build_prompt(glossary: list[str]) -> str:
    # Earlier text is deliberately left out: if it is in the other language,
    # it pushes Whisper to translate.
    parts = [MIXED_LANGUAGE_HINT]
    terms: list[str] = []
    for term in glossary:  # the first terms matter most: own terms, then dictionaries
        if len(", ".join(terms + [term])) > PROMPT_TERMS_CHARS:
            break
        terms.append(term)
    if terms:
        parts.append("Nama & istilah / Names & terms: " + ", ".join(terms) + ".")
    return " ".join(parts)


def pack_windows(
    ranges: list[tuple[int, int]],
    languages: list[str] | None = None,
    sr: int = SAMPLE_RATE,
) -> list[list[tuple[int, int]]]:
    """Group consecutive utterances (of the same language) into ~30 s windows."""
    limit = int((MAX_PIECE_SECONDS - 0.5) * sr)
    langs = languages or [""] * len(ranges)
    windows: list[list[tuple[int, int]]] = []
    previous = None
    for (start, end), lang in zip(ranges, langs, strict=True):
        if windows and lang == previous and end - windows[-1][0][0] <= limit:
            windows[-1].append((start, end))
        else:
            windows.append([(start, end)])
        previous = lang
    return windows


def smooth_languages(
    detected: list[tuple[str, float]], durations: list[float]
) -> list[str]:
    """Short or unsure bits ("uhh", "oke") take the language around them."""
    langs = [lang for lang, _ in detected]
    sure = [
        conf >= 0.8 and dur >= 2.5
        for (_, conf), dur in zip(detected, durations, strict=True)
    ]
    for i in range(len(langs)):
        if sure[i]:
            continue
        before = next((langs[j] for j in range(i - 1, -1, -1) if sure[j]), None)
        after = next((langs[j] for j in range(i + 1, len(langs)) if sure[j]), None)
        langs[i] = before or after or langs[i]
    return langs


def split_sentences(seg: Segment) -> list[Segment]:
    """Break a long segment into sentences, spreading its time over them."""
    parts = [p.strip() for p in re.split(r"(?<=[.!?])\s+", seg.text) if p.strip()]
    if len(parts) <= 1 or seg.end <= seg.start:
        return [seg]
    total = sum(len(p) for p in parts)
    out, t = [], seg.start
    for part in parts:
        dur = (seg.end - seg.start) * len(part) / total
        out.append(
            Segment(round(t, 2), round(t + dur, 2), part, seg.language, seg.source)
        )
        t += dur
    return out


SOUND_LABEL = re.compile(r"^\s*[*\[(♪].*[*\])♪]\s*$")  # *chewing*, [music], (laughs)


def is_hallucination(text: str) -> bool:
    low = _words(text)
    if not low or SOUND_LABEL.match(text):
        return True
    return any(phrase in low for phrase in HALLUCINATIONS)


class _Engine:
    """Whisper with two speeds of listening.

    The encoder (the slow part, ~6 s per 30 s slice on an M1) normally always
    works on 30 s. For guessing the language of one short sentence we feed it
    only that sentence, which is much cheaper and turned out very reliable.
    """

    def __init__(self, model_name: str, prompt: str) -> None:
        import mlx.core as mx
        from mlx_whisper.decoding import DecodingTask
        from mlx_whisper.tokenizer import get_tokenizer
        from mlx_whisper.transcribe import ModelHolder

        class _Task(DecodingTask):  # type: ignore[misc]
            def _get_audio_features(self, mel: Any) -> Any:
                return mel  # we always pass already-encoded audio

        self.mx = mx
        # Keep the GPU memory cache small: on an 8 GB Mac a growing cache pushes
        # the system into swapping, which made some steps take minutes.
        mx.set_cache_limit(256 * 1024 * 1024)
        self.Task = _Task
        self.model = ModelHolder.get_model(model_name, mx.float16)
        self.tokenizer = get_tokenizer(
            self.model.is_multilingual, num_languages=self.model.num_languages
        )
        self.prompt = prompt

    def encode(self, audio: np.ndarray, seconds: float = MAX_PIECE_SECONDS) -> Any:
        import mlx.nn as nn
        from mlx_whisper.audio import log_mel_spectrogram, pad_or_trim

        frames = int(min(seconds, MAX_PIECE_SECONDS) * 100) // 2 * 2
        mel = log_mel_spectrogram(audio, n_mels=self.model.dims.n_mels)
        mel = pad_or_trim(mel, frames, axis=-2).astype(self.mx.float16)[None]
        enc = self.model.encoder
        gelu = nn.gelu  # type: ignore[attr-defined, unused-ignore]
        x = gelu(enc.conv1(mel))
        x = gelu(enc.conv2(x))
        x = x + enc._positional_embedding[: x.shape[1]]
        for block in enc.blocks:
            x, _, _ = block(x)
        return enc.ln_post(x)

    def language(self, audio: np.ndarray) -> tuple[str, float]:
        mx = self.mx
        # round the length up to 5 s steps so the GPU sees only a few shapes
        seconds = min(5.0 * math.ceil((len(audio) / SAMPLE_RATE + 0.5) / 5.0), 30.0)
        features = self.encode(audio, seconds)
        tok = self.tokenizer
        logits = self.model.logits(mx.array([[tok.sot]]), features)[:, 0]
        mask = mx.full(logits.shape[-1], -mx.inf, dtype=mx.float32)
        mask[list(tok.all_language_tokens)] = 0.0
        probs = np.array(mx.softmax(logits + mask, axis=-1))[0]
        scores = dict(
            zip(
                tok.all_language_codes,
                (probs[t] for t in tok.all_language_tokens),
                strict=True,
            )
        )
        best = max(scores, key=lambda k: scores[k])
        return str(best), float(scores[best])

    def free(self) -> None:
        self.mx.clear_cache()

    def decode(self, features: Any, lang: str, timestamps: bool) -> Any:
        from mlx_whisper.decoding import DecodingOptions

        result = None
        for temperature in (0.0, 0.4):  # retry once if the first try loops/repeats
            options = DecodingOptions(
                language=lang,
                prompt=self.prompt,
                without_timestamps=not timestamps,
                temperature=temperature,
                fp16=True,
            )
            result = self.Task(self.model, options).run(features)[0]
            if result.compression_ratio <= 2.4 and result.avg_logprob >= -1.0:
                break
        return result

    def split_timestamps(self, result: Any, lang: str, offset: float) -> list[Segment]:
        tok = self.tokenizer
        segments: list[Segment] = []
        start: float | None = None
        text_tokens: list[int] = []

        def flush(end: float) -> None:
            text = tok.decode(text_tokens).strip()
            if text:
                begin = offset + (start or 0.0)
                segments.append(
                    Segment(round(begin, 2), round(offset + end, 2), text, lang)
                )

        for t in result.tokens:
            if t >= tok.timestamp_begin:
                time = (t - tok.timestamp_begin) * 0.02
                if start is None:
                    start = time
                else:
                    flush(time)
                    start, text_tokens = None, []
            elif t < tok.eot:
                text_tokens.append(t)
        if text_tokens:
            flush(start or 0.0)
        return segments


def _usable(result: Any, text: str) -> bool:
    if result.no_speech_prob > 0.6 and result.avg_logprob < -1.0:
        return False  # silence
    if result.compression_ratio > 2.4 or result.avg_logprob < -1.5:
        return False  # stuck repeating, or guessing
    return bool(re.search(r"\w", text)) and not is_hallucination(text)


def transcribe(
    path: str,
    glossary: list[str] | None = None,
    model: str = DEFAULT_MODEL,
    progress: ProgressFn | None = None,
) -> list[Segment]:
    """Transcribe a recording, keeping each language as it was spoken.

    1. Cut the audio at pauses into utterances.
    2. Detect each utterance's language with a cheap short listen.
    3. Write down runs of same-language utterances together, 30 s at a time,
       with the language fixed so nothing gets translated.
    """
    audio = normalize(load_audio(path))
    ranges = [
        (s, e)
        for s, e in split_points(audio)
        if np.abs(audio[s:e]).max(initial=0.0) >= 1e-3
    ]
    if not ranges:
        return []
    engine = _Engine(model, build_prompt(glossary or []))

    detected = []
    for i, (s, e) in enumerate(ranges):
        if progress and i % 5 == 0:
            progress(0.3 * i / len(ranges), "Recognising the languages…")
        detected.append(engine.language(audio[s:e]))
        if i % 10 == 9:
            engine.free()
    langs = smooth_languages(detected, [(e - s) / SAMPLE_RATE for s, e in ranges])

    windows = pack_windows(ranges, langs)
    lang_of = dict(zip(ranges, langs, strict=True))
    segments: list[Segment] = []
    for i, window in enumerate(windows):
        if progress:
            progress(
                0.3 + 0.7 * i / len(windows), f"Listening… {i + 1} of {len(windows)}"
            )
        w_start, w_end = window[0][0], window[-1][1]
        lang = lang_of[window[0]]
        engine.free()
        result = engine.decode(
            engine.encode(audio[w_start:w_end]), lang, timestamps=True
        )
        if not _usable(result, result.text):
            if len(window) == 1:
                continue
            # the whole slice went wrong: try each utterance on its own
            for s, e in window:
                r = engine.decode(engine.encode(audio[s:e]), lang, timestamps=False)
                if _usable(r, r.text.strip()):
                    segments.append(
                        Segment(
                            round(s / SAMPLE_RATE, 2),
                            round(e / SAMPLE_RATE, 2),
                            r.text.strip(),
                            lang,
                        )
                    )
            continue
        for seg in engine.split_timestamps(result, lang, w_start / SAMPLE_RATE):
            if re.search(r"\w", seg.text) and not is_hallucination(seg.text):
                segments.extend(split_sentences(seg))
    if progress:
        progress(1.0, "Transcription finished")
    return segments


def format_time(seconds: float) -> str:
    total = int(seconds)
    h, rem = divmod(total, 3600)
    m, s = divmod(rem, 60)
    return f"{h:d}:{m:02d}:{s:02d}" if h else f"{m:02d}:{s:02d}"


def transcript_text(
    segments: list[Segment], names: dict[str, str] | None = None
) -> str:
    """Plain-text transcript with timestamps, one line per segment. The tag is
    the speaker (with the user's name for them, if any), else the track."""
    names = names or {}

    def tag(seg: Segment) -> str:
        who = (names.get(seg.speaker) or "").strip() or seg.speaker or seg.source
        return f"[{who}] " if who else ""

    return "\n".join(
        f"[{format_time(seg.start)}] {tag(seg)}{seg.text}" for seg in segments
    )


def _words(text: str) -> str:
    return " ".join(re.findall(r"\w+", text.lower()))


def remove_echo(mic: list[Segment], system: list[Segment]) -> list[Segment]:
    """Drop microphone lines that are just the laptop speaker heard again.

    Without headphones, the microphone also picks up the online participants
    coming out of the speakers, so the same sentence would appear twice.
    """
    kept = []
    for m in mic:
        mw = _words(m.text)
        echo = False
        for s in system:
            if s.end < m.start - 3 or s.start > m.end + 3:
                continue
            sw = _words(s.text)
            if mw and sw and difflib.SequenceMatcher(None, mw, sw).ratio() > 0.6:
                echo = True
                break
            if mw and len(mw) > 12 and mw in sw:
                echo = True
                break
        if not echo:
            kept.append(m)
    return kept


def merge_tracks(tracks: list[list[Segment]]) -> list[Segment]:
    merged = [seg for track in tracks for seg in track]
    return sorted(merged, key=lambda seg: (seg.start, seg.source))
