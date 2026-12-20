//! Superscripts and subscripts in default (non `--math`) mode.
//!
//! pdftotext writes a raised or lowered run of smaller glyphs (`10` then `20` for 10²⁰, `d`
//! then `model` for d_model) as words of their own, with their own size and baseline
//! (`-wordmeta`). Read as plain words they glue into a different text (`1020`, `dmodel`) or
//! pick up a stray space (`dk ,`). This pass finds them and rewrites each run into the word it
//! is attached to:
//!
//! - a script word is at most `script_size` times the size of the word it is attached to (and
//!   of the line's median size), its baseline at least `script_shift` and at most 0.65 of that
//!   size above (superscript) or below (subscript), and it starts within `script_gap` of that size after
//!   the previous word (a little overlap allowed: stacked scripts share an x range);
//! - a script of a script (the `model` of R^{d_model}) nests, two levels at most;
//! - a run whose characters all have Unicode superscript or subscript forms (digits, `+ - − = ( )`)
//!   is written with them (`10²⁰`, `x₁`); any other run as `<sup>...</sup>` or
//!   `<sub>...</sub>` (kept as control characters until rendering, written as tags
//!   in the Markdown and in HTML table cells, see [`tags`]);
//! - the space after the run follows the gap at the base word's size, not pdftotext's
//!   `spaceAfter` at the script's size.
//!
//! Only upright, left-to-right lines are read. A line's first word is never a script (there is
//! nothing to attach it to), so a footnote's own number at the start of its line stays as it is.
//! The pass is linear in the words of a line.

use std::rc::Rc;

use crate::model::{Line, Page, Word};
use crate::page_layout::Block;
use crate::params::Params;
use crate::pyc::{pmax, pmin};

/// The longest word (in characters) read as a script; longer ones are text of their own.
const MAX_SCRIPT_CHARS: usize = 64;
/// The tags of a run, as control characters until rendering (word text never holds
/// one: the parser drops C0 controls), so a PDF's own `<sup>` text stays text; [`tags`] writes
/// them as `<sup>`, `</sup>`, `<sub>`, `</sub>` in the Markdown.
const SUP_OPEN: char = '\u{1}';
const SUP_CLOSE: char = '\u{2}';
const SUB_OPEN: char = '\u{3}';
const SUB_CLOSE: char = '\u{4}';

/// The largest baseline shift of a script, in sizes of the word it is attached to.
const MAX_SHIFT: f64 = 0.65;
/// Nesting kept: a script, and a script of that script.
const MAX_DEPTH: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Sup,
    Sub,
}

fn sup_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        _ => return None,
    })
}

fn sub_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        _ => return None,
    })
}

/// A script run: its kind and its parts (text, or a nested run).
#[derive(Debug)]
struct Run {
    kind: Kind,
    parts: Vec<Part>,
}

#[derive(Debug)]
enum Part {
    Text(String),
    Run(Run),
}

impl Run {
    fn render(&self, out: &mut String) {
        let map = match self.kind {
            Kind::Sup => sup_char,
            Kind::Sub => sub_char,
        };
        // Unicode forms when the run is plain text and every character has one
        let plain: Option<String> = if self.parts.iter().all(|p| matches!(p, Part::Text(_))) {
            self.parts
                .iter()
                .flat_map(|p| match p {
                    Part::Text(t) => t.chars(),
                    Part::Run(_) => "".chars(),
                })
                .map(map)
                .collect()
        } else {
            None
        };
        if let Some(s) = plain.filter(|s| !s.is_empty()) {
            out.push_str(&s);
            return;
        }
        let (open, close) = match self.kind {
            Kind::Sup => (SUP_OPEN, SUP_CLOSE),
            Kind::Sub => (SUB_OPEN, SUB_CLOSE),
        };
        out.push(open);
        for p in &self.parts {
            match p {
                Part::Text(t) => out.push_str(t),
                Part::Run(r) => r.render(out),
            }
        }
        out.push(close);
    }
}

