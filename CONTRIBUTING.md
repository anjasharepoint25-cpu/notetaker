# Contributing

Thanks for your interest in contributing to Notetaker.

## Local Setup

```bash
python -m venv .venv
source .venv/bin/activate

pip install -e ".[dev]"
```

## Quality Checks

Before opening a pull request, run:

```bash
pytest
ruff check .
ruff format --check .
mypy src
```

GitHub runs the same checks on every pull request.

## Measuring Accuracy

`tests/eval` holds the cases misheard names and terms are checked against
(`term_cases.json`, used by both the Python and the Rust tests) and a sample
meeting. To measure a real meeting, put the transcript Notetaker made next to
a hand-corrected copy, as `<name>.hyp.txt` and `<name>.ref.txt`, and run:

```bash
python -m notetaker.evaluate path/to/folder --kamus energi,kantor
```

It prints the word error rate and the share of terms spelled right, before
and after Names & Terms fix the transcript. Keep real recordings and
transcripts out of the repository unless everyone in them agreed.

## Pull Requests

- Keep changes focused and documented.
- Add or update tests for behavior changes.
- Prefer small pull requests over broad rewrites.
- Use clear commit messages.

## Reporting Bugs

Please include:

- The command or code you ran.
- The input file type and a minimal sample, if possible.
- The full error message and traceback.
- Your Python version and operating system.
