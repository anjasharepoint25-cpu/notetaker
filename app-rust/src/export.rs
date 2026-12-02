//! Export minutes (simple Markdown) to Word and PDF.

use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Line {
    H1(String),
    H2(String),
    Bullet(String),
    /// One table row's cells; the |---| line under the header is dropped.
    Row(Vec<String>),
    Para(String),
    Blank,
}

pub fn parse_lines(markdown: &str) -> Vec<Line> {
    let separator = regex::Regex::new(r"^:?-{3,}:?$").unwrap();
    markdown
        .lines()
        .filter_map(|raw| {
            let line = raw.trim_end();
            if line.len() > 1 && line.starts_with('|') && line.ends_with('|') {
                let cells: Vec<String> = line[1..line.len() - 1].split('|').map(|c| c.trim().to_string()).collect();
                return (!cells.iter().all(|c| separator.is_match(c))).then_some(Line::Row(cells));
            }
            Some(if let Some(t) = line.strip_prefix("# ") {
                Line::H1(t.trim().into())
            } else if let Some(t) = line.strip_prefix("## ") {
                Line::H2(t.trim().into())
            } else if let Some(t) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
                Line::Bullet(t.trim().into())
            } else if line.trim().is_empty() {
                Line::Blank
            } else {
                Line::Para(line.trim().into())
            })
        })
        .collect()
}

/// A line, or a whole table made of consecutive rows.
pub enum Block {
    Line(Line),
    Table(Vec<Vec<String>>),
}

pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut out: Vec<Block> = vec![];
    for line in parse_lines(markdown) {
        match (line, out.last_mut()) {
            (Line::Row(cells), Some(Block::Table(rows))) => rows.push(cells),
            (Line::Row(cells), _) => out.push(Block::Table(vec![cells])),
            (line, _) => out.push(Block::Line(line)),
        }
    }
    out
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Style {
    Plain,
    Bold,
    Italic,
}

/// Split text into runs: **bold**, _italic_ and plain.
pub fn inline_runs(text: &str) -> Vec<(Style, String)> {
    let re = regex::Regex::new(r"\*\*[^*]+\*\*|_[^_]+_").unwrap();
    let mut out = vec![];
    let mut last = 0;
    for m in re.find_iter(text) {
        if m.start() > last {
            out.push((Style::Plain, text[last..m.start()].to_string()));
        }
        let s = m.as_str();
        if s.starts_with("**") {
            out.push((Style::Bold, s[2..s.len() - 2].to_string()));
        } else {
            out.push((Style::Italic, s[1..s.len() - 1].to_string()));
        }
        last = m.end();
    }
    if last < text.len() {
        out.push((Style::Plain, text[last..].to_string()));
    }
    out
}

pub fn to_docx(markdown: &str, path: &Path) -> Result<()> {
    use docx_rs::*;
    let mut doc = Docx::new().default_fonts(RunFonts::new().ascii("Calibri").hi_ansi("Calibri")).default_size(22);
    for block in blocks(markdown) {
        let line = match block {
            Block::Table(rows) => {
                let table = Table::new(
                    rows.iter()
                        .enumerate()
                        .map(|(r, cells)| {
                            TableRow::new(
                                cells
                                    .iter()
                                    .map(|c| {
                                        let mut run = Run::new().add_text(c);
                                        if r == 0 {
                                            run = run.bold();
                                        }
                                        TableCell::new().add_paragraph(Paragraph::new().add_run(run))
                                    })
                                    .collect(),
                            )
                        })
                        .collect(),
                );
                doc = doc.add_table(table).add_paragraph(Paragraph::new());
                continue;
            }
            Block::Line(line) => line,
        };
        let para = match line {
            Line::Blank | Line::Row(_) => continue,
            Line::H1(t) => Paragraph::new().add_run(Run::new().add_text(t).bold().size(36)),
            Line::H2(t) => Paragraph::new().add_run(Run::new().add_text(t).bold().size(28).color("2F5496")),
            Line::Bullet(t) => runs(
                Paragraph::new()
                    .indent(Some(360), Some(SpecialIndentType::Hanging(360)), None, None)
                    .add_run(Run::new().add_text("•\t")),
                &t,
            ),
            Line::Para(t) => runs(Paragraph::new(), &t),
        };
        doc = doc.add_paragraph(para);
    }
    let file = std::fs::File::create(path)?;
    doc.build().pack(file)?;
    Ok(())
}

fn runs(mut p: docx_rs::Paragraph, t: &str) -> docx_rs::Paragraph {
    use docx_rs::Run;
                for (style, text) in inline_runs(t) {
                    let mut run = Run::new().add_text(text);
                    match style {
                        Style::Bold => run = run.bold(),
                        Style::Italic => run = run.italic(),
                        Style::Plain => {}
                    }
                    p = p.add_run(run);
                }
                p
}

fn font_files() -> Option<[PathBuf; 4]> {
    let sets: Vec<[PathBuf; 4]> = vec![
        ["Arial.ttf", "Arial Bold.ttf", "Arial Italic.ttf", "Arial Bold Italic.ttf"]
            .map(|f| PathBuf::from("/System/Library/Fonts/Supplemental").join(f)),
        ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"].map(|f| PathBuf::from(r"C:\Windows\Fonts").join(f)),
        ["DejaVuSans.ttf", "DejaVuSans-Bold.ttf", "DejaVuSans-Oblique.ttf", "DejaVuSans-BoldOblique.ttf"]
            .map(|f| PathBuf::from("/usr/share/fonts/truetype/dejavu").join(f)),
    ];
    sets.into_iter().find(|s| s.iter().all(|p| p.exists()))
}

