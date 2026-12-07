# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Mac: optional speech-to-text with Google Gemini 3.5 Transcribe
  (Settings → Speech to text). Faster and usually more accurate than Whisper,
  but the recording is sent to Google. Whisper on the Mac stays the default.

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
