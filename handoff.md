# Handoff: where Notetaker stands

Last updated 2026-12-17, at version 0.3.1. This note says what exists, what was
measured, and what is still open. [CHANGELOG.md](CHANGELOG.md) lists what each
release changed; [docs/PLAN.md](docs/PLAN.md) is the original plan.

## The two apps

| | Python app | Rust app |
|---|---|---|
| Where | `src/notetaker/` | `app-rust/` |
| Runs on | Mac (Apple Silicon) | Windows 10/11, and Mac |
| Window | `Notetaker.app`, built by `macapp/make_app.sh` | Tauri 2 |
| Speech-to-text on the computer | MLX Whisper | whisper.cpp (`whisper-rs`, Metal on Mac) |
| Local address | `127.0.0.1:8765` | `127.0.0.1:8777` |
| Telling speakers apart | yes (`speakers.py`) | Windows only (`speakers.rs`) |

Both show the same page (`src/notetaker/static/index.html`), serve the same
`/api/...` endpoints, and keep their data in the same `~/Notetaker` folder
(meetings, glossary, settings, keys, models), so meetings made by one show up in
the other. The Python app is still the main Mac version. Both can also send the
recording to Google Gemini or Deepgram for speech-to-text (since 0.3.0).

## Checks

- **Python:** `pytest`, `ruff check .`, `ruff format --check .` and `mypy src`.
  GitHub runs them on every pull request and every push to `main`
  (`.github/workflows/python.yml`).
- **Rust:** `cargo test --release --lib` in `app-rust/`. GitHub runs it on a
  Windows machine and then builds the installer, whenever `app-rust/` or the page
  changes (`.github/workflows/windows.yml`). The Rust tests do not run on Mac or
  Linux in CI.

## How the Rust version is built

- **`store.rs`:** a port of `store.py`, with the same folder layout and files.
- **`audio.rs`:** decodes any file to 16 kHz mono with symphonia and resamples
  with rubato. It falls back to ffmpeg when it is installed.
- **`transcribe.rs`:** a port of the transcription pipeline: cut audio at pauses →
  detect the language per utterance → smooth the languages → pack same-language
  windows of about 30 s → decode each window with the language fixed → split into
  sentences → filter invented phrases and loops → remove echo → merge tracks.
  - Language detection uses only as much audio as needed. `whisper.cpp` keeps the
    last `audio_ctx` in the state, so a tiny run sets it. `audio_ctx` must be a
    multiple of 64, or Metal fails an assert.
  - Each utterance only picks between English and Indonesian; "ms", "jw" and "su"
    count as Indonesian.
- **`minutes.rs`:** the Claude Code and API key engines. The API key engine is a
  raw HTTP POST to `/v1/messages`, because there is no official Rust SDK.
- **`export.rs`:** Word export with docx-rs and PDF export with genpdf.
- **`gemini.rs`, `deepgram.rs`, `elevenlabs.rs`, `groq.rs`, `assemblyai.rs`, `gladia.rs`, `speechmatics.rs`:** speech-to-text in the cloud.
- **`recorder.rs`:** on Mac, the Swift recorder (the only way to record system
  sound there). On Windows, cpal for the microphone plus WASAPI loopback for the
  call sound.
- **`server.rs`, `pipeline.rs`:** the same endpoints as `app.py`, plus
  `/api/clipboard`. One transcription runs at a time.
- **`main.rs`:** the Tauri window.
- **`make_mac_app.sh`:** builds `Notetaker Rust.app` on a Mac without tauri-cli.

Page changes made for the Rust app: in-page `ask()`/`say()` dialogs replace
`confirm()`/`alert()`; `copyText()` falls back to `/api/clipboard`; the page
detects `window.__NOTETAKER_APP__` (adds the `tauri mac|win` classes); a
`#dragbar` strip moves the window.

The speech model is `ggml-large-v3-turbo-q8_0.bin` (about 870 MB), downloaded to
`~/Notetaker/models` on first start. `NOTETAKER_MODEL` overrides the model path.

