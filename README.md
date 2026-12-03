# Notetaker Apps

## Meeting Notetaker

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

## Messy Reporter

Messy Reporter is a small Python utility for loading messy CSV or Excel files,
cleaning their structure, and generating clean JSON or Markdown reports.

## Features

- Reads `.csv`, `.xlsx`, and `.xlsm` files.
- Trims whitespace from string cells.
- Drops fully empty rows and columns.
- Normalizes column names to `snake_case`.
- Converts missing values to `null` in JSON output.
- Generates JSON or Markdown reports.
- Provides both a Python API and a command-line interface.

## Installation

```bash
python -m venv .venv
source .venv/bin/activate

pip install -r requirements.txt
pip install -e .
```

## Usage

### Python API

```python
from messy_reporter.core import ReportFormat, generate_report, save_report

report = generate_report("data/customers.csv")

save_report(
    report=report,
    output_path="reports/customers.json",
    output_format=ReportFormat.JSON,
)
```

### CLI

```bash
messy-reporter data/customers.csv reports/customers.md
messy-reporter data/customers.xlsx reports/customers.json --sheet-name 0
```

## Development

```bash
python -m venv .venv
source .venv/bin/activate

pip install -r requirements-dev.txt
pip install -e .

pytest
ruff check .
mypy src
```

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md)
before opening a pull request.

## License

This project is distributed under the MIT License. See [LICENSE](LICENSE).