pub fn to_pdf(markdown: &str, path: &Path) -> Result<()> {
    use genpdf::{elements, fonts, style, Element as _};
    let files = font_files().ok_or_else(|| anyhow!("No font found for the PDF"))?;
    let load = |p: &PathBuf| -> Result<fonts::FontData> { Ok(fonts::FontData::new(std::fs::read(p)?, None)?) };
    let family = fonts::FontFamily {
        regular: load(&files[0])?,
        bold: load(&files[1])?,
        italic: load(&files[2])?,
        bold_italic: load(&files[3])?,
    };
    let mut doc = genpdf::Document::new(family);
    doc.set_font_size(11);
    doc.set_line_spacing(1.25);
    let mut deco = genpdf::SimplePageDecorator::new();
    deco.set_margins(18);
    doc.set_page_decorator(deco);

    let runs_paragraph = |text: &str| {
        let mut p = elements::Paragraph::new("");
        for (st, t) in inline_runs(text) {
            let s = match st {
                Style::Bold => style::Style::new().bold(),
                Style::Italic => style::Style::new().italic(),
                Style::Plain => style::Style::new(),
            };
            p.push_styled(t, s);
        }
        p
    };
    let mut list: Option<elements::UnorderedList> = None;
    for block in blocks(markdown) {
        let line = match block {
            Block::Table(rows) => {
                if let Some(l) = list.take() {
                    doc.push(l);
                }
                let width = rows.iter().map(|r| r.len()).max().unwrap_or(1);
                let weights = if width == 3 { vec![55, 25, 20] } else { vec![1; width] };
                let mut table = elements::TableLayout::new(weights);
                table.set_cell_decorator(elements::FrameCellDecorator::new(true, true, false));
                for (r, cells) in rows.iter().enumerate() {
                    let mut row = table.row();
                    for i in 0..width {
                        let text = cells.get(i).cloned().unwrap_or_default();
                        let st = if r == 0 { style::Style::new().bold() } else { style::Style::new() };
                        row.push_element(
                            elements::Paragraph::new(style::StyledString::new(text, st.with_font_size(10)))
                                .padded(genpdf::Margins::trbl(1, 1.5, 1, 1.5)),
                        );
                    }
                    row.push().map_err(|e| anyhow!("The PDF table could not be made: {e}"))?;
                }
                doc.push(elements::Break::new(0.3));
                doc.push(table);
                doc.push(elements::Break::new(0.5));
                continue;
            }
            Block::Line(line) => line,
        };
        if !matches!(line, Line::Bullet(_)) {
            if let Some(l) = list.take() {
                doc.push(l);
            }
        }
        match line {
            Line::H1(t) => {
                doc.set_title(t.clone());
                doc.push(elements::Paragraph::new(style::StyledString::new(t, style::Style::new().bold().with_font_size(18))));
                doc.push(elements::Break::new(0.5));
            }
            Line::H2(t) => {
                doc.push(elements::Break::new(0.6));
                doc.push(elements::Paragraph::new(style::StyledString::new(t, style::Style::new().bold().with_font_size(13))));
                doc.push(elements::Break::new(0.2));
            }
            Line::Bullet(t) => list.get_or_insert_with(elements::UnorderedList::new).push(runs_paragraph(&t)),
            Line::Para(t) => doc.push(runs_paragraph(&t)),
            Line::Blank | Line::Row(_) => {}
        }
    }
    if let Some(l) = list.take() {
        doc.push(l);
    }
    doc.render_to_file(path).map_err(|e| anyhow!("The PDF could not be made: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_exports() {
        let md = "# Rapat\n\n**Tanggal:** 2026-12-01\n\n## Keputusan\n- Pakai **freelancer** _(00:35)_\n\n| Action | Owner | Due |\n| --- | --- | --- |\n| Cari | Budi | Rabu |\n";
        let lines = parse_lines(md);
        assert_eq!(lines[0], Line::H1("Rapat".into()));
        assert_eq!(lines[5], Line::Bullet("Pakai **freelancer** _(00:35)_".into()));
        assert_eq!(lines[7], Line::Row(vec!["Action".into(), "Owner".into(), "Due".into()]));
        assert_eq!(lines.len(), 9);
        let runs = inline_runs("Pakai **freelancer** _(00:35)_");
        assert_eq!(runs[1], (Style::Bold, "freelancer".into()));
        assert_eq!(runs[3], (Style::Italic, "(00:35)".into()));
        let dir = tempfile::tempdir().unwrap();
        to_docx(md, &dir.path().join("m.docx")).unwrap();
        assert!(dir.path().join("m.docx").metadata().unwrap().len() > 1000);
        if font_files().is_some() {
            to_pdf(md, &dir.path().join("m.pdf")).unwrap();
            assert!(std::fs::read(dir.path().join("m.pdf")).unwrap().starts_with(b"%PDF"));
        }
    }
}