## Measured on the Mac (2026-12-02)

On an 82 s practice meeting, on an M1 with 8 GB that was busy with other work:

- **Accuracy:** the Rust version is as good as the Python version. Every English
  and Indonesian line comes out as spoken.
- **Speed:** the Rust version is slower.

  | Version | Time for the 82 s meeting |
  |---|---|
  | Python / MLX | ~63 s |
  | Rust, q8_0 model | ~95 s |
  | Rust, f16 model | ~93 s |
  | Rust, q5_0 model | ~102–110 s |

  One 30 s encode took 7.4 s on Metal with the q5_0 model. Fewer threads, greedy
  decoding and flash-attention did not change it. q8_0 and f16 give identical
  text, slightly better than q5_0, so **q8_0 is the default**.
- The whole flow (upload → transcript → minutes with Claude Code → Word/PDF) took
  133 s for that meeting in the Rust app.

## Still open

- **Speed on Mac:** Rust is about 1.5 times slower than Python/MLX. The next idea
  is a Core ML encoder (`whisper-rs` has a `coreml` feature; it needs the
  `-encoder.mlmodelc` file). Measure when the Mac is idle.
- **Speakers in the Rust app on Mac:** not there, because the Mac package of
  sherpa-onnx is 366 MB.
- **Windows recording is new.** Long recordings were fixed in 0.3.1; it needs
  more testing with real meetings.
- **The Windows installer is not signed,** so Windows shows a SmartScreen warning.
- **PDF size:** about 3 MB from the Rust app, because genpdf embeds whole fonts.
- **Quitting while a meeting is processing** does not ask first in the Rust app.
- **Recording in the Rust app on Mac** has not been tested with a real meeting.

The last three were noted on 2026-12-02 and have not been checked again since.

## Kamus bawaan (3 Des 2026)
- `src/notetaker/static/kamus.json`: 4 bidang (energi, keuangan, it, kantor). Dipakai Python & Rust (include_str!).
- Pilihan bidang disimpan di `~/Notetaker/settings.json` → `"kamus"`. Default: kantor.
- Urutan istilah: istilah sendiri dulu, lalu kamus bergiliran. Hint ke model suara dipotong 420 karakter; Claude dapat daftar lengkap.
- API: GET/PUT `/api/glossary` (words + kamus), PUT `/api/kamus` `{ids}`.

## 3 Des 2026 (lanjutan)
- Release v0.1.0 di GitHub berisi installer Windows; README menunjuk ke `releases/latest`.
- Kamus otomatis dari judul: `keywords` per bidang di kamus.json; `detect_kamus`/`meeting_kamus` (Python & Rust). Kata ALL-CAPS harus persis.
- Cari rapat: GET `/api/search?q=` (judul, minutes.md, transcript.txt), kotak cari di sidebar, ⌘F.
- Hapus rekaman lama: setting `keep_recordings_days` (0/7/30/90), GET/PUT `/api/settings/recordings`, jalan tiap jam. Transkrip & notulen tetap.
- Email notulen: Export → Email… → POST `/api/email` {subject, body} membuka mailto di aplikasi email bawaan.
- Bedakan pembicara (Mac/Python saja): `src/notetaker/speakers.py` pakai sherpa-onnx, pyannote-segmentation-3-0 (int8) + 3D-Speaker CAM++ zh_en, threshold 0.8 (dites di WB Internal: 2 orang, 37 dtk untuk 4 menit). Model ~30 MB diunduh otomatis ke ~/Notetaker/models. Track "Me" tidak dibedakan. Nama dari user di meta `speakers`; PUT `/api/meetings/{id}/speakers`; menu More → Name the Speakers…
- Windows (Rust) juga membedakan pembicara: `app-rust/src/speakers.rs` lewat sherpa-rs-sys (static, khusus Windows; paket Mac-nya 366 MB jadi tidak dipakai). Notetaker Rust di Mac tidak punya fitur ini.
- Messy Reporter dihapus dari proyek.
