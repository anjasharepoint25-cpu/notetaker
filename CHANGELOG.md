# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- The Windows build also makes a Microsoft Store package (`.msix`), which
  Microsoft signs for free (see `docs/windows-code-signing.md`).
- A privacy policy, `PRIVACY.md`.

## [0.4.0] - 2026-12-22

### Changed

- Gemini transcribes with Google's newer Gemini Transcribe 1 model (it
  replaces gemini-3.5-transcribe; same requests).

### Fixed

- Windows: writing minutes with a Claude Code login installed through npm
  failed with "batch file arguments are invalid". The app now runs the
  `claude.exe` behind npm's `claude.cmd` directly.

### Added

- Publishing a release on GitHub builds the Windows installer and the Mac
  disk image and attaches both to the release.
- ElevenLabs Scribe (`scribe_v3`) as a speech-to-text choice under Settings,
  on Mac (Python) and Windows/Mac (Rust). Works with a free ElevenLabs key. It
  runs in Indonesian, gets Names & terms as key terms (top 50), and tells the
  speakers apart itself, so the recording goes in one piece. Misheard terms
  are fixed afterwards as for the other transcribers. With Gemini chosen and
  no Deepgram key saved, ElevenLabs takes over when Gemini fails.
- Groq (Whisper large-v3) as a speech-to-text choice, on both apps. Free key,
  very fast; pieces of 10 minutes in Indonesian with Names & terms as a
  spelling hint. When the free hourly limit (30 minutes of audio) is reached,
  Notetaker waits as long as Groq asks and carries on. Speakers are told apart
  on the computer as with Whisper.
- Gladia and Speechmatics as speech-to-text choices, on both apps. Both give
  new accounts free credit, run in Indonesian, tell the speakers apart
  themselves and get Names & terms as extra vocabulary.
- AssemblyAI as a speech-to-text choice, on both apps (new accounts get free
  credit). The newest model with Universal-2 as fallback, Indonesian, Names &
  terms as key terms (sent again without them if refused), and its own
  speaker labels; the recording goes in one piece.
- Misheard names and terms are fixed in the transcript before the minutes are
  written, on Mac (Python) and Windows/Mac (Rust), for every transcriber:
  spelled-out acronyms ("R U P T L", "er u pe te el" -> RUPTL), a term with
  letters stuck to it ("RUPTLENG" -> RUPTL), and lost capitals (pln -> PLN,
  kwh -> kWh, git hub -> GitHub). Ordinary words are left alone.
- Names & Terms can teach how a term gets misheard:
  `RUPTL = ruptel, rup tl`. The speech model and the minutes only get the
  right spelling.
- A new "Pemerintahan & Regulasi" dictionary, about 80 more energy, finance
  and IT terms, and known mishearings for some of them.
- `python -m notetaker.evaluate` measures word error rate and how many terms
  came out right, against a hand-corrected transcript (see `tests/eval`).
- Windows: choose which microphone to record from on the New Meeting page. If it
  isn't plugged in when you start, Notetaker uses the default and says so.
- Windows build: the installer is signed automatically once a code-signing
  certificate is set up (see `docs/windows-code-signing.md`).
- Rust app on the Mac: tells speakers apart, like the Windows and Python
  versions (sherpa-onnx, built into the app).
- Rust app on the Mac: can run the speech model's encoder on the Neural Engine
  (Core ML) when `ggml-large-v3-turbo-encoder.mlmodelc` is in
  `~/Notetaker/models`. Without that file nothing changes.
- `app-rust/examples/bench.rs` and a "Mac speed check" workflow that time the
  slow steps.

### Changed

- The speech model gets your own terms first, then hard dictionary terms
  (acronyms, names), and plain words it already knows last, since it only
  reads the top of the list.
- Rust app: recognising the languages is faster. Utterances of the same
  length are done together, so the speech model changes its input size at
  most 6 times instead of once for almost every utterance. The text is the
  same as before.
- Deepgram now uses its Indonesian mode instead of the mixed-language one. On
  a test meeting it split sentences properly and heard more words right,
  while English words in between still came through.

### Fixed

- Windows: in Online and Hybrid meetings the call's sound stayed in step with
  the microphone only while something was playing; Windows sends nothing from
  the computer's sound during silence, so the transcript times drifted. Gaps
  are now filled with silence.
- Windows: unplugging the microphone or headset no longer ends the sound for the
  rest of the meeting. Notetaker switches to another device and switches back,
  and it follows the computer's sound when you change between speakers and
  headphones.
- Windows: a full disk is reported during the meeting instead of losing the rest
  silently, and the recording files are kept readable every few seconds, so a
  crash or power cut keeps what was recorded.
- Windows: a microphone that sends only silence (muted, or blocked in Windows
  privacy settings) is reported during the meeting.
- Windows: microphones in less common sound formats (24- or 32-bit, 8-bit) can
  record.
- In Deepgram's Indonesian mode, ALL-CAPS terms from Names & terms that come
  back with extra letters ("RUPTLENG") are set back to the term ("RUPTL").

## [0.3.1] - 2026-12-08

### Fixed

- Windows: long recordings were cut short (around 1.5 hours with some
  microphones). The recording was saved in the microphone's own large format,
  and past 4 GB the WAV file's length wrapped round. Recordings are now saved
  as mono 16-bit (about 12 hours fit at 48 kHz), with a warning if a
  recording ever reaches the limit.
- Windows: recordings that already went past 4 GB are read in full again:
  upload the meeting's `.wav` file to transcribe all of it.

## [0.3.0] - 2026-12-07

### Added

- Mac and Windows: optional speech-to-text in the cloud (Settings → Speech to
  text), faster and usually more accurate than Whisper on the computer:
  - **Google Gemini 3.5 Transcribe** (works with a free Gemini key).
  - **Deepgram Nova-3**, which also takes over automatically when Gemini fails
    or its free limit is reached (if a Deepgram key is saved). Names & terms
    are sent to Deepgram as key terms.
  - Long meetings are sent in pieces of up to 25 minutes. Telling voices apart
    still happens on the computer. Whisper on the computer stays the default.
- Mac: `Start Notetaker.command` installs new Python parts after an update.

### Fixed

- PDF export failed when the Arial font wasn't found and the minutes had
  bullet points.

## [0.2.1] - 2026-12-07

### Fixed

- Windows: Notetaker could close itself when it started transcribing, on PCs
  without AVX-512. The speech engine is now built for any PC with AVX2.

### Added

- Windows: a log file at `Notetaker\notetaker.log` in your user folder, to help
  find problems.

## [0.1.0] - 2026-12-03

### Added

- Record offline, online and hybrid meetings, or upload a recording.
- Transcripts in English, Indonesian or a mix, made on your own computer.
- Minutes of Meeting written by Claude, exported as Word, PDF or Markdown.
- Names & Terms with built-in dictionaries per field.
- Search across meetings, emailing the minutes, and deleting old recordings.
- Mac app (Python) and a Rust/Tauri version for Mac and Windows.
