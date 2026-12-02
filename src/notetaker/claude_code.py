"""Write minutes through the Claude Code app that is already logged in.

This uses the person's own Claude Code login (their Claude plan), so no
separate API key is needed. It runs `claude -p` with no tools, a fixed
system prompt, and a JSON schema so the answer comes back as structured data.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from .minutes import SYSTEM, Language, Minutes, MinutesError, build_prompt

MODEL = "opus"  # newest Opus that the installed Claude Code supports
TIMEOUT_SECONDS = 15 * 60

COMMON_PLACES = [
    Path.home() / ".local/bin/claude",
    Path.home() / ".claude/local/claude",
    Path("/opt/homebrew/bin/claude"),
    Path("/usr/local/bin/claude"),
]


def find_claude() -> str | None:
    found = shutil.which("claude")
    if found:
        return found
    for place in COMMON_PLACES:
        if place.exists() and os.access(place, os.X_OK):
            return str(place)
    return None


def _clean_env() -> dict[str, str]:
    """Run Claude Code as the logged-in user, not with any API key from here."""
    drop_prefixes = ("ANTHROPIC_", "CLAUDE_CODE_", "CLAUDE_AGENT_SDK")
    env = {k: v for k, v in os.environ.items() if not k.startswith(drop_prefixes)}
    env.pop("CLAUDECODE", None)
    return env


def friendly_error(text: str) -> str:
    low = text.lower()
    if "login" in low or "log in" in low or "authenticat" in low or "401" in low:
        return "Claude Code is not logged in. Open Claude Code, log in, then try again."
    if "limit" in low or "429" in low:
        return "Your Claude plan's usage limit was reached. Please try again later."
    if "does not support this model" in low or "claude update" in low:
        return "Claude Code needs an update. Update the Claude app, then try again."
    return f"Claude Code could not write the minutes: {text.strip()[:300]}"


def parse_result(stdout: str) -> Minutes:
    try:
        data: dict[str, Any] = json.loads(stdout)
    except json.JSONDecodeError as exc:
        raise MinutesError(friendly_error(stdout or "no answer")) from exc
    if data.get("is_error"):
        raise MinutesError(friendly_error(str(data.get("result", ""))))
    structured = data.get("structured_output")
    if structured is None:
        try:
            structured = json.loads(str(data.get("result", "")))
        except json.JSONDecodeError as exc:
            raise MinutesError("Claude's answer could not be read. Try again.") from exc
    try:
        return Minutes.model_validate(structured)
    except ValidationError as exc:
        raise MinutesError("Claude's answer could not be read. Try again.") from exc


def generate_minutes_via_claude_code(
    transcript: str,
    title: str,
    language: Language = "id",
    glossary: list[str] | None = None,
) -> Minutes:
    if not transcript.strip():
        raise MinutesError("The transcript is empty, so there is nothing to summarise.")
    claude = find_claude()
    if not claude:
        raise MinutesError(
            "Claude Code was not found on this Mac. "
            "Install it, or add a key in Settings."
        )
    schema = json.dumps(Minutes.model_json_schema())
    cmd = [
        claude,
        "-p",
        "--output-format",
        "json",
        "--json-schema",
        schema,
        "--system-prompt",
        SYSTEM,
        "--tools",
        "",
        "--model",
        MODEL,
        "--no-session-persistence",
        "--setting-sources",
        "",
    ]
    prompt = build_prompt(transcript, title, language, glossary)
    with tempfile.TemporaryDirectory() as neutral_dir:  # no project files nearby
        try:
            done = subprocess.run(
                cmd,
                input=prompt,
                capture_output=True,
                text=True,
                cwd=neutral_dir,
                env=_clean_env(),
                timeout=TIMEOUT_SECONDS,
            )
        except subprocess.TimeoutExpired as exc:
            raise MinutesError("Claude Code took too long. Please try again.") from exc
    if done.returncode != 0 and not done.stdout.strip():
        raise MinutesError(friendly_error(done.stderr or "it stopped unexpectedly"))
    return parse_result(done.stdout)