/// A level of the run being built: the size and baseline that words at this level share.
#[derive(Clone, Copy)]
struct Level {
    size: f64,
    base: f64,
}

/// What a word is relative to a level.
fn relation(w: &Word, at: Level, p: &Params) -> Option<Option<Kind>> {
    if at.size <= 0.0 || w.size <= 0.0 {
        return None;
    }
    let same_size = (w.size - at.size).abs() <= 0.1 * at.size;
    let shift = at.base - w.base; // positive: raised (y grows downwards)
    if same_size && shift.abs() < p.script_shift * at.size {
        return Some(None);
    }
    // a script sits within its base's line: a word a line above or below is not one
    if w.size <= p.script_size * at.size && w.size >= 0.25 * at.size && shift.abs() <= MAX_SHIFT * at.size {
        if shift >= p.script_shift * at.size {
            return Some(Some(Kind::Sup));
        }
        if -shift >= p.script_shift * at.size {
            return Some(Some(Kind::Sub));
        }
    }
    None
}

fn scriptable(w: &Word) -> bool {
    w.rot == 0
        && !w.text.is_empty()
        && w.text.chars().count() <= MAX_SCRIPT_CHARS
        && !w.text.contains(' ')
        && !has_tall_piece(w)
}

/// A piece of a tall delimiter or operator drawn from stacked glyphs: the bracket, parenthesis
/// and brace pieces (U+239B..U+23B3), the integral halves and extender (U+2320, U+2321, U+23AE)
/// and the summation top and bottom (U+23B2, U+23B3). Their glyphs sit above or below the line's
/// baseline by design, so a word holding one is never a script, and a word of pieces only is
/// never the base a script is attached to: the text after it starts a new base.
fn is_tall_piece(c: char) -> bool {
    matches!(c, '\u{239B}'..='\u{23B3}' | '\u{2320}' | '\u{2321}')
}

fn has_tall_piece(w: &Word) -> bool {
    w.text.chars().any(is_tall_piece)
}

fn only_tall_pieces(w: &Word) -> bool {
    !w.text.is_empty() && w.text.chars().all(is_tall_piece)
}

