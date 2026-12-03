# Handoff: Notetaker in Rust (Mac + Windows)

Paused on 2026-12-02 at the user's request. This note says where the work stands and what is next.

## Goal

Rewrite Notetaker in Rust so it runs on **Mac and Windows**. The plan:

- **Window:** Tauri 2. It shows the existing page (`src/notetaker/static/index.html`) unchanged.
- **Engine:** Rust, serving the same `/api/...` endpoints as the Python version, so the page needs almost no changes.
- **Data:** the same `~/Notetaker` folder (meetings, glossary, settings, key), so old meetings still show up.

The Python app keeps working and stays the one the user uses: `~/Applications/Notetaker.app`, built by `macapp/make_app.sh`.

## Done so far (in `app-rust/`)

- **Tools installed** (the user approved this):
  - Rust 1.100 through Homebrew's `rustup`. Put `/opt/homebrew/opt/rustup/bin` on PATH before using `cargo`.
  - CMake, through Homebrew.
- **Speech model** (the user approved this):
  - Downloaded `~/Notetaker/models/ggml-large-v3-turbo-q5_0.bin` (574 MB).
  - The old, unused `whisper-large-v3-mlx` cache was deleted. It was only 20 KB (an incomplete download), so it freed no space. About 14 GB was free at the time.
- **`Cargo.toml`** declares these dependencies; they are fetched, and not every one compiles yet:
  - Tauri 2.13, axum 0.8, whisper-rs 0.15.1 (with Metal on Mac)
  - symphonia 0.5.5 (includes CAF), rubato 0.16
  - cpal 0.16, hound, reqwest, docx-rs, genpdf, arboard, window-vibrancy, strsim
- **Config and icons:** `tauri.conf.json`, `build.rs`, and `icons/` (png, icns, ico) are made.
- **`src/store.rs`:** a port of `store.py`, with the same folder layout and files.
- **`src/audio.rs`:** decodes any file to 16 kHz mono with symphonia and resamples with rubato. It falls back to ffmpeg when it is installed.
- **`src/transcribe.rs`:** a full port of the transcription pipeline:
  - cut audio at pauses → detect the language per utterance → smooth the languages → pack same-language windows of about 30 s → decode each window with the language fixed → split into sentences → filter invented phrases and loops → remove echo → merge tracks.
  - Language detection uses only as much audio as needed. `whisper.cpp` keeps the last `audio_ctx` in the state, so a tiny run sets it. `audio_ctx` must be a multiple of 64, or Metal fails an assert. Each utterance only picks between English and Indonesian; "ms", "jw" and "su" count as Indonesian.
  - The 5 unit tests pass: `cargo test --release --lib`.
- **Two developer tools** in `src/bin/`:
  - `try_transcribe`: run `try_transcribe <file> [glossary words…]`.
  - `bench`: times the encoder.

## Results so far

- **Accuracy:** on `meeting2.m4a`, the 82 s practice meeting, the result is as good as the Python version. Every English and Indonesian line comes out as spoken.
- **Speed:** slower than Python on this M1 with 8 GB, which was heavily loaded by OneDrive:

  | Version | Time for the 82 s meeting |
  |---|---|
  | Rust | ~102–110 s |
  | Python / MLX | ~63 s |

  The cause is measured: one 30 s encode takes **7.4 s** on Metal with the q5_0 model. Fewer threads, greedy decoding and flash-attention did not change it.

## Update (continued 2026-12-02)

Written and compiling:

- `minutes.rs`: Claude Code and API key engines.
- `export.rs`: Word and PDF export.
- `pipeline.rs`: processing.
- `recorder.rs`:
  - Mac: the Swift recorder.
  - Windows: cpal + WASAPI loopback. This code is untested.
- `server.rs`: the same endpoints on port 8777, plus `/api/clipboard`.
- `main.rs`: the Tauri window.

Page changes:

- In-page `ask()`/`say()` dialogs replace `confirm()`/`alert()`.
- `copyText()` falls back to `/api/clipboard`.
- Detects `window.__NOTETAKER_APP__` (adds the `tauri mac|win` classes).
- Adds a `#dragbar` strip for moving the window.

