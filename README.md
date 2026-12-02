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