/// Rewrites the script runs of one line; `None` when it has none.
pub(crate) fn rewrite_line(line: &Line, p: &Params) -> Option<Line> {
    let words = &line.words;
    if words.len() < 2 || words.iter().any(|w| w.rot != 0) || line.rtl() {
        return None;
    }
    let line_size = line.size();
    if line_size <= 0.0 {
        return None;
    }
    let mut out: Vec<Word> = Vec::with_capacity(words.len());
    // the base word's level, and the open runs above it (each with its level)
    let mut base: Option<Level> = None;
    // the right edge of the last word written to `out`, before any script widened it
    let mut word_x1 = f64::NEG_INFINITY;
    let mut open: Vec<(Run, Level)> = Vec::new();
    let mut changed = false;

    // closes the open runs into the last word of `out`
    fn close(out: &mut [Word], open: &mut Vec<(Run, Level)>) {
        let mut done: Option<Run> = None;
        while let Some((mut run, _)) = open.pop() {
            if let Some(inner) = done.take() {
                run.parts.push(Part::Run(inner));
            }
            done = Some(run);
        }
        if let (Some(run), Some(last)) = (done, out.last_mut()) {
            let mut text = last.text.to_string();
            run.render(&mut text);
            last.text = Rc::from(text);
        }
    }

    for w in words {
        if only_tall_pieces(w) {
            // a tall delimiter's pieces: no script attaches to them or across them
            if !open.is_empty() {
                let gap = w.x0 - out.last().map_or(w.x0, |l: &Word| l.x1);
                close(&mut out, &mut open);
                if let Some(last) = out.last_mut() {
                    last.space = gap > 0.15 * pmax(base.map_or(w.size, |b| b.size), 1.0);
                }
            }
            out.push(w.clone());
            word_x1 = w.x1;
            base = None;
            continue;
        }
        let Some(at) = base else {
            base = Some(Level { size: w.size, base: w.base });
            out.push(w.clone());
            word_x1 = w.x1;
            continue;
        };
        let prev_x1 = out.last().map_or(w.x0, |l: &Word| l.x1);
        let gap = w.x0 - prev_x1;
        // a stacked script (the 0 under the 2 of v₀²) starts inside the open run, at or after
        // the end of the base word
        let stacked = !open.is_empty() && w.x0 >= word_x1 - 0.2 * at.size && w.x0 < prev_x1;
        let attached = out.last().is_some_and(|prev| prev.link == w.link)
            && scriptable(w)
            && ((gap <= p.script_gap * at.size && gap >= -0.2 * at.size) || stacked);
        // the level this word belongs to: the innermost open level it continues or is a
        // script of
        let mut placed: Option<(usize, Option<Kind>)> = None;
        if attached {
            let levels: Vec<Level> = std::iter::once(at).chain(open.iter().map(|(_, l)| *l)).collect();
            for depth in (0..levels.len()).rev() {
                if let Some(rel) = relation(w, levels[depth], p) {
                    placed = Some((depth, rel));
                    break;
                }
            }
        }
        match placed {
            Some((depth, Some(kind)))
                // (a base word twice the line's size is a drop cap or a large operator)
                if depth < MAX_DEPTH && (depth > 0 || at.size <= 2.0 * line_size) =>
            {
                // a new script above level `depth`: close the deeper ones into it
                while open.len() > depth {
                    let (run, _) = open.pop().expect("open run");
                    match open.last_mut() {
                        Some((outer, _)) => outer.parts.push(Part::Run(run)),
                        None => {
                            let mut tmp = vec![(run, Level { size: 0.0, base: 0.0 })];
                            close(&mut out, &mut tmp);
                        }
                    }
                }
                open.push((Run { kind, parts: vec![Part::Text(w.text.to_string())] }, Level { size: w.size, base: w.base }));
                if let Some(last) = out.last_mut() {
                    last.x1 = pmax(last.x1, w.x1);
                    last.y0 = pmin(last.y0, w.y0);
                    last.y1 = pmax(last.y1, w.y1);
                    last.space = w.space;
                }
                changed = true;
            }
            Some((depth, None)) if depth > 0 => {
                // continues an open run at `depth` (glued: no space inside a run)
                while open.len() > depth {
                    let (run, _) = open.pop().expect("open run");
                    let (outer, _) = open.last_mut().expect("outer run");
                    outer.parts.push(Part::Run(run));
                }
                let (run, _) = open.last_mut().expect("open run");
                // words of a run keep the spaces between them, at the run's own size
                let space = if gap > 0.15 * pmax(w.size, 1.0) { " " } else { "" };
                if let Some(Part::Text(t)) = run.parts.last_mut() {
                    t.push_str(space);
                    t.push_str(&w.text);
                } else {
                    run.parts.push(Part::Text(format!("{space}{}", w.text)));
                }
                if let Some(last) = out.last_mut() {
                    last.x1 = pmax(last.x1, w.x1);
                    last.y0 = pmin(last.y0, w.y0);
                    last.y1 = pmax(last.y1, w.y1);
                    last.space = w.space;
                }
            }
            other => {
                if !open.is_empty() {
                    close(&mut out, &mut open);
                    // the space after a run: the gap at the base word's size; before a word that
                    // starts with a letter or digit, pdftotext's own space after the script is kept
                    // too (`10²² atoms`), but never before punctuation (`d<sub>k</sub>,`)
                    if let Some(last) = out.last_mut() {
                        let word_follows = w.text.chars().next().is_some_and(char::is_alphanumeric);
                        last.space = gap > 0.15 * pmax(at.size, 1.0) || (last.space && word_follows && gap > 0.0);
                    }
                }
                // back on the base level, or a new base
                if !matches!(other, Some((0, None))) {
                    base = Some(Level { size: w.size, base: w.base });
                }
                out.push(w.clone());
                word_x1 = w.x1;
            }
        }
    }
    if !open.is_empty() {
        close(&mut out, &mut open);
    }
    changed.then(|| Line::new_like(out, line))
}

