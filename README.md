# Notetaker

Records online, offline and hybrid meetings (or takes an existing recording) and
turns them into a transcript and Minutes of Meeting (MoM). Meetings can be in
English, Indonesian, or a mix of both. See [docs/PLAN.md](docs/PLAN.md) for the
roadmap.

**Start it:** open **Notetaker** from Applications, Launchpad or Spotlight. Your
browser opens the app. Quit it from the Dock (right-click → Quit) when you're done.

- First time on a new Mac: double-click `Start Notetaker.command` once (it sets
  everything up), then run `./macapp/make_app.sh` to put Notetaker.app in
  `~/Applications`. Run it again if this folder is moved.
- `Start Notetaker.command` also still works on its own.

1. Minutes are written through your Claude Code login (your Claude plan), so no
   key is needed. Prefer a key? Choose it under **Settings**.
2. Optional: add people's names and company terms under **Names & terms**.
3. Click **New meeting**:
   - **Record now**: pick **Offline** (microphone), **Online** (your mic + the
     call sound) or **Hybrid** (room mic + the call sound), then **Start recording**.
   - **Upload a recording**: drop in an audio or video file.
4. When it's ready, download the minutes as Word or PDF, or copy the text.

The first recording asks for permission: **Microphone**, and for Online/Hybrid
also **Screen & System Audio Recording** (only the sound is recorded). Allow them
for **Notetaker** (or **Terminal** if you used `Start Notetaker.command`), then
quit and reopen the app once.

Speech-to-text runs on your Mac (Apple Silicon), so the recording stays on the
computer. Only the transcript text is sent to Claude to write the minutes.
Meetings are saved in `~/Notetaker/meetings/`.

**Faster, more accurate speech-to-text (optional, Mac and Windows):** under
**Settings → Speech to text**, choose:

- **Google Gemini**: paste a Gemini key (from
  [aistudio.google.com](https://aistudio.google.com) → Get API key; a free key
  works, within Google's free limits).
- **Deepgram**: paste a Deepgram key (from
  [console.deepgram.com](https://console.deepgram.com) → API Keys; new accounts
  get free credit). With Gemini chosen and a Deepgram key saved, Deepgram takes
  over by itself when Gemini fails or its free limit is reached.
- **ElevenLabs** (Scribe): paste an ElevenLabs key (from
  [elevenlabs.io](https://elevenlabs.io) → Developers → API Keys, with Speech
  to Text allowed). The free plan covers a few hours of audio a month. The
  whole recording goes in one piece and ElevenLabs tells the speakers apart
  itself. With Gemini chosen and no Deepgram key, ElevenLabs is the backup.
- **Groq (Whisper large-v3)**: paste a Groq key (from
  [console.groq.com](https://console.groq.com) → API Keys). Free, and very
  fast; the free plan covers 30 minutes of audio an hour and 2 hours a day, so
  for a longer meeting Notetaker waits for the hourly limit to reset. Names &
  terms go along as a spelling hint; speakers are told apart on your computer.
- **AssemblyAI**: paste an AssemblyAI key (from
  [assemblyai.com](https://www.assemblyai.com) → Dashboard → API Keys; new
  accounts get free credit). The whole recording goes in one piece and
  AssemblyAI tells the speakers apart itself.
- **Gladia**: paste a Gladia key (from [app.gladia.io](https://app.gladia.io)
  → API Keys; new accounts get about 50 euro of free credit). On the free plan
  Gladia may train on the audio unless you switch it off under Settings → Data
  retention on gladia.io.
- **Speechmatics**: paste a Speechmatics key (from
  [portal.speechmatics.com](https://portal.speechmatics.com) → API Keys; new
  accounts get 100 dollars of free credit, no card needed).

Gladia and Speechmatics also get the whole recording in one piece, tell the
speakers apart themselves and get Names & terms as extra vocabulary. Gemini
uses Google's Gemini Transcribe 1 model; on Google's free plan the audio may
be used to improve Google's products.

The recording is then sent to Google or Deepgram, in pieces of up to 25
minutes; telling voices apart still happens on your computer (except with
ElevenLabs and AssemblyAI); Groq gets pieces of up to 10 minutes. Names & terms go
to Deepgram, ElevenLabs and AssemblyAI as key terms; Gemini can't use them together with timings, but
Claude still uses them when writing the minutes. Choose **On this computer**
for meetings that must stay private. On the Mac, after updating Notetaker,
start it once with `Start Notetaker.command` so it installs the new parts.

### Install on Windows

Notetaker also runs on Windows 10 and 11 (64-bit).

1. **Download the installer.** Open the
   [latest release](https://github.com/anjasharepoint25-cpu/notetaker/releases/latest)
   and click `Notetaker_x.y.z_x64-setup.exe` under **Assets**. No GitHub account
   needed.

   Newer test builds: signed in to GitHub, open the
   [Windows app builds](https://github.com/anjasharepoint25-cpu/notetaker/actions/workflows/windows.yml),
   click the newest green run → **Artifacts** → **Notetaker-Windows-installer**,
   and unzip it.
2. **Run the installer.** Double-click the `.exe`. If Windows shows
   **"Windows protected your PC"**, click **More info** → **Run anyway** (the app
   isn't signed with a paid certificate yet). Click through the setup.
3. **Open Notetaker** from the Start menu.
4. **Wait for the first-time download.** The first time it opens, Notetaker
   downloads its speech-to-text model (about 870 MB). Keep the internet on until it
   finishes. After that it works offline.
5. **Choose how the minutes are written** under **Settings**:
   - **Claude Code**: if Claude Code is installed and signed in on this PC, no key
     is needed.
   - **API key**: otherwise, paste your Anthropic API key.
6. **Allow the microphone** the first time you record: if Windows asks, click
   **Yes**. If nothing is recorded, open **Settings → Privacy & security →
   Microphone** and turn on **Let desktop apps access your microphone**.

Then use it the same way as on the Mac (steps 2–4 above): **New meeting** →
**Offline**, **Online** or **Hybrid** → **Start recording**, or upload a file.

Good to know:
- Speech-to-text runs on the PC's processor, so a long meeting can take a while on
  older laptops.
- **Online** and **Hybrid** record the computer's sound output (the call) as well
  as the microphone. Recording on Windows is new: please report problems in
  [Issues](https://github.com/anjasharepoint25-cpu/notetaker/issues).
- Meetings are saved in `C:\Users\<you>\Notetaker\meetings\`.
- To uninstall: **Settings → Apps → Installed apps → Notetaker → Uninstall**. Your
  meetings folder is kept.

---

## For developers

### Run from source

The Python app (the Mac version) needs Python 3.11 or newer. Speech-to-text on
the computer needs a Mac with Apple Silicon; on other computers the app still
starts, and uploads work with Gemini or Deepgram chosen under **Settings**.

```bash
git clone https://github.com/anjasharepoint25-cpu/notetaker.git
cd notetaker
python3 -m venv .venv
source .venv/bin/activate        # Windows: .venv\Scripts\activate
pip install -e ".[dev]"
notetaker                        # opens http://127.0.0.1:8765 in your browser
```

With [uv](https://docs.astral.sh/uv/) instead: `uv venv --python 3.13 .venv`,
then `uv pip install --python .venv/bin/python -e ".[dev]"`.

### Checks

Run these before opening a pull request. GitHub runs the same ones on every
pull request (see the **Python checks** workflow).

```bash
pytest                  # the tests
ruff check .            # style
ruff format --check .   # formatting (`ruff format .` fixes it)
mypy src                # types
```

### Rust version

The Rust/Tauri version (the Windows app, and a second Mac app) is in
[`app-rust/`](app-rust/). Test it with `cargo test --release --lib` in that
folder. [handoff.md](handoff.md) says where that work stands.
To time it on a recording: `cd app-rust && cargo run --release --example bench -- meeting.m4a --old-order`.
On a Mac it uses the Neural Engine for the speech model's encoder when
[`ggml-large-v3-turbo-encoder.mlmodelc.zip`](https://huggingface.co/ggerganov/whisper.cpp/blob/main/ggml-large-v3-turbo-encoder.mlmodelc.zip)
is unzipped into `~/Notetaker/models` (the first run after that is slow while macOS prepares it).

Contributions are welcome, please read [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT. See [LICENSE](LICENSE).
