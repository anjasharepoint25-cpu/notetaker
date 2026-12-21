"""Tell speakers apart ("speaker diarization") with sherpa-onnx.

Each recording track is split into stretches of speech per voice; every
transcript line then gets the voice that talks most during it, as
"Speaker 1", "Speaker 2", … The user can rename them afterwards.
"""

from __future__ import annotations

import os
import tarfile
import tempfile
import urllib.request
from pathlib import Path

import numpy as np

from . import store
from .transcribe import SAMPLE_RATE, Segment

SEGMENTATION_URL = (
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/"
    "sherpa-onnx-pyannote-segmentation-3-0.tar.bz2"
)
EMBEDDING_URL = (
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/"
    "3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx"
)
# Tried on a real quiet Indonesian meeting: 0.7 split one voice in two,
# 0.8-0.9 found the two people. Lower = more speakers.
CLUSTER_THRESHOLD = 0.8
LABEL = "Speaker"


def _models() -> tuple[Path, Path]:
    root = store.home() / "models"
    return (
        root / "sherpa-onnx-pyannote-segmentation-3-0" / "model.int8.onnx",
        root / "3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx",
    )


def ensure_models() -> tuple[Path, Path]:
    """Download the two small models (about 30 MB) the first time."""
    segmentation, embedding = _models()
    segmentation.parent.parent.mkdir(parents=True, exist_ok=True)
    if not segmentation.exists():
        with tempfile.TemporaryDirectory(dir=segmentation.parent.parent) as tmp:
            archive = Path(tmp) / "seg.tar.bz2"
            urllib.request.urlretrieve(SEGMENTATION_URL, archive)  # noqa: S310 (fixed https URL)
            with tarfile.open(archive) as tar:
                tar.extractall(segmentation.parent.parent, filter="data")
    if not embedding.exists():
        part = embedding.with_suffix(".part")
        urllib.request.urlretrieve(EMBEDDING_URL, part)  # noqa: S310 (fixed https URL)
        part.rename(embedding)
    return segmentation, embedding


def find_turns(audio: np.ndarray) -> list[tuple[float, float, int]]:
    """(start, end, speaker number) for each stretch of speech."""
    import sherpa_onnx as so

    segmentation, embedding = ensure_models()
    threads = max(1, (os.cpu_count() or 2) - 1)
    config = so.OfflineSpeakerDiarizationConfig(
        segmentation=so.OfflineSpeakerSegmentationModelConfig(
            pyannote=so.OfflineSpeakerSegmentationPyannoteModelConfig(
                model=str(segmentation)
            ),
            num_threads=threads,
        ),
        embedding=so.SpeakerEmbeddingExtractorConfig(
            model=str(embedding), num_threads=threads
        ),
        clustering=so.FastClusteringConfig(
            num_clusters=-1, threshold=CLUSTER_THRESHOLD
        ),
        min_duration_on=0.3,
        min_duration_off=0.5,
    )
    diarizer = so.OfflineSpeakerDiarization(config)
    if diarizer.sample_rate != SAMPLE_RATE:
        raise ValueError("unexpected sample rate")
    result = diarizer.process(audio.astype(np.float32)).sort_by_start_time()
    return [(t.start, t.end, int(t.speaker)) for t in result]


def assign(
    segments: list[Segment], turns: list[tuple[float, float, int]], first: int = 1
) -> int:
    """Give each line the voice that talks most during it, numbering voices in
    the order they first speak, from `first`. Returns how many voices were used.
    Leaves the lines alone when there's only one voice."""
    numbers: dict[int, int] = {}
    picks: list[int | None] = []
    for seg in segments:
        overlap: dict[int, float] = {}
        for start, end, spk in turns:
            o = min(end, seg.end) - max(start, seg.start)
            if o > 0:
                overlap[spk] = overlap.get(spk, 0.0) + o
        if not overlap:  # nothing overlaps: take the nearest stretch
            near = min(
                turns,
                key=lambda t: min(abs(t[0] - seg.end), abs(t[1] - seg.start)),
                default=None,
            )
            picks.append(near[2] if near else None)
        else:
            picks.append(max(overlap, key=lambda k: overlap[k]))
    for p in picks:
        if p is not None and p not in numbers:
            numbers[p] = first + len(numbers)
    if len(numbers) < 2:
        return 0
    for seg, p in zip(segments, picks, strict=True):
        if p is not None:
            seg.speaker = f"{LABEL} {numbers[p]}"
    return len(numbers)


def renumber(segments: list[Segment], first: int = 1) -> int:
    """Name voices a cloud transcriber already told apart ("0:speaker_1")
    "Speaker 1", "Speaker 2", … in the order they first speak, from `first`.
    Returns how many voices were used; with only one, the lines get none."""
    numbers: dict[str, int] = {}
    for seg in segments:
        if seg.speaker and seg.speaker not in numbers:
            numbers[seg.speaker] = first + len(numbers)
    for seg in segments:
        seg.speaker = (
            f"{LABEL} {numbers[seg.speaker]}"
            if len(numbers) > 1 and seg.speaker
            else ""
        )
    return len(numbers) if len(numbers) > 1 else 0


def label_track(audio: np.ndarray, segments: list[Segment], first: int = 1) -> int:
    """Find the voices in one track and label its lines. Never fails the
    meeting: on any problem the lines simply stay without speakers."""
    if not segments:
        return 0
    try:
        return assign(segments, find_turns(audio), first)
    except Exception:  # noqa: BLE001 (speakers are a bonus, not essential)
        return 0