/// Reattach only a standalone numeric run immediately beside its plain host in
/// the finished reading order. Never search across a paragraph or a column.
fn standalone(b: &Block) -> Option<&Line> {
    let Block::Text { text, src, heading: 0, list: false, caption: false, .. } = b else { return None };
    let [l] = src.as_slice() else { return None };
    (l.text() == text && !l.rtl() && l.words.iter().all(|w| w.link.is_none() && w.rot == 0)).then_some(l)
}

fn attach(script: &Block, host: &Block, p: &Params) -> Option<Line> {
    attach_lines(standalone(script)?, standalone(host)?, p)
}

fn attach_lines(l: &Line, h: &Line, p: &Params) -> Option<Line> {
    let s = l.words.first()?;
    if l.words.len() > 4
        || !l.words.iter().all(|w| scriptable(w) && w.text.chars().all(|c| sup_char(c).is_some()))
        || !l.words.iter().any(|w| w.text.chars().any(|c| c.is_ascii_digit()))
    {
        return None;
    }

    let last = l.words.last()?;
    let k = h.words.iter().enumerate().position(|(k, w)| {
        let gap = s.x0 - w.x1;
        w.size > 0.
            && w.size <= 2. * h.size()
            && w.text.chars().next_back().is_some_and(char::is_alphanumeric)
            && gap >= -0.1 * w.size
            && gap <= p.script_gap * w.size
            && l.words.iter().all(|v| matches!(relation(v, Level { size: w.size, base: w.base }, p), Some(Some(_))))
            && h.words.get(k + 1).is_none_or(|nx| nx.x0 >= last.x1 - 0.5 * w.size)
    })?;
    let mut words = h.words.clone();
    words.splice(k + 1..k + 1, l.words.iter().cloned());
    rewrite_line(&Line::new_like(words, h), p)
}

fn format_table(t: &mut crate::page_layout::PlacedTable, page: &Page, p: &Params, work: &mut usize) {
    // Bound repeated page scans. Only substitute whole cells with an
    // unambiguous reading inside this table, even for wrapped or sparse rows.
    if page.lines.len() > *work {
        return;
    }
    *work -= page.lines.len();
    let ids: Vec<_> = page
        .lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let (x, y) = ((l.x0 + l.x1) / 2., (l.y0 + l.y1) / 2.);
            (t.x0 - 1. <= x && x <= t.x1 + 1. && t.y0 - 1. <= y && y <= t.y1 + 1.).then_some(i)
        })
        .collect();
    let cost = ids.iter().map(|&i| page.lines[i].words.len()).sum::<usize>();
    if cost > *work {
        return;
    }
    *work -= cost;
    let rows = crate::tables::visual_rows(page, &ids, p);
    let mut map = std::collections::HashMap::new();
    let mut record = |key: String, value: Option<String>| {
        map.entry(key)
            .and_modify(|(old, count)| {
                *count += 1;
                if *old != value {
                    *old = None;
                }
            })
            .or_insert((value, 1usize));
    };
    for row in &rows {
        let values: Vec<_> = row.cells.iter().map(|line| rewrite_line(line, p).map(|l| l.text().to_string())).collect();
        for (line, value) in row.cells.iter().zip(&values) {
            record(line.text().to_string(), value.clone());
        }
        // A final cell can contain two fragments, e.g. a value and a
        // detached footnote, or two scientific values under one heading.
        for (pair, shown) in row.cells.windows(2).zip(values.windows(2)) {
            let (a, b) = (&pair[0], &pair[1]);
            let value = if let Some(line) = attach_lines(b, a, p) {
                Some(line.text().to_string())
            } else if shown.iter().any(Option::is_some) {
                Some(format!("{} {}", shown[0].as_deref().unwrap_or(a.text()), shown[1].as_deref().unwrap_or(b.text())))
            } else {
                // Plain pairs also veto a conflicting scripted reading.
                None
            };
            record(format!("{} {}", a.text(), b.text()), value);
        }
    }
    // A merged or wrapped cell can have the same text as a single
    // fragment elsewhere. Do not spread that fragment to extra cells.
    for cell in t.table.rows.iter().flatten() {
        if let Some((value, count)) = map.get_mut(cell.as_str()) {
            if *count == 0 {
                *value = None;
            } else {
                *count -= 1;
            }
        }
    }
    for (i, row) in t.table.rows.iter().enumerate() {
        for (j, c) in row.iter().enumerate() {
            if let Some((Some(value), 0)) = map.get(c.as_str()) {
                t.script_rows.get_or_insert_with(|| t.table.rows.clone())[i][j] = value.clone();
            }
        }
    }
}

