"""Export minutes (simple Markdown) to Word and PDF."""

from __future__ import annotations

import re
from pathlib import Path

from docx import Document
from fpdf import FPDF
from fpdf.fonts import FontFace

BOLD_OR_ITALIC = re.compile(r"(\*\*[^*]+\*\*|_[^_]+_)")
SEPARATOR = re.compile(r":?-{3,}:?")

MAC_FONTS = [
    Path("/System/Library/Fonts/Supplemental/Arial.ttf"),
    Path("/Library/Fonts/Arial Unicode.ttf"),
]
MAC_BOLD_FONTS = [Path("/System/Library/Fonts/Supplemental/Arial Bold.ttf")]
MAC_ITALIC_FONTS = [Path("/System/Library/Fonts/Supplemental/Arial Italic.ttf")]


def parse_lines(markdown: str) -> list[tuple[str, str]]:
    """Turn markdown into (kind, text) pairs: h1, h2, bullet, row, para, blank.

    A "row" is one table row with cells separated by " | "; the |---| line under
    a table's header is dropped."""
    out: list[tuple[str, str]] = []
    for raw in markdown.splitlines():
        line = raw.rstrip()
        if line.startswith("|") and line.endswith("|") and len(line) > 1:
            cells = [c.strip() for c in line[1:-1].split("|")]
            if not all(SEPARATOR.fullmatch(c) for c in cells):
                out.append(("row", " | ".join(cells)))
        elif line.startswith("# "):
            out.append(("h1", line[2:].strip()))
        elif line.startswith("## "):
            out.append(("h2", line[3:].strip()))
        elif line.startswith(("- ", "* ")):
            out.append(("bullet", line[2:].strip()))
        elif not line.strip():
            out.append(("blank", ""))
        else:
            out.append(("para", line.strip()))
    return out


def inline_runs(text: str) -> list[tuple[str, str]]:
    """Split text into (style, text) runs: style is '', 'b' or 'i'."""
    runs: list[tuple[str, str]] = []
    for part in BOLD_OR_ITALIC.split(text):
        if not part:
            continue
        if part.startswith("**") and part.endswith("**") and len(part) > 4:
            runs.append(("b", part[2:-2]))
        elif part.startswith("_") and part.endswith("_") and len(part) > 2:
            runs.append(("i", part[1:-1]))
        else:
            runs.append(("", part))
    return runs


def tables(lines: list[tuple[str, str]]) -> list[tuple[str, str | list[list[str]]]]:
    """Group consecutive table rows into one ("table", rows) item."""
    out: list[tuple[str, str | list[list[str]]]] = []
    for kind, text in lines:
        cells = text.split(" | ")
        if kind == "row" and out and out[-1][0] == "table":
            rows = out[-1][1]
            assert isinstance(rows, list)
            rows.append(cells)
        elif kind == "row":
            out.append(("table", [cells]))
        else:
            out.append((kind, text))
    return out


def to_docx(markdown: str, path: Path) -> None:
    doc = Document()
    for kind, text in tables(parse_lines(markdown)):
        if kind == "blank":
            continue
        if isinstance(text, list):
            width = max(len(r) for r in text)
            table = doc.add_table(rows=len(text), cols=width, style="Table Grid")
            for r, row in enumerate(text):
                for c, cell in enumerate(row):
                    run = table.cell(r, c).paragraphs[0].add_run(cell)
                    run.bold = r == 0
            continue
        if kind == "h1":
            doc.add_heading(text, level=0)
            continue
        if kind == "h2":
            doc.add_heading(text, level=1)
            continue
        para = doc.add_paragraph(style="List Bullet" if kind == "bullet" else None)
        for style, run_text in inline_runs(text):
            run = para.add_run(run_text)
            run.bold = style == "b"
            run.italic = style == "i"
    doc.save(str(path))


def _first(paths: list[Path]) -> Path | None:
    return next((p for p in paths if p.exists()), None)


def to_pdf(markdown: str, path: Path) -> None:
    pdf = FPDF()
    pdf.set_margins(18, 18, 18)
    pdf.set_auto_page_break(True, margin=18)
    pdf.add_page()
    regular = _first(MAC_FONTS)
    if regular:
        pdf.add_font("Body", "", str(regular))
        pdf.add_font("Body", "B", str(_first(MAC_BOLD_FONTS) or regular))
        pdf.add_font("Body", "I", str(_first(MAC_ITALIC_FONTS) or regular))
        family = "Body"
        bullet = "\u2022"
    else:  # built-in font only supports basic Latin characters
        family = "Helvetica"
        markdown = markdown.encode("latin-1", "replace").decode("latin-1")
        bullet = "-"  # "\u2022" is not in latin-1

    def write_runs(text: str, size: int) -> None:
        for style, run_text in inline_runs(text):
            pdf.set_font(family, style.upper(), size)
            pdf.write(6, run_text)
        pdf.ln(7)

    for kind, text in tables(parse_lines(markdown)):
        if isinstance(text, list):
            pdf.set_font(family, "", 10)
            pdf.ln(1)
            width = max(len(r) for r in text)
            widths = (55, 25, 20) if width == 3 else None
            with pdf.table(
                col_widths=widths,
                line_height=5.5,
                text_align="LEFT",
                padding=1.5,
                headings_style=FontFace(emphasis="BOLD", fill_color=(242, 242, 245)),
            ) as table:
                for row in text:
                    cells = table.row()
                    for cell in row + [""] * (width - len(row)):
                        cells.cell(cell)
            pdf.ln(3)
        elif kind == "h1":
            pdf.set_font(family, "B", 18)
            pdf.multi_cell(0, 9, text)
            pdf.ln(2)
        elif kind == "h2":
            pdf.ln(2)
            pdf.set_font(family, "B", 13)
            pdf.multi_cell(0, 7, text)
            pdf.ln(1)
        elif kind == "bullet":
            pdf.set_font(family, "", 11)
            pdf.set_x(pdf.l_margin + 2)
            pdf.write(6, bullet)
            margin = pdf.l_margin
            pdf.set_left_margin(margin + 7)  # wrapped lines line up under the text
            pdf.set_x(margin + 7)
            write_runs(text, 11)
            pdf.set_left_margin(margin)
        elif kind == "para":
            write_runs(text, 11)
        else:
            pdf.ln(2)
    pdf.output(str(path))
