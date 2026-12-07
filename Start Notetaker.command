#!/bin/zsh
# Double-click this file to start Meeting Notetaker. Keep this window open while you use it.
cd "$(dirname "$0")"
if [ ! -x .venv/bin/python ]; then
  echo "First-time setup, this takes a few minutes…"
  command -v uv >/dev/null || { echo "Please install 'uv' first: https://docs.astral.sh/uv/"; read; exit 1; }
  command -v ffmpeg >/dev/null || { echo "Please install ffmpeg first (brew install ffmpeg)"; read; exit 1; }
  uv venv -q --python 3.13 .venv && uv pip install -q --python .venv/bin/python -e . && touch .venv/.installed
fi
if [ pyproject.toml -nt .venv/.installed ]; then
  echo "Updating Notetaker's parts…"
  uv pip install -q --python .venv/bin/python -e . && touch .venv/.installed
fi
if [ ! -x bin/notetaker-recorder ] || [ recorder/NotetakerRecorder.swift -nt bin/notetaker-recorder ]; then
  echo "Preparing the recorder…"
  mkdir -p bin
  swiftc -O -swift-version 5 -o bin/notetaker-recorder recorder/NotetakerRecorder.swift 2>/dev/null \
    || echo "Could not prepare the recorder (Apple's Command Line Tools are needed). Uploading files still works."
fi
echo "Meeting Notetaker is running at http://127.0.0.1:8765 — close this window to stop it."
exec .venv/bin/python -m notetaker.app