/// Decorate finished blocks without feeding changed words back into layout.
pub(crate) fn format_blocks(blocks: &mut Vec<Block>, page: &Page, p: &Params, joining: bool) {
    let mut work = 200_000;
    let mut input = std::mem::take(blocks).into_iter().peekable();
    while let Some(mut block) = input.next() {
        if let Some(next) = input.peek()
            && !joining
            && let Some(line) = attach(&block, next, p).or_else(|| attach(next, &block, p))
        {
            input.next();
            if let Block::Text { text, src, .. } = &mut block {
                *text = line.text().to_string();
                *src = vec![Rc::new(line)];
            }
        } else {
            match &mut block {
                Block::Text { text, src, .. } => {
                    let mut changed = false;
                    let lines: Vec<_> = src
                        .iter()
                        .map(|l| match rewrite_line(l, p) {
                            Some(new) => {
                                changed = true;
                                Rc::new(new)
                            }
                            None => l.clone(),
                        })
                        .collect();
                    // Never undo list markers, heading repairs or other edits.
                    if changed && crate::prose::join_lines(src, p) == *text {
                        let formatted = crate::prose::join_lines(&lines, p);
                        if !joining
                            || crate::table_join::continuation_label(text)
                                == crate::table_join::continuation_label(&formatted)
                        {
                            *text = formatted;
                            *src = lines;
                        }
                    }
                }
                Block::Table(t) => format_table(t, page, p, &mut work),
                _ => {}
            }
        }
        blocks.push(block);
    }
}

