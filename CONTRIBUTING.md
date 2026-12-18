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