`app-rust/make_mac_app.sh` builds `~/Applications/Notetaker Rust.app` without tauri-cli.

Tested on Mac:

- The upload → transcript → minutes (Claude Code) → Word/PDF flow works end to end: 133 s for meeting2, including the minutes.
- The window opens with the right look. The delete dialog works.

Model choice:

| Model | Time for meeting2 |
|---|---|
| q5_0 | 107 s |
| q8_0 | 95 s |
| f16 | 93 s |

q8_0 and f16 give identical text, slightly better than q5_0. **q8_0 is now the default.** The q5_0 and f16 files were deleted. `NOTETAKER_MODEL` overrides the model path.

Still to do:

- Speed: Python/MLX takes 63 s, against about 95 s for Rust. A Core ML encoder is the next idea.
- The PDF is about 3 MB because genpdf embeds the whole fonts.
- Recording in the Rust app has not been tested with a real meeting.
- Ask before quitting while a meeting is processing.
- Build and test on Windows (needs a Windows PC or CI).

## Next steps (original list; 2–7 are now done, see above)

1. **Speed.** Try these and keep the fastest that stays accurate:
   - The f16 turbo model `ggml-large-v3-turbo.bin` (~1.6 GB). Quantized q5_0 can be slower on Metal. Ask before downloading it.
   - The Core ML encoder (`whisper-rs` has a `coreml` feature; it needs the `-encoder.mlmodelc` file).
   - Run `bench` when the Mac is idle.
2. **`minutes.rs`:**
   - Port the prompt, schema and markdown from `minutes.py`.
   - Claude Code engine: same `claude -p` arguments as `claude_code.py`.
   - API key engine: raw HTTP POST to `/v1/messages`.
     - Headers: `anthropic-version: 2026-10-21` and `x-api-key`.
     - Body: `model: claude-opus-5-5`, `output_config: { effort: "high", format: { type: "json_schema", schema } }`.
     - Read the `text` block of the response. There is no official Rust SDK, so raw HTTP is the documented way.
3. **`export.rs`:** Word export with docx-rs and PDF export with genpdf. Use Arial from macOS or `C:\Windows\Fonts\arial.ttf` on Windows.
4. **`pipeline.rs` and `server.rs`:**
   - Same endpoints as `app.py`, on port 8777 so it doesn't clash with the Python app on 8765.
   - Run one transcription at a time.
   - On start, mark meetings that were still busy as errors.
5. **`recorder.rs`:**
   - Mac: keep using the Swift recorder `bin/notetaker-recorder`, the only way to record system sound there.
   - Windows: cpal microphone plus WASAPI loopback (an input stream on the output device), written to WAV with hound, with the same level and warning events.
6. **`main.rs`:**
   - A Tauri window that loads `http://127.0.0.1:8777`.
   - Mac: overlay title bar and sidebar vibrancy. Windows: Mica.
   - An init script adds the `app` class to the page (it currently checks `window.webkit.messageHandlers.copy`).
   - Set `drag_drop_enabled(false)` so file drops reach the page.
   - Handle downloads with `on_download`.
7. **Page changes:**
   - Replace `confirm()` and `alert()` with in-page sheets, because they may not work in Tauri's webview.
   - Make Copy fall back to a backend `/api/clipboard` (using arboard).
8. **Windows build:** needs a Windows PC (or CI) to build and test, especially recording. Ask the user what they have.

## Where things are

- Work happens in the worktree `.claude/worktrees/hybrid-meeting-notetaker-plan-1835de/`. Files are copied with rsync to the main folder `~/Notetaker Apps /`. The git repo is the home folder, so don't use git there.
- Test recordings are in the session scratchpad (`sample/meeting2.m4a`, `usertest/mic.caf`). They may be gone after a restart; ask the user for a recording if so.
- `app-rust/target/` is the build folder (1.3 GB). It is safe to delete, and Cargo rebuilds it.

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
