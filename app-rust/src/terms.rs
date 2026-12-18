//! Fix names and terms that speech recognition got wrong, using Names & Terms.
//! The same rules as the Python version (src/notetaker/terms.py), checked
//! against the same cases (tests/eval/term_cases.json).
//!
//! Speech models often get a term almost right: "pln" for PLN, "R U P T L" or
//! "er u pe te el" for a spelled-out RUPTL, "RUPTLENG" when the next word
//! sticks to it, or a spelling the user taught ("RUPTL = ruptel"). Only safe
//! fixes are made: a term is only re-cased when it has a capital inside it
//! (PLN, kWh, GitHub), never for very short terms, and not when its lower-case
//! form is a common word ("api" is Indonesian for fire).

use regex::Regex;
use std::collections::HashMap;

/// How Indonesian speakers say each letter, as speech models tend to write it.
fn letter_names(c: char) -> &'static [&'static str] {
    match c {
        'A' => &["a"], 'B' => &["be"], 'C' => &["ce", "se"], 'D' => &["de"], 'E' => &["e"],
        'F' => &["ef"], 'G' => &["ge"], 'H' => &["ha"], 'I' => &["i"], 'J' => &["je"],
        'K' => &["ka"], 'L' => &["el"], 'M' => &["em"], 'N' => &["en"], 'O' => &["o"],
        'P' => &["pe"], 'Q' => &["ki", "kiu"], 'R' => &["er"], 'S' => &["es"], 'T' => &["te"],
        'U' => &["u"], 'V' => &["ve", "fe"], 'W' => &["we"], 'X' => &["eks"], 'Y' => &["ye"],
        'Z' => &["zet"],
        _ => &[],
    }
}

/// Lower-case forms of terms that are also everyday words; never re-cased.
const COMMON_WORDS: &[&str] = &["api", "ken", "kek", "sop", "sap", "mom", "bus", "pas", "man"];

/// Indonesian endings that may stick to a term: "RUPTLNYA" -> "RUPTL-nya".
const SUFFIXES: &[&str] = &["nya", "lah", "kah", "pun"];

const SEP: &str = r"[\s.\-]*";

/// One Names & Terms line: the right spelling and how it may be heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub term: String,
    pub heard_as: Vec<String>,
}

/// "RUPTL = ruptel, rup tl" -> RUPTL, heard as "ruptel" and "rup tl".
pub fn parse_entry(line: &str) -> Entry {
    let (term, rest) = line.split_once('=').unwrap_or((line, ""));
    let heard_as = rest.split([',', ';']).map(str::trim).filter(|a| !a.is_empty()).map(String::from).collect();
    Entry { term: term.trim().to_string(), heard_as }
}

/// Just the right spelling of a Names & Terms line.
pub fn term_of(line: &str) -> String {
    parse_entry(line).term
}

pub fn is_acronym(term: &str) -> bool {
    (3..=8).contains(&term.len()) && term.chars().all(|c| c.is_ascii_uppercase())
}

/// PLN, MoM, kWh, GitHub, Power BI: capitals a speech model may drop.
pub fn has_inner_capital(term: &str) -> bool {
    term.chars().skip(1).any(char::is_uppercase)
}