/// `md` with the run tags written out (see [`SUP_OPEN`]).
pub(crate) fn tags(md: &str) -> std::borrow::Cow<'_, str> {
    if !md.contains([SUP_OPEN, SUP_CLOSE, SUB_OPEN, SUB_CLOSE]) {
        return std::borrow::Cow::Borrowed(md);
    }
    let mut out = String::with_capacity(md.len() + 16);
    for c in md.chars() {
        match c {
            SUP_OPEN => out.push_str("<sup>"),
            SUP_CLOSE => out.push_str("</sup>"),
            SUB_OPEN => out.push_str("<sub>"),
            SUB_CLOSE => out.push_str("</sub>"),
            c => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

/// A table cell's text escaped for HTML (`&`, `<`, `>`, `"`), with this pass's run tags written
/// as tags (a PDF's own `<sup>` text stays escaped).
pub(crate) fn html_cell(x: &str) -> String {
    let e = x.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    tags(&e).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, x0: f64, x1: f64, size: f64, base: f64, space: bool) -> Word {
        Word {
            x0,
            y0: base - size,
            x1,
            y1: base + 0.2 * size,
            text: Rc::from(text),
            bold: false,
            italic: false,
            math_font: false,
            size,
            base,
            space,
            color: Rc::from("#000000"),
            rot: 0,
            invisible: false,
            shown: None,
            glyphs: Default::default(),
            link: None,
        }
    }

    fn text(words: Vec<Word>) -> String {
        let line = Line::new(words, 0, 0);
        match rewrite_line(&line, &Params::default()) {
            Some(l) => tags(l.text()).into_owned(),
            None => line.text().to_string(),
        }
    }

    #[test]
    fn digits_become_unicode() {
        let t = text(vec![
            word("1.0", 400.0, 412.0, 10.0, 144.0, true),
            word("·", 414.0, 417.0, 10.0, 144.0, true),
            word("10", 420.0, 430.0, 10.0, 144.0, false),
            word("20", 430.0, 438.0, 7.0, 140.4, false),
        ]);
        assert_eq!(t, "1.0 · 10²⁰");
    }

    #[test]
    fn letters_use_tags_and_drop_the_stray_space() {
        let t = text(vec![
            word("of", 200.0, 210.0, 10.0, 576.0, true),
            word("d", 212.0, 217.0, 10.0, 576.0, false),
            word("k", 217.0, 221.0, 7.0, 577.5, true),
            word(",", 221.7, 224.0, 10.0, 576.0, true),
            word("and", 227.0, 240.0, 10.0, 576.0, true),
        ]);
        assert_eq!(t, "of d<sub>k</sub>, and");
    }

    #[test]
    fn script_then_base_text() {
        let t = text(vec![
            word("O(log", 417.8, 442.3, 10.0, 170.5, false),
            word("k", 442.3, 446.5, 7.0, 172.0, true),
            word("(n))", 447.2, 464.8, 10.0, 170.5, false),
        ]);
        assert_eq!(t, "O(log<sub>k</sub>(n))");
        let t = text(vec![
            word("O(n", 264.4, 282.1, 10.0, 147.7, false),
            word("2", 282.1, 286.1, 7.0, 144.1, true),
            word("·", 288.8, 291.6, 10.0, 147.7, true),
            word("d)", 293.8, 302.9, 10.0, 147.7, false),
        ]);
        assert_eq!(t, "O(n² · d)");
    }

    #[test]
    fn nested_scripts() {
        // R^{d_model x d_k}
        let t = text(vec![
            word("in", 300.0, 310.0, 10.0, 213.3, true),
            word("R", 315.6, 322.8, 10.0, 213.3, false),
            word("d", 322.8, 327.0, 7.0, 209.7, false),
            word("model", 327.0, 339.4, 5.0, 210.7, true),
            word("×d", 339.9, 350.3, 7.0, 209.7, false),
            word("k", 350.3, 354.1, 5.0, 210.75, true),
            word(",", 355.2, 357.6, 10.0, 213.3, true),
        ]);
        assert_eq!(t, "in R<sup>d<sub>model</sub>×d<sub>k</sub></sup>,");
    }

    #[test]
    fn words_of_a_run_keep_their_spaces() {
        let t = text(vec![
            word("see", 100.0, 115.0, 10.0, 100.0, false),
            word("[1,", 115.0, 122.0, 7.0, 96.4, true),
            word("2]", 124.5, 130.0, 7.0, 96.4, true),
        ]);
        assert_eq!(t, "see<sup>[1, 2]</sup>");
    }

    #[test]
    fn footnote_marker_attaches() {
        let t = text(vec![
            word("gradients", 174.3, 210.8, 10.0, 613.0, true),
            word("4", 213.3, 216.8, 7.0, 609.4, true),
            word(".", 217.3, 219.7, 10.0, 613.0, true),
        ]);
        assert_eq!(t, "gradients⁴.");
    }

    #[test]
    fn not_scripts() {
        // same baseline, smaller: small caps or a smaller font, not a script
        let t = text(vec![word("A", 0.0, 7.0, 10.0, 100.0, false), word("BC", 7.0, 15.0, 7.0, 100.0, true)]);
        assert_eq!(t, "ABC");
        // far from the previous word
        let t = text(vec![word("see", 0.0, 15.0, 10.0, 100.0, true), word("2", 25.0, 29.0, 7.0, 96.0, true)]);
        assert_eq!(t, "see 2");
        // a drop cap: the small text is the line's own size
        let t = text(vec![
            word("T", 0.0, 30.0, 40.0, 130.0, false),
            word("his", 30.0, 45.0, 10.0, 100.0, true),
            word("is", 48.0, 55.0, 10.0, 100.0, true),
            word("the", 58.0, 70.0, 10.0, 100.0, true),
        ]);
        assert_eq!(t, "This is the");
        // a line's first word
        let t = text(vec![word("4", 0.0, 4.0, 7.0, 96.0, true), word("To", 6.0, 15.0, 10.0, 100.0, true)]);
        assert_eq!(t, "4 To");
    }

    #[test]
    fn space_after_a_script_before_a_word_is_kept() {
        // 10²² atoms: a narrow gap at the base size, but pdftotext saw a space
        let t = text(vec![
            word("10", 0.0, 10.0, 10.0, 100.0, false),
            word("22", 10.0, 17.0, 7.0, 96.0, true),
            word("atoms", 18.0, 40.0, 10.0, 100.0, true),
        ]);
        assert_eq!(t, "10²² atoms");
    }

    #[test]
    fn stacked_scripts_both_attach() {
        // v₀²: the subscript starts under the superscript, inside the run already open
        let t = text(vec![
            word("v", 0.0, 6.0, 10.0, 100.0, false),
            word("2", 6.0, 10.0, 7.0, 96.0, false),
            word("0", 6.0, 10.0, 7.0, 103.0, true),
            word("sin", 13.0, 25.0, 10.0, 100.0, true),
        ]);
        assert_eq!(t, "v²₀ sin");
        // a word starting back inside the base word is not stacked on it
        let t = text(vec![
            word("ab", 0.0, 12.0, 10.0, 100.0, false),
            word("2", 12.0, 16.0, 7.0, 96.0, false),
            word("c", 4.0, 8.0, 7.0, 103.0, true),
        ]);
        assert!(!t.contains('₀') && t.starts_with("ab²"), "{t}");
    }

    #[test]
    fn tall_delimiter_pieces_are_never_scripts_or_bases() {
        // `= ⎛⎝ΔQE⎞⎠ΔL`: the bracket pieces sit high and low by design, smaller than the text
        let t = text(vec![
            word("=", 0.0, 6.0, 10.0, 100.0, true),
            word("⎛⎝", 8.0, 14.0, 8.0, 96.0, false),
            word("ΔQE", 14.0, 30.0, 10.0, 100.0, false),
            word("⎞⎠", 30.0, 36.0, 8.0, 104.0, false),
            word("ΔL", 36.0, 48.0, 10.0, 100.0, true),
        ]);
        assert_eq!(t, "= ⎛⎝ΔQE⎞⎠ΔL");
        // a real subscript after a bracket piece's word still attaches to its own base
        let t = text(vec![
            word("⎡(ε", 0.0, 12.0, 10.0, 100.0, false),
            word("1", 12.0, 16.0, 7.0, 103.0, true),
            word("⎤⎦", 20.0, 26.0, 8.0, 96.0, true),
        ]);
        assert_eq!(t, "⎡(ε₁ ⎤⎦");
        let t = text(vec![word("(ε", 0.0, 12.0, 10.0, 100.0, false), word("1", 12.0, 16.0, 7.0, 103.0, true)]);
        assert_eq!(t, "(ε₁");
    }

    #[test]
    fn html_cells_keep_script_tags_only() {
        assert_eq!(html_cell("d\u{3}k\u{4} <sub>x</sub>"), "d<sub>k</sub> &lt;sub&gt;x&lt;/sub&gt;");
    }
}