/// Plain lower-case words ("deadline", "follow up") that speech models already
/// spell right, so they are the least useful as hints.
pub fn is_easy(term: &str) -> bool {
    !term.is_empty() && term.chars().all(|c| c.is_ascii_lowercase() || c == ' ')
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Replace matches that stand as whole words (not inside a longer word, nor
/// after a hyphen), like Python's (?<![\w-]) ... (?![\w]).
fn replace_words(re: &Regex, text: &str, mut with: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(m) = re.find_at(text, pos) {
        let before = text[..m.start()].chars().next_back();
        let after = text[m.end()..].chars().next();
        let whole = !before.is_some_and(|c| is_word_char(c) || c == '-') && !after.is_some_and(is_word_char);
        if whole && !m.is_empty() {
            out.push_str(&text[pos..m.start()]);
            out.push_str(&with(m.as_str()));
            pos = m.end();
        } else {
            // try again one character further on
            let next = m.start() + text[m.start()..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[pos..next]);
            pos = next;
        }
        if pos >= text.len() {
            break;
        }
    }
    out.push_str(&text[pos.min(text.len())..]);
    out
}

/// A phrase pattern where any run of spaces may also be a hyphen.
fn flex(text: &str) -> String {
    text.split_whitespace().map(regex::escape).collect::<Vec<_>>().join(r"[\s\-]+")
}

/// Pattern for an acronym said letter by letter: "R U P T L", "R.U.P.T.L",
/// "RUP TL", "er u pe te el", or a mix.
fn spelled(term: &str) -> String {
    let n = term.chars().count();
    term.chars()
        .enumerate()
        .map(|(i, c)| {
            let names = letter_names(c).join("|");
            if i + 1 == n {
                format!("(?:{c}|(?i:{names}))")
            } else {
                // a letter name must be followed by a separator
                format!(r"(?:{c}{SEP}|(?i:{names})[\s.\-]+)")
            }
        })
        .collect()
}

enum Rule {
    Replace(Regex, String),
    Glued(Vec<String>, Vec<String>),
}

/// Applies Names & Terms to transcript text.
pub struct Corrector {
    rules: Vec<Rule>,
}

impl Corrector {
    pub fn new(entries: &[Entry]) -> Corrector {
        let mut aliases: Vec<(String, String)> = vec![];
        let mut terms: Vec<String> = vec![];
        for e in entries.iter().filter(|e| !e.term.is_empty()) {
            if !terms.contains(&e.term) {
                terms.push(e.term.clone());
            }
            for a in &e.heard_as {
                if a.to_lowercase() != e.term.to_lowercase() {
                    aliases.push((a.clone(), e.term.clone()));
                }
            }
        }
        let common = |t: &str| COMMON_WORDS.contains(&t.to_lowercase().as_str());
        let acronyms: Vec<String> = terms.iter().filter(|t| is_acronym(t) && !common(t)).cloned().collect();
        let longest_first = |v: &mut Vec<String>| v.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
        let compile = |p: String| Regex::new(&p).ok();

        let mut rules = vec![];
        // 1. spellings taught by the user or the dictionaries, longest first
        aliases.sort_by_key(|(a, _)| std::cmp::Reverse(a.chars().count()));
        for (alias, term) in aliases {
            if let Some(re) = compile(format!("(?i){}", flex(&alias))) {
                rules.push(Rule::Replace(re, term));
            }
        }
        // 2. acronyms said letter by letter
        let mut by_length = acronyms.clone();
        longest_first(&mut by_length);
        for a in &by_length {
            if let Some(re) = compile(spelled(a)) {
                rules.push(Rule::Replace(re, a.clone()));
            }
        }
        // 3. a known acronym with a few letters stuck to it
        let mut glued: Vec<String> = acronyms.iter().filter(|a| a.len() >= 4).cloned().collect();
        longest_first(&mut glued);
        rules.push(Rule::Glued(acronyms.clone(), glued));
        // 4. the right capitals: pln -> PLN, github -> GitHub, power bi -> Power BI
        let mut cased = terms.clone();
        longest_first(&mut cased);
        for term in cased {
            if term.chars().count() >= 3 && has_inner_capital(&term) && !common(&term) {
                if let Some(re) = compile(format!("(?i){}", flex(&term))) {
                    rules.push(Rule::Replace(re, term));
                }
            }
        }
        Corrector { rules }
    }

    /// From Names & Terms lines plus the dictionaries' known mishearings.
    pub fn from_lines(lines: &[String], heard_as: &HashMap<String, Vec<String>>) -> Corrector {
        let entries: Vec<Entry> = lines
            .iter()
            .map(|l| {
                let mut e = parse_entry(l);
                e.heard_as.extend(heard_as.get(&e.term).cloned().unwrap_or_default());
                e
            })
            .collect();
        Corrector::new(&entries)
    }

    pub fn fix(&self, text: &str) -> String {
        static CAPS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
        let caps = CAPS.get_or_init(|| Regex::new("[A-Z]{5,11}").unwrap());
        let mut text = text.to_string();
        for rule in &self.rules {
            text = match rule {
                Rule::Replace(re, term) => replace_words(re, &text, |_| term.clone()),
                Rule::Glued(known, glued) => replace_words(caps, &text, |word| {
                    if known.iter().any(|k| k == word) {
                        return word.to_string();
                    }
                    for term in glued {
                        if let Some(rest) = word.strip_prefix(term.as_str()) {
                            if (1..=3).contains(&rest.len()) {
                                let low = rest.to_lowercase();
                                return if SUFFIXES.contains(&low.as_str()) { format!("{term}-{low}") } else { term.clone() };
                            }
                        }
                    }
                    word.to_string()
                }),
            };
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> serde_json::Value {
        serde_json::from_str(include_str!("../../tests/eval/term_cases.json")).unwrap()
    }

    fn corrector() -> Corrector {
        let c = cases();
        let ids: Vec<String> = crate::store::kamus_domains().into_iter().map(|d| d.id).collect();
        let mut lines: Vec<String> = c["terms"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
        lines.extend(crate::store::kamus_terms(&ids));
        Corrector::from_lines(&lines, &crate::store::kamus_heard_as(&ids))
    }

    #[test]
    fn same_cases_as_python() {
        let fixer = corrector();
        let c = cases();
        for pair in c["fix"].as_array().unwrap() {
            let (heard, expected) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
            assert_eq!(fixer.fix(heard), expected, "heard: {heard}");
            assert_eq!(fixer.fix(expected), expected, "fixed twice: {expected}");
        }
        for line in c["keep"].as_array().unwrap() {
            let line = line.as_str().unwrap();
            assert_eq!(fixer.fix(line), line);
        }
    }

    #[test]
    fn parse_lines() {
        assert_eq!(
            parse_entry("RUPTL = ruptel, rup tl; rupetel"),
            Entry { term: "RUPTL".into(), heard_as: vec!["ruptel".into(), "rup tl".into(), "rupetel".into()] }
        );
        assert_eq!(term_of("  Budi Santoso "), "Budi Santoso");
    }

    #[test]
    fn whole_words_only() {
        let fixer = Corrector::from_lines(&["PLN".into(), "GitHub".into()], &HashMap::new());
        assert_eq!(fixer.fix("pln, xpln, pln-nya, githubs, é pln"), "PLN, xpln, PLN-nya, githubs, é PLN");
    }
}
