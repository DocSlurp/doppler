//! Typeset math from glyph records (`pdftotext -glyphs`): find formulas on a page, read
//! their structure and replace their words with LaTeX (`$...$` inline, `$$...$$` display).
//!
//! Two sources, cheapest first:
//! - **ActualText LaTeX** (tier A): producers such as axessibility and accsupp put the
//!   formula's LaTeX source in a marked-content `/ActualText`. A span whose text parses as
//!   LaTeX (commands, scripts or groups; balanced braces) is used as is.
//! - **Glyph layout** (tier C): glyphs whose font, code point or geometry is math evidence
//!   form runs on lines and clusters of lines; [`layout`] builds the formula and its LaTeX
//!   with a doubt score. A formula with too much doubt, an unknown glyph or a work-limit hit
//!   keeps its original words, and its page is listed as uncertain so that a caller can send
//!   only those pages to a vision model.
//!
//! Glyph identities come only from the text layer: a formula is never given a symbol that
//! no glyph drew.

pub mod layout;
pub mod symbols;

use std::rc::Rc;

use crate::model::{Glyph, Line, Page, Rule, UniSource, Word};
use layout::{Atom, Bar, Ctx};
use symbols::{Class, FontRole};

/// Limits and thresholds of the math reader.
#[derive(Clone, Debug)]
pub struct MathOptions {
    /// formulas whose doubt is above this keep their original words
    pub max_doubt: f64,
    /// glyphs per formula; larger formulas keep their words
    pub max_formula_glyphs: usize,
    /// layout work units per formula and per page
    pub max_formula_work: u64,
    pub max_page_work: u64,
    /// pages with more glyphs, lines or rules than this are not read for math (the page-level
    /// passes compare lines with lines)
    pub max_page_glyphs: usize,
    pub max_page_lines: usize,
    pub max_page_rules: usize,
    /// bars per formula
    pub max_formula_bars: usize,
}

impl Default for MathOptions {
    fn default() -> Self {
        MathOptions {
            max_doubt: 0.45,
            max_formula_glyphs: 1500,
            max_formula_work: 200_000,
            max_page_work: 2_000_000,
            max_page_glyphs: 60_000,
            max_page_lines: 5_000,
            max_page_rules: 5_000,
            max_formula_bars: 200,
        }
    }
}

/// What the math reader did on one page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageMath {
    /// Document page number when collected by the converter.
    pub document_page: Option<u32>,
    pub inline: usize,
    pub display: usize,
    /// formulas taken from ActualText LaTeX
    pub actual_text: usize,
    /// formulas found but left as text (too doubtful, unknown glyphs, or limits)
    pub uncertain: usize,
    /// why formulas stayed text: an unknown glyph, too much doubt, a cap or failed parse,
    /// ActualText that is not LaTeX mixed with glyphs
    pub uncertain_unknown: usize,
    pub uncertain_doubt: usize,
    pub uncertain_limit: usize,
    pub uncertain_mixed: usize,
    /// formulas written with an unknown glyph shown as a placeholder (`\boxed{?}`); their page is
    /// listed as uncertain too
    pub partial: usize,
    /// the page was not read for math (too many glyphs, or no glyph records)
    pub skipped: bool,
    /// math glyphs the page drew outside any formula that was rewritten
    pub math_glyphs_left: usize,
    /// math glyphs (math font or math code point) the page drew
    pub math_glyphs: usize,
    /// most of the page's text is an invisible layer (OCR over a scan): not read for math
    pub ocr_layer: bool,
    /// most of the page's characters are controls, U+FFFD, private-use values or glyphs that
    /// decode to nothing: the text layer cannot be read
    pub unreadable: bool,
    /// regions a vision model should read instead, at most [`MAX_PAGE_REGIONS`] (the rest are
    /// counted in `regions_dropped`): a formula left as text or written with a placeholder,
    /// or the whole page when it was not read (box x0, y0, x1, y1 in points, top-left
    /// origin, as the page's words; reason)
    pub uncertain_regions: Vec<UncertainRegion>,
    pub regions_dropped: usize,
}

/// One region of a page whose math is uncertain.
#[derive(Clone, Debug, PartialEq)]
pub struct UncertainRegion {
    pub bbox: (f64, f64, f64, f64),
    /// unknownGlyph, doubt, limit, mixedActualText, partial (written with a placeholder),
    /// ocrLayer, unreadable, glyphsTruncated
    pub reason: &'static str,
}

/// The most uncertain regions listed for one page.
pub const MAX_PAGE_REGIONS: usize = 32;

impl PageMath {
    fn region(&mut self, bbox: (f64, f64, f64, f64), reason: &'static str) {
        if self.uncertain_regions.len() < MAX_PAGE_REGIONS {
            self.uncertain_regions.push(UncertainRegion { bbox, reason });
        } else {
            self.regions_dropped += 1;
        }
    }

    fn whole_page(&mut self, page: &Page, reason: &'static str) {
        self.uncertain_regions.clear();
        self.regions_dropped = 0;
        self.region((0.0, 0.0, page.width.max(0.0), page.height.max(0.0)), reason);
    }
}

/// How strongly a glyph says "math".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Ev {
    Text,
    /// digits, ASCII operators and punctuation in a text font
    Weak,
    /// a short italic word in a text font (variables in Word/OMML and LibreOffice)
    Var,
    /// a math font or a math code point
    Strong,
}

/// One glyph of a line, with its word and its evidence.
#[derive(Clone, Debug)]
struct G {
    word: usize,
    atom: Atom,
    ev: Ev,
    /// raw text of the glyph (for words that keep part of their glyphs)
    text: String,
}

fn math_codepoint(c: char) -> bool {
    matches!(c,
        '\u{2190}'..='\u{21ff}' | '\u{2200}'..='\u{22ff}' | '\u{2308}'..='\u{230b}' | '\u{239b}'..='\u{23b3}' | '\u{27c0}'..='\u{27ff}'
        | '\u{2980}'..='\u{2aff}' | '\u{1d400}'..='\u{1d7ff}' | 'ℝ' | 'ℕ' | 'ℤ' | 'ℚ' | 'ℂ' | 'ℓ' | 'ℏ' | '℘' | '±' | '×' | '÷')
}

/// Symbols that open list items or mark footnotes; alone they are not math.
fn list_mark(t: &str) -> bool {
    matches!(
        t,
        "•" | "◦"
            | "∙"
            | "·"
            | "∗"
            | "†"
            | "‡"
            | "§"
            | "¶"
            | "⋆"
            | "★"
            | "–"
            | "—"
            | "\u{f0b7}"
            | "\u{f0a7}"
            | "−"
    )
}

/// `(1)`, `(2.3)`, `(4a)`, `[5]`: an equation number at the end of a display.
pub(crate) fn equation_label(t: &str) -> bool {
    let inner = t
        .strip_prefix('(')
        .and_then(|r| r.strip_suffix(')'))
        .or_else(|| t.strip_prefix('[').and_then(|r| r.strip_suffix(']')));
    let Some(inner) = inner else { return false };
    !inner.is_empty()
        && inner.len() <= 12
        && inner.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && inner.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '′' | '\''))
        && inner.chars().any(|c| c.is_ascii_digit())
}

/// The atoms of one line's glyphs. Words without glyph records give no atoms (their glyphs
/// count as text).
/// Per font of a page: its math role and whether it is italic (computed once per page).
type FontFacts = [(FontRole, bool)];

fn font_facts(page: &Page) -> Vec<(FontRole, bool)> {
    page.fonts.iter().map(|f| (symbols::font_role(&f.name), symbols::font_bold_italic(&f.name).1)).collect()
}

fn facts_of(facts: &FontFacts, g: &Glyph) -> (FontRole, bool) {
    g.font.and_then(|i| facts.get(i as usize).copied()).unwrap_or((FontRole::Text, false))
}

fn line_glyphs(page: &Page, line: &Line, facts: &FontFacts) -> Vec<G> {
    let mut out = Vec::new();
    for (wi, w) in line.words.iter().enumerate() {
        let gs = page.word_glyphs(w);
        if gs.is_empty() {
            out.push(G { word: wi, atom: text_atom(w), ev: Ev::Text, text: w.text.to_string() });
            continue;
        }
        if gs.len() == 1
            && gs[0].src == UniSource::ActualText
            && (w.text.chars().count() > 4 || actual_text_latex(&w.text).is_some())
        {
            // the text of an /ActualText span: math only when it is LaTeX
            let ev = if actual_text_latex(&w.text).is_some() { Ev::Strong } else { Ev::Text };
            out.push(G { word: wi, atom: text_atom(w), ev, text: w.text.to_string() });
            continue;
        }
        let letters = gs.iter().filter(|g| g.text.chars().all(|c| c.is_alphabetic())).count();
        let start = out.len();
        for (gi, g) in gs.iter().enumerate() {
            // invisible glyphs (zero-width spaces, word joiners) carry nothing
            if !g.text.is_empty()
                && g.text.chars().all(|c| matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}'))
            {
                continue;
            }
            let (atom, ev) = glyph_atom(page, facts, w, g, gi == 0, letters);
            out.push(G { word: wi, atom, ev, text: g.text.to_string() });
        }
        // an upright operator name (lim, sin, rank) is a math candidate
        let word = &mut out[start..];
        let letters: String = word.iter().map(|g| g.atom.sym.text.as_str()).collect();
        if word.iter().all(|g| g.ev == Ev::Text && g.atom.upright_text)
            && (symbols::function_name(&letters).is_some() || symbols::operator_name(&letters))
        {
            for g in word.iter_mut() {
                g.ev = Ev::Weak;
            }
        }
        // text-font letters in a word with math glyphs (the d of \mathrm{d}t, a function name
        // next to its argument) belong to the math, unless they spell a longer word
        if word.iter().any(|g| g.ev == Ev::Strong) {
            let text_letters =
                word.iter().filter(|g| g.ev == Ev::Text && g.atom.sym.text.chars().all(char::is_alphabetic)).count();
            if text_letters <= 3 {
                for g in word.iter_mut().filter(|g| g.ev == Ev::Text) {
                    g.ev = Ev::Weak;
                }
            }
        }
    }
    out
}

fn text_atom(w: &Word) -> Atom {
    Atom {
        x0: w.x0,
        x1: w.x1,
        base: w.base,
        size: w.size.max(1.0),
        sym: symbols::Sym {
            text: w.text.to_string(),
            class: Class::Ord,
            style: symbols::Style::Default,
            big: false,
            piece: None,
            known: true,
        },
        role: FontRole::Text,
        upright_text: false,
        tex_ext: false,
        word_start: true,
        span: None,
    }
}

fn glyph_atom(page: &Page, facts: &FontFacts, w: &Word, g: &Glyph, first: bool, letters: usize) -> (Atom, Ev) {
    let font = page.font(g);
    let (role, italic) = facts_of(facts, g);
    let fallback = g.src == UniSource::Code;
    // invisible and control characters say nothing
    let text: String = g
        .text
        .chars()
        .filter(|&c| !(c < ' ' || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}')))
        .collect();
    let mut sym = symbols::classify(role, g.name.as_deref(), &text, g.code, fallback);
    // letters of an italic font of a math family (KaTeX_Math-Italic) are math italic
    if italic && sym.style == symbols::Style::Upright && role == FontRole::UnicodeMath {
        sym.style = symbols::Style::Default;
    }
    // a math font whose text is a raw-code guess (no ToUnicode entry, no usable name) or a
    // Latin-1 letter is badly encoded: its symbols are unknown, not guessed
    if role.is_math() && role != FontRole::Symbol {
        let named = g.name.as_deref().is_some_and(|n| {
            symbols::classify(role, Some(n), "", g.code, true).known && !n.starts_with('g') && !n.starts_with("cid")
        });
        let latin1 = sym.text.chars().any(|c| {
            ('\u{c0}'..='\u{24f}').contains(&c) && c != '×' && c != '÷' || ('\u{2018}'..='\u{201f}').contains(&c)
        });
        if (fallback && !named && !g.text.is_empty()) || latin1 {
            sym.known = false;
        }
    }
    let size = g.size.unwrap_or(w.size).max(1.0);
    let base = g.base.unwrap_or(w.base);
    let c = sym.text.chars().next();
    let ev = if role.is_math() {
        Ev::Strong
    } else if sym.class == Class::Accent {
        Ev::Weak
    } else if sym.text.chars().any(math_codepoint)
        || sym.class == Class::LargeOp
        || sym.class == Class::Radical
        || sym.piece.is_some()
        || sym.big
    {
        Ev::Strong
    } else if let Some(c) = c {
        if c.is_ascii_digit() || "+=<>()[]/|,.:;!'*-".contains(c) {
            Ev::Weak
        } else if c.is_alphabetic() && italic && letters <= 2 && c.is_ascii() {
            Ev::Var
        } else if ('\u{391}'..='\u{3f6}').contains(&c) && letters <= 2 {
            Ev::Weak
        } else {
            Ev::Text
        }
    } else {
        Ev::Text
    };
    let upright_text = matches!(role, FontRole::Text) && !italic && c.is_some_and(|c| c.is_alphabetic());
    // a zero-width spacing mark right after a glyph is an accent (tagged PDFs give accents
    // as ActualText ˆ ¯ → . ¨)
    let mut sym = sym;
    if g.w <= 0.01 && sym.class != Class::Accent {
        let acc = match sym.text.as_str() {
            "ˆ" | "^" => Some('\u{302}'),
            "¯" | "‾" => Some('\u{304}'),
            "˜" | "~" => Some('\u{303}'),
            "→" | "⃗" => Some('\u{20d7}'),
            "." | "˙" => Some('\u{307}'),
            "¨" => Some('\u{308}'),
            "´" => Some('\u{301}'),
            "`" => Some('\u{300}'),
            "˘" => Some('\u{306}'),
            "ˇ" => Some('\u{30c}'),
            _ => None,
        };
        if let Some(a) = acc {
            sym.text = a.to_string();
            sym.class = Class::Accent;
        }
    }
    let tex_ext = role == FontRole::MathExtension && !font.is_some_and(|f| f.cid);
    let atom = Atom {
        x0: g.x,
        x1: g.x + g.w.max(0.0),
        base,
        size,
        sym,
        role,
        upright_text,
        tex_ext,
        word_start: first,
        span: None,
    };
    (atom, ev)
}

/// An atom for a named glyph that belongs to no word.
fn extra_atom(page: &Page, facts: &FontFacts, g: &Glyph) -> Atom {
    let font = page.font(g);
    let (role, _) = facts_of(facts, g);
    let mut sym = symbols::classify(role, g.name.as_deref(), &g.text, g.code, true);
    // only names the tables know: a raw code says nothing
    sym.known = sym.known && g.name.is_some() && !sym.text.is_empty() && !sym.text.chars().all(char::is_whitespace);
    let size = g.size.unwrap_or(10.0).max(1.0);
    Atom {
        x0: g.x,
        x1: g.x + g.w.max(0.0),
        base: g.base.unwrap_or(0.0),
        size,
        sym,
        role,
        upright_text: false,
        tex_ext: role == FontRole::MathExtension && !font.is_some_and(|f| f.cid),
        word_start: true,
        span: None,
    }
}

/// Merge runs of upright letters of one word into one atom: an operator name (lim, rank) or a
/// word of text, so that limits and labels sit under and over the whole word.
fn merge_operator_names(atoms: &mut Vec<Atom>) {
    let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
    let mut i = 0;
    while i < atoms.len() {
        let letter = |a: &Atom| {
            a.upright_text
                && a.sym.style == symbols::Style::Default
                && a.sym.text.len() == 1
                && a.sym.text.chars().all(|c| c.is_ascii_alphabetic())
        };
        if letter(&atoms[i]) {
            let mut j = i + 1;
            while j < atoms.len()
                && letter(&atoms[j])
                && !atoms[j].word_start
                && (atoms[j].base - atoms[i].base).abs() < 0.1 * atoms[i].size
                && atoms[j].x0 - atoms[j - 1].x1 < 0.15 * atoms[i].size
            {
                j += 1;
            }
            let name: String = atoms[i..j].iter().map(|a| a.sym.text.as_str()).collect();
            if j - i >= 2 {
                let mut a = atoms[i].clone();
                a.x1 = atoms[j - 1].x1;
                a.sym.text = name;
                out.push(a);
                i = j;
                continue;
            }
        }
        out.push(atoms[i].clone());
        i += 1;
    }
    // lim sup, lim inf (and arg max, arg min) set as two words are one operator
    let mut merged: Vec<Atom> = Vec::with_capacity(out.len());
    for a in out {
        if let Some(prev) = merged.last_mut()
            && prev.upright_text
            && a.upright_text
            && matches!((prev.sym.text.as_str(), a.sym.text.as_str()), ("lim", "sup" | "inf") | ("arg", "max" | "min"))
            && a.x0 - prev.x1 < 0.5 * a.size
            && (a.base - prev.base).abs() < 0.1 * a.size
        {
            prev.sym.text = format!("{}{}", prev.sym.text, a.sym.text);
            prev.x1 = a.x1;
            continue;
        }
        merged.push(a);
    }
    *atoms = merged;
}

/// Is the glyph an operator that must not start or end a formula?
fn dangling(g: &G) -> bool {
    let t = g.atom.sym.text.as_str();
    g.ev == Ev::Weak && matches!(t, "," | "." | ";" | ":" | "!" | "?" | "-" | "*" | "'" | "/")
}

/// Runs of math glyphs on one line: `(start, end)` glyph indices, end exclusive.
fn runs(gs: &[G]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < gs.len() {
        if gs[i].ev == Ev::Text {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < gs.len() && gs[j].ev != Ev::Text {
            j += 1;
        }
        let (mut s, mut e) = (i, j);
        // trim dangling punctuation and unmatched brackets of a text font
        loop {
            let before = (s, e);
            while s < e && dangling(&gs[s]) {
                s += 1;
            }
            while e > s && dangling(&gs[e - 1]) {
                e -= 1;
            }
            let opens = |t: &str| matches!(t, "(" | "[");
            let closes = |t: &str| matches!(t, ")" | "]");
            let depth = |a: usize, b: usize| {
                let mut d = 0i32;
                let mut min = 0i32;
                for g in &gs[a..b] {
                    if opens(&g.atom.sym.text) {
                        d += 1;
                    } else if closes(&g.atom.sym.text) {
                        d -= 1;
                        min = min.min(d);
                    }
                }
                (d, min)
            };
            let (d, min) = depth(s, e);
            if d > 0 && s < e && opens(&gs[s].atom.sym.text) && gs[s].ev == Ev::Weak {
                s += 1;
            } else if min < 0 && e > s && closes(&gs[e - 1].atom.sym.text) && gs[e - 1].ev == Ev::Weak {
                e -= 1;
            }
            if (s, e) == before {
                break;
            }
        }
        // a run that starts with a script takes the short word just before it as its base
        // (an upright e before a math exponent)
        if s > 0 && s < e && gs[s - 1].ev == Ev::Text {
            let line_size = gs.iter().map(|g| g.atom.size).fold(0.0, f64::max).max(1.0);
            let (first, prev) = (&gs[s].atom, &gs[s - 1].atom);
            let script = first.size < 0.85 * prev.size && (first.base - prev.base).abs() > 0.1 * prev.size;
            let w = gs[s - 1].word;
            let start = (0..s).rev().take_while(|&k| gs[k].word == w).last().unwrap_or(s - 1);
            let short =
                s - start <= 4 && gs[start..s].iter().all(|g| g.atom.sym.text.chars().all(char::is_alphanumeric));
            if script && short && first.x0 - prev.x1 < 0.25 * line_size {
                s = start;
            }
        }
        let strong = gs[s..e].iter().filter(|g| g.ev == Ev::Strong).count();
        let lone_mark = e - s == 1 && list_mark(&gs[s].atom.sym.text);
        if strong > 0 && !lone_mark && s < e {
            // Pulling a whole word into a script's base can reach a prior run in
            // that word. Read the union once, never schedule overlapping rewrites.
            if let Some(last) = out.last_mut().filter(|last| s < last.1) {
                last.1 = last.1.max(e);
            } else {
                out.push((s, e));
            }
        }
        i = j;
    }
    // a gap of more than two and a half sizes inside a run is a column gap (check marks or
    // values in the cells of a table row), never space inside one formula: split there, and
    // keep the parts that still have a math glyph
    let mut split: Vec<(usize, usize)> = Vec::with_capacity(out.len());
    for (s, e) in out {
        let mut a = s;
        for k in s + 1..=e {
            let cut = k == e || {
                let (p, q) = (&gs[k - 1].atom, &gs[k].atom);
                q.x0 - p.x1 > 2.5 * p.size.max(q.size)
            };
            if cut {
                let strong = gs[a..k].iter().any(|g| g.ev == Ev::Strong);
                if strong && !(k - a == 1 && list_mark(&gs[a].atom.sym.text)) {
                    split.push((a, k));
                }
                a = k;
            }
        }
    }
    split
}

/// A line as glyphs and its runs.
struct LineMath {
    gs: Vec<G>,
    runs: Vec<(usize, usize)>,
    /// every glyph is math (except an equation label at the end)
    math_only: bool,
    /// glyph index where an equation label starts
    label: Option<usize>,
    strong: bool,
    /// the line is only an equation number
    label_only: bool,
}

fn analyse_line(page: &Page, line: &Line, facts: &FontFacts) -> LineMath {
    let gs = line_glyphs(page, line, facts);
    // an equation label: the last words (a label can be cut into touching words, `(3.` `6)`)
    let nw = line.words.len();
    let mut label = None;
    let mut label_only = false;
    for sw in (nw.saturating_sub(3)..nw).rev() {
        let ws = &line.words[sw..];
        let touching = ws.windows(2).all(|p| p[1].x0 - p[0].x1 < 0.3 * p[0].size.max(1.0));
        let text: String = ws.iter().map(|w| w.text.trim()).collect();
        if !touching || !equation_label(&text) {
            continue;
        }
        if sw == 0 {
            // a line that is only an equation number (Word sets it apart with a tab)
            label_only = true;
            break;
        }
        let (w, prev) = (&line.words[sw], &line.words[sw - 1]);
        let size = w.size.max(1.0);
        let gap = w.x0 - prev.x1;
        let Some(at) = gs.iter().position(|g| g.word == sw) else { break };
        // Require geometric separation even after a pure math run: adjacent numeric
        // parentheses can be a function argument or a factor, regardless of their font.
        let math_line = at > 0 && gs[..at].iter().all(|g| g.ev != Ev::Text);
        if gap > 2.0 * size || (math_line && gap >= 0.5 * size) {
            label = Some(at);
        }
        break;
    }
    if label_only {
        return LineMath { gs, runs: Vec::new(), math_only: false, label: None, strong: false, label_only };
    }
    let body = &gs[..label.unwrap_or(gs.len())];
    let runs = runs(body);
    let strong = body.iter().any(|g| g.ev == Ev::Strong);
    let non_text = !body.is_empty() && body.iter().all(|g| g.ev != Ev::Text);
    let math_only = non_text;
    LineMath { gs, runs, math_only, label, strong, label_only }
}

/// Text of ActualText LaTeX, cleaned, if the span is LaTeX.
pub fn actual_text_latex(t: &str) -> Option<String> {
    let t = t.trim();
    if t.is_empty() || t.len() > 4000 || t.contains('$') || t.chars().any(|c| (c as u32) < 0x20 && c != '\t') {
        return None;
    }
    let b = t.as_bytes();
    let command = b.windows(3).any(|w| w[0] == b'\\' && w[1].is_ascii_alphabetic() && w[2].is_ascii_alphabetic());
    let script = b
        .windows(2)
        .any(|w| (w[0] == b'^' || w[0] == b'_') && (w[1] == b'{' || w[1].is_ascii_alphanumeric() || w[1] == b'\\'));
    if !(command || script) {
        return None;
    }
    // balanced braces, and environments that are closed
    let mut depth = 0i32;
    let mut prev = ' ';
    for c in t.chars() {
        if prev != '\\' {
            if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
        }
        prev = if prev == '\\' && c == '\\' { ' ' } else { c };
    }
    if depth != 0 || t.matches("\\begin{").count() != t.matches("\\end{").count() {
        return None;
    }
    for bad in [
        "\\documentclass",
        "\\begin{document}",
        "\\input",
        "\\include",
        "\\def",
        "\\newcommand",
        "\\write",
        "\\immediate",
        "\\catcode",
    ] {
        if t.contains(bad) {
            return None;
        }
    }
    // labels and numbering are not part of the formula
    let mut s = t.to_string();
    while let Some(k) = s.find("\\label{") {
        let rest = &s[k + 7..];
        let Some(end) = rest.find('}') else { break };
        s.replace_range(k..k + 7 + end + 1, "");
    }
    for drop in ["\\nonumber", "\\notag"] {
        s = s.replace(drop, "");
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then_some(s)
}

/// The rules of a page that can be fraction bars or vincula, as bars. Rules of a table grid
/// are not: a rule with another rule of the same extent a short step above or below it (the
/// borders of the cells of one column, row after row) is a table border, not a fraction bar.
/// `em` is the page's typical text size. The bars come sorted by y.
fn bars_of(rules: &[Rule], em: f64) -> Vec<Bar> {
    let mut bars: Vec<Bar> = rules
        .iter()
        .filter(|r| !r.boxed && r.x1 - r.x0 > 0.8 && r.y1 - r.y0 <= 1.6 && (r.x1 - r.x0) > 2.0 * (r.y1 - r.y0))
        .map(|r| Bar { x0: r.x0, x1: r.x1, y: (r.y0 + r.y1) / 2.0 })
        .collect();
    // sorted by y: callers look up the bars of a y window by binary search
    bars.sort_by(|a, b| a.y.total_cmp(&b.y));
    if bars.len() > 4000 {
        return bars;
    }
    let tol = 0.3 * em;
    let reach = 2.2 * em;
    let mut grid = vec![false; bars.len()];
    for i in 0..bars.len() {
        for j in i + 1..bars.len() {
            if bars[j].y - bars[i].y > reach {
                break;
            }
            if bars[j].y - bars[i].y > 0.3 * em
                && (bars[j].x0 - bars[i].x0).abs() <= tol
                && (bars[j].x1 - bars[i].x1).abs() <= tol
            {
                grid[i] = true;
                grid[j] = true;
            }
        }
    }
    let mut k = 0;
    bars.retain(|_| {
        k += 1;
        !grid[k - 1]
    });
    bars
}

/// A short bar with a short line centred over it and another under it is a fraction even
/// when its text is in a text font (`\frac{\text{a}}{\text{b}}`); so are the lines on the
/// bar's axis just beside it. Their glyphs become math candidates. At least one glyph of the
/// group must already be math evidence (an operator or a math font), so table rules with
/// cells above and below do not qualify.
fn fraction_evidence(page: &Page, lines: &mut [LineMath], bars: &[Bar]) {
    if bars.len() > 2000 || lines.len() > 5000 {
        return;
    }
    let ext = |l: &LineMath| {
        let x0 = l.gs.iter().map(|g| g.atom.x0).fold(f64::INFINITY, f64::min);
        let x1 = l.gs.iter().map(|g| g.atom.x1).fold(f64::NEG_INFINITY, f64::max);
        let s = l.gs.iter().map(|g| g.atom.size).fold(1.0, f64::max);
        (x0, x1, s)
    };
    let exts: Vec<(f64, f64, f64)> = lines.iter().map(|l| ext(l)).collect();
    let mut promote: Vec<usize> = Vec::new();
    for b in bars {
        if b.x1 - b.x0 > 0.5 * page.width {
            continue;
        }
        let (mut num, mut den): (Option<(usize, f64)>, Option<(usize, f64)>) = (None, None);
        let mut side: Vec<usize> = Vec::new();
        for (li, l) in lines.iter().enumerate() {
            if l.gs.is_empty() || l.gs.len() > 80 {
                continue;
            }
            let (x0, x1, s) = exts[li];
            let base = page.lines[li].base();
            let centred = x0 >= b.x0 - 0.5 * s
                && x1 <= b.x1 + 0.5 * s
                && ((x0 + x1) / 2.0 - (b.x0 + b.x1) / 2.0).abs() <= 0.25 * (b.x1 - b.x0) + 0.5 * s;
            if centred && base < b.y && b.y - base < 1.6 * s && num.is_none_or(|(_, d)| b.y - base < d) {
                num = Some((li, b.y - base));
            } else if centred && base > b.y && base - b.y < 2.2 * s && den.is_none_or(|(_, d)| base - b.y < d) {
                den = Some((li, base - b.y));
            } else if (base - b.y).abs() < 0.8 * s
                && (x1 < b.x0 && b.x0 - x1 < 1.5 * s || x0 > b.x1 && x0 - b.x1 < 1.5 * s)
                && page.lines[li].words.len() <= 8
            {
                side.push(li);
            }
        }
        let (Some((n, _)), Some((d, _))) = (num, den) else { continue };
        let (nx0, nx1, _) = exts[n];
        let (dx0, dx1, s) = exts[d];
        if b.x1 - b.x0 > (nx1 - nx0).max(dx1 - dx0) + 2.0 * s {
            continue;
        }
        let group: Vec<usize> = [n, d].into_iter().chain(side.iter().copied()).collect();
        let evidence = group.iter().any(|&li| {
            lines[li].gs.iter().any(|g| {
                g.ev == Ev::Strong || (g.ev == Ev::Weak && matches!(g.atom.sym.class, Class::Rel | Class::Bin))
            })
        });
        if evidence {
            promote.extend(group);
        }
    }
    for li in promote {
        let l = &mut lines[li];
        for g in l.gs.iter_mut() {
            if g.ev == Ev::Text {
                g.ev = Ev::Weak;
            }
        }
        l.math_only = true;
        l.strong = true;
    }
}

/// Short upright words on a displayed math line (`\mathrm{m}\,\mathrm{s}^{-1}`,
/// `\text{if}`) are part of the formula. The line must be set off from the prose around it,
/// have math glyphs, and have no text word longer than three letters.
fn display_text_words(page: &Page, lines: &mut [LineMath]) {
    let n = lines.len();
    for li in 0..n {
        let l = &lines[li];
        if l.math_only || !l.strong || l.gs.len() > 200 {
            continue;
        }
        let end = l.label.unwrap_or(l.gs.len());
        let body = &l.gs[..end];
        let strong = body.iter().filter(|g| g.ev == Ev::Strong).count();
        // text words: all short, or (on a centred line) a few words of any length
        let (mut short, mut words, mut text) = (true, 0usize, 0usize);
        let mut k = 0;
        while k < body.len() {
            if body[k].ev != Ev::Text {
                k += 1;
                continue;
            }
            let w = body[k].word;
            let letters = page.lines[li].words[w].text.chars().filter(|c| c.is_alphabetic()).count();
            short &= letters <= 3;
            words += 1;
            while k < body.len() && body[k].word == w {
                text += 1;
                k += 1;
            }
        }
        // set off from prose: not starting at the left edge of the lines near it
        let line = &page.lines[li];
        let size = line.size().max(1.0);
        let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
        for (k, o) in page.lines.iter().enumerate() {
            if k == li || lines[k].math_only || lines[k].strong {
                continue;
            }
            let near =
                (o.y1 > line.y0 - 6.0 * size && o.y0 < line.y0) || (o.y0 < line.y1 + 6.0 * size && o.y1 > line.y1);
            if near && o.x1 > line.x0 - 2.0 * size && o.x0 < line.x1 + 2.0 * size {
                left = left.min(o.x0);
                right = right.max(o.x1);
            }
        }
        if left.is_finite() && line.x0 - left <= 1.5 * size {
            continue;
        }
        let centred = left.is_finite()
            && right > left
            && (((line.x0 + line.x1) / 2.0) - (left + right) / 2.0).abs() <= 0.12 * (right - left)
            && line.x1 - line.x0 <= 0.85 * (right - left)
            || line.x0 - left >= 4.0 * size;
        // a display is set apart vertically: prose lines around it are more than a line pitch
        // away (indented prose and list items have the normal pitch)
        let lb = line.base();
        let blank = |o: &Line| {
            o.words.iter().all(|w| {
                w.text.chars().all(|c| {
                    c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
                })
            })
        };
        let isolated = page.lines.iter().enumerate().all(|(k, o)| {
            k == li
                || blank(o)
                || lines[k].math_only
                || lines[k].strong
                || o.x1 < line.x0 - 2.0 * size
                || o.x0 > line.x1 + 2.0 * size
                || (o.base() - lb).abs() >= 1.6 * size
        });
        if !isolated {
            continue;
        }
        let ok = if short {
            text * 2 <= body.len()
        } else {
            centred && strong >= 2 && words <= 10 && text * 4 <= body.len() * 3
        };
        if !ok {
            continue;
        }
        let l = &mut lines[li];
        for g in l.gs[..end].iter_mut() {
            if g.ev == Ev::Text {
                g.ev = Ev::Weak;
            }
        }
        l.math_only = true;
        l.runs = vec![(0, end)];
    }
}

/// A line of smaller glyphs just over or under a math line, each of its words set over a math
/// symbol of that line, holds labels or limits (`\xrightarrow{f}`, `\overset{def}{=}`,
/// `\lim_{x\to 0}`): its glyphs are math candidates.
fn stacked_labels(page: &Page, lines: &mut [LineMath]) {
    if lines.len() > 3000 {
        return;
    }
    let size_of = |l: &LineMath| l.gs.iter().map(|g| g.atom.size).fold(0.0, f64::max).max(1.0);
    let mut promote = Vec::new();
    for (li, l) in lines.iter().enumerate() {
        if l.math_only || l.gs.is_empty() || l.gs.len() > 40 {
            continue;
        }
        let ls = size_of(l);
        let lbase = page.lines[li].base();
        let (lx0, lx1) = (page.lines[li].x0, page.lines[li].x1);
        for (mi, m) in lines.iter().enumerate() {
            if mi == li || !(m.math_only || !m.runs.is_empty()) || m.gs.len() > 400 {
                continue;
            }
            let ms = size_of(m);
            if ls > 0.85 * ms {
                continue;
            }
            let mbase = page.lines[mi].base();
            let dy = lbase - mbase;
            // over: its baseline up to 1.1 em above; under: up to 1.2 em below
            if !((-1.1 * ms..-0.45 * ms).contains(&dy) || (0.45 * ms..1.2 * ms).contains(&dy)) {
                continue;
            }
            if lx0 < page.lines[mi].x0 - ms || lx1 > page.lines[mi].x1 + ms {
                continue;
            }
            // every word over or under a math symbol of the main line
            let math: Vec<(f64, f64)> =
                m.gs.iter().filter(|g| g.ev != Ev::Text).map(|g| (g.atom.x0, g.atom.x1)).collect();
            let all = page.lines[li]
                .words
                .iter()
                .all(|w| math.iter().any(|&(a, b)| w.x1 > a - 0.3 * ms && w.x0 < b + 0.3 * ms));
            if all && !math.is_empty() {
                promote.push(li);
                break;
            }
        }
    }
    for li in promote {
        let l = &mut lines[li];
        for g in l.gs.iter_mut() {
            if g.ev == Ev::Text {
                g.ev = Ev::Weak;
            }
        }
        l.math_only = true;
        l.strong = true;
        l.runs = vec![(0, l.gs.len())];
    }
}

/// A formula found on a page: glyphs of some lines, and how to put it back.
struct Formula {
    /// (line, glyph start, glyph end) pieces, the first is the anchor
    parts: Vec<(usize, usize, usize)>,
    display: bool,
    /// the anchor line's equation label glyph start, for displays
    label: Option<usize>,
    /// lines that are only an equation number beside this display
    label_lines: Vec<usize>,
}

/// Read the math of a page and rewrite its lines. `bars` are the page's thin rules.
pub fn rewrite_page(page: &Page, opts: &MathOptions) -> (Vec<Rc<Line>>, PageMath) {
    rewrite_page_with(page, opts, None)
}

/// [`rewrite_page`], with tables claimed first: the lines of every table the table finder sees
/// on the page (gutter and ruled tables, with layout parameters `tables`) are not read for
/// math, unless the table is typeset math itself (a matrix between big delimiters, or a system
/// of equations whose every row has a math relation and whose glyphs are mostly math). With
/// `--math` a table never turns into a formula.
pub fn rewrite_page_with(
    page: &Page,
    opts: &MathOptions,
    tables: Option<&crate::params::Params>,
) -> (Vec<Rc<Line>>, PageMath) {
    let mut stats = PageMath::default();
    if page.glyphs_truncated {
        stats.skipped = true;
        stats.uncertain = 1;
        stats.uncertain_limit = 1;
        stats.whole_page(page, "glyphsTruncated");
        return (escape_dollars(&page.lines), stats);
    }
    if page.glyphs.is_empty()
        || page.glyphs.len() > opts.max_page_glyphs
        || page.lines.len() > opts.max_page_lines
        || page.rules.len() > opts.max_page_rules
    {
        stats.skipped = true;
        return (escape_dollars(&page.lines), stats);
    }
    // an OCR layer (invisible text over a scan) and an unreadable text layer go to OCR or a
    // vision model instead
    let words: Vec<&Word> = page.lines.iter().flat_map(|l| l.words.iter()).collect();
    let invisible = words.iter().filter(|w| w.shown.map_or(w.invisible, |shown| !shown)).count();
    if !words.is_empty() && invisible * 2 > words.len() {
        stats.ocr_layer = true;
        stats.whole_page(page, "ocrLayer");
        return (escape_dollars(&page.lines), stats);
    }
    let (mut chars, mut bad) = (0usize, 0usize);
    for w in &words {
        for g in page.word_glyphs(w) {
            chars += 1;
            let junk = |c: char| {
                (c < ' ' && c != '\t')
                    || ('\u{80}'..='\u{9f}').contains(&c)
                    || c == '\u{fffd}'
                    || ('\u{e000}'..='\u{f8ff}').contains(&c)
            };
            if g.text.is_empty() || g.text.chars().any(junk) {
                bad += 1;
            }
        }
    }
    chars += page.extra_glyphs.len();
    bad += page.extra_glyphs.iter().filter(|g| g.name.is_none()).count();
    if chars >= 20 && bad * 100 > chars * 25 {
        stats.unreadable = true;
        stats.whole_page(page, "unreadable");
    }
    let facts = font_facts(page);
    let mut lines: Vec<LineMath> = page.lines.iter().map(|l| analyse_line(page, l, &facts)).collect();
    let em = {
        let mut sizes: Vec<f64> = page.lines.iter().map(|l| l.size()).filter(|s| *s > 0.0).collect();
        sizes.sort_by(f64::total_cmp);
        sizes.get(sizes.len() / 2).copied().unwrap_or(10.0).max(1.0)
    };
    let bars = bars_of(&page.rules, em);
    fraction_evidence(page, &mut lines, &bars);
    display_text_words(page, &mut lines);
    stacked_labels(page, &mut lines);
    if let Some(p) = tables {
        for li in table_lines(page, &lines, &facts, p, em) {
            // a line that is all math (a display, a stacked part of one) stays with the math
            // reader; the table keeps its text lines, with any inline math as written
            if lines[li].math_only {
                continue;
            }
            let l = &mut lines[li];
            for g in l.gs.iter_mut() {
                g.ev = Ev::Text;
            }
            l.runs.clear();
            l.math_only = false;
            l.strong = false;
            l.label = None;
        }
    }
    let n = lines.len();
    // per line, which glyphs are already in a formula
    let mut used: Vec<Vec<bool>> = lines.iter().map(|l| vec![false; l.gs.len()]).collect();
    let mut formulas: Vec<Formula> = Vec::new();

    // clusters of math-only lines that are vertically close and overlap horizontally
    let bbox = |l: &LineMath, a: usize, b: usize| {
        let gs = &l.gs[a..b];
        let x0 = gs.iter().map(|g| g.atom.x0).fold(f64::INFINITY, f64::min);
        let x1 = gs.iter().map(|g| g.atom.x1).fold(f64::NEG_INFINITY, f64::max);
        // tall symbols (big operators, radicals, big delimiters) reach further; an extension-font
        // glyph hangs from its baseline
        let ext = |g: &G| {
            let (a, s) = (&g.atom, g.atom.size);
            let tall = matches!(a.sym.class, Class::LargeOp | Class::Radical | Class::Piece) || a.sym.big;
            if a.tex_ext {
                (a.base - 0.2 * s, a.base + 2.2 * s)
            } else if tall {
                (a.base - 1.4 * s, a.base + 0.9 * s)
            } else {
                (a.base - 0.8 * s, a.base + 0.3 * s)
            }
        };
        let top = gs.iter().map(|g| ext(g).0).fold(f64::INFINITY, f64::min);
        let bot = gs.iter().map(|g| ext(g).1).fold(f64::NEG_INFINITY, f64::max);
        let size = gs.iter().filter(|g| !g.atom.tex_ext).map(|g| g.atom.size).fold(0.0, f64::max).max(1.0);
        (x0, x1, top, bot, size)
    };
    let body_end = |l: &LineMath| l.label.unwrap_or(l.gs.len());
    let mut order: Vec<usize> = (0..n).filter(|&i| lines[i].math_only && body_end(&lines[i]) > 0).collect();
    let boxes: Vec<(f64, f64, f64, f64, f64)> = (0..n)
        .map(|i| if lines[i].math_only { bbox(&lines[i], 0, body_end(&lines[i])) } else { (0.0, 0.0, 0.0, 0.0, 1.0) })
        .collect();
    order.sort_by(|&a, &b| boxes[a].2.total_cmp(&boxes[b].2));
    // union-find over math-only lines that are close vertically and horizontally; lines are
    // sorted by top, so each line looks back only while earlier lines can still be close
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    // prose lines (text that no math pass claimed), by baseline: a formula's lines never
    // reach across one, so two displays with a sentence between them stay two formulas
    // (a prose line beside the formula, such as a caption to its left, counts when it fits in
    // the gap between the two lines)
    let mut prose: Vec<(f64, f64, f64, f64, f64)> = (0..n)
        .filter(|&i| {
            let l = &lines[i];
            !l.math_only
                && !l.label_only
                && l.gs.iter().any(|g| g.ev == Ev::Text && g.atom.sym.text.chars().any(char::is_alphanumeric))
        })
        .map(|i| {
            let l = &page.lines[i];
            (l.base(), l.x0, l.x1, l.y0, l.y1)
        })
        .collect();
    prose.sort_by(|a, b| a.0.total_cmp(&b.0));
    let prose_between = |i: usize, j: usize, x0: f64, x1: f64, s: f64| {
        let (li, lj) = (&page.lines[i], &page.lines[j]);
        let (upper, lower) = if li.base() <= lj.base() { (li, lj) } else { (lj, li) };
        let (lo, hi) = (upper.base() + 0.3 * s, lower.base() - 0.3 * s);
        if lo >= hi {
            return false;
        }
        let from = prose.partition_point(|p| p.0 <= lo);
        prose[from..].iter().take_while(|p| p.0 < hi).take(64).any(|p| {
            let overlap = p.2 > x0 && p.1 < x1;
            let in_gap = p.3 >= upper.y1 - 0.1 * s && p.4 <= lower.y0 + 0.1 * s;
            let near = (p.1 - x1).max(x0 - p.2) < 8.0 * s;
            overlap || (in_gap && near)
        })
    };
    let mut max_bot = f64::NEG_INFINITY;
    let mut max_size = 1.0f64;
    for (k, &i) in order.iter().enumerate() {
        let (x0, x1, top, bot, size) = boxes[i];
        let mut looked = 0;
        for &j in order[..k].iter().rev() {
            let (jx0, jx1, jtop, jbot, jsize) = boxes[j];
            let s = size.max(jsize);
            looked += 1;
            if looked > 64 || jtop < top - 20.0 * max_size.max(s) && max_bot < top - 0.5 * s {
                break;
            }
            let vgap = (top - jbot).max(jtop - bot);
            let hgap = (x0 - jx1).max(jx0 - x1);
            if vgap < 0.5 * s && hgap < 2.5 * s && !prose_between(i, j, x0.min(jx0), x1.max(jx1), s) {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                parent[a] = b;
            }
        }
        max_bot = max_bot.max(bot);
        max_size = max_size.max(size);
    }
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut root_cluster: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for &i in &order {
        let r = find(&mut parent, i);
        let ci = *root_cluster.entry(r).or_insert_with(|| {
            clusters.push(Vec::new());
            clusters.len() - 1
        });
        clusters[ci].push(i);
    }
    if std::env::var("DOPPLER_MATH_DEBUG").as_deref() == Ok("3") {
        for (li, l) in lines.iter().enumerate() {
            let t: String = l.gs.iter().map(|g| g.atom.sym.text.as_str()).collect();
            eprintln!("line {li} math_only={} strong={} runs={:?} {t}", l.math_only, l.strong, l.runs);
        }
        eprintln!("clusters {clusters:?}");
    }
    // boxes of every run of a prose line, once
    let run_boxes: Vec<(usize, usize, (f64, f64, f64, f64, f64))> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.math_only)
        .flat_map(|(li, l)| l.runs.iter().enumerate().map(move |(ri, &(a, b))| (li, ri, (a, b))))
        .map(|(li, ri, (a, b))| (li, ri, bbox(&lines[li], a, b)))
        .collect();
    // by top, so each cluster looks only at runs in its vertical window; bars are sorted by y
    // (bars_of), so a bar test looks only at bars in its y window. Every run and bar visited is
    // charged to the page's work: past `max_page_work` the page is not rewritten and is listed
    // as uncertain (limit), never silently decided.
    let mut run_boxes = run_boxes;
    run_boxes.sort_by(|a, b| a.2.2.total_cmp(&b.2.2));
    let run_h = run_boxes.iter().map(|r| r.2.3 - r.2.2).fold(0.0f64, f64::max);
    let run_size = run_boxes.iter().map(|r| r.2.4).fold(1.0f64, f64::max);
    let bars_in = |lo: f64, hi: f64| {
        let a = bars.partition_point(|b| b.y <= lo);
        let z = bars.partition_point(|b| b.y < hi).max(a);
        &bars[a..z]
    };
    let mut scan: u64 = 0;
    let scan_limit = opts.max_page_work;
    // a cluster next to a prose line's run belongs to that run (an inline fraction or limits)
    let mut attached: Vec<Vec<usize>> = vec![Vec::new(); clusters.len()];
    let mut cluster_taken = vec![false; clusters.len()];
    'clusters: for (ci, c) in clusters.iter().enumerate() {
        if scan > scan_limit {
            break;
        }
        let (cx0, cx1, ctop, cbot, csize) =
            c.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, 0.0f64), |acc, &k| {
                let (a, b, t, u, s) = bbox(&lines[k], 0, body_end(&lines[k]));
                (acc.0.min(a), acc.1.max(b), acc.2.min(t), acc.3.max(u), acc.4.max(s))
            });
        // weak-only clusters (a line of numbers, the stacked rows of a numeric table column)
        // are not math, unless a few of them sit across a bar no wider than they are (a
        // fraction of numbers); a table's rules span its columns
        // rows of cells in columns, with no relation, delimiter or bar to make them one formula,
        // are a table of math cells: the table finder reads them, not the math reader
        if cell_grid(&lines, c, &body_end, bars_in(ctop, cbot)) || rows_beyond_delims(&lines, c, &body_end) {
            cluster_taken[ci] = true;
            continue;
        }
        let weak_only = !c.iter().any(|&k| lines[k].strong || lines[k].gs.iter().any(|g| g.ev == Ev::Var));
        if weak_only {
            let window = bars_in(ctop, cbot);
            scan = scan.saturating_add(window.len() as u64);
            if scan > scan_limit {
                break;
            }
            let inside: Vec<&Bar> =
                window.iter().filter(|b| b.x1 > cx0 - csize && b.x0 < cx1 + csize).take(2).collect();
            let fraction = c.len() >= 2
                && c.len() <= 4
                && inside.len() == 1
                && inside[0].x0 >= cx0 - csize
                && inside[0].x1 <= cx1 + csize
                && inside[0].x1 - inside[0].x0 >= 0.5 * (cx1 - cx0)
                && c.iter().any(|&k| page.lines[k].base() < inside[0].y)
                && c.iter().any(|&k| page.lines[k].base() > inside[0].y);
            if !fraction {
                cluster_taken[ci] = true;
                continue;
            }
        }
        // the nearest prose line with a run under or over the cluster
        let mut best: Option<(usize, usize, f64)> = None;
        // runs whose gap to the cluster can be under 0.3 of the larger size
        let reach = 0.3 * run_size.max(csize);
        let from = run_boxes.partition_point(|r| r.2.2 < ctop - reach - run_h);
        for &(li, ri, (x0, x1, top, bot, size)) in &run_boxes[from..] {
            if top >= cbot + reach {
                break;
            }
            scan = scan.saturating_add(1);
            if scan > scan_limit {
                break 'clusters;
            }
            let s = size.max(csize);
            let vgap = (top - cbot).max(ctop - bot);
            let overlap = x1.min(cx1) - x0.max(cx0);
            if !(vgap < 0.3 * s
                && overlap > 0.3 * (cx1 - cx0).min(x1 - x0).max(0.5)
                && best.is_none_or(|(_, _, g)| vgap < g))
            {
                continue;
            }
            // scripts and limits are smaller than the run; fraction parts sit across a bar
            let smaller = csize <= 0.85 * size;
            let across_bar = smaller || {
                let (lo, hi) = (cx0.max(x0), cx1.min(x1));
                let below = bars_in(cbot - 0.5 * s, top + 0.5 * s);
                let above = bars_in(bot - 0.5 * s, ctop + 0.5 * s);
                scan = scan.saturating_add((below.len() + above.len()) as u64);
                if scan > scan_limit {
                    break 'clusters;
                }
                below.iter().chain(above).any(|b| b.x1 > lo && b.x0 < hi)
            };
            if across_bar {
                best = Some((li, ri, vgap));
            }
        }
        if let Some((li, ri, _)) = best {
            let key = li * 4096 + ri;
            attached[ci].push(key);
            cluster_taken[ci] = true;
        }
    }
    if scan > scan_limit {
        // too much to compare within the page's work: keep the page as written, uncertain
        stats.uncertain += 1;
        stats.uncertain_limit += 1;
        stats.whole_page(page, "limit");
        stats.math_glyphs = lines.iter().map(|l| l.gs.iter().filter(|g| g.ev == Ev::Strong).count()).sum();
        stats.math_glyphs_left = stats.math_glyphs;
        return (escape_dollars(&page.lines), stats);
    }
    let label_line_ids: Vec<usize> = (0..n).filter(|&i| lines[i].label_only).collect();
    // inline formulas: every run of a prose line, with the clusters attached to it
    for (li, l) in lines.iter().enumerate() {
        if l.math_only {
            continue;
        }
        for (ri, &(a, b)) in l.runs.iter().enumerate() {
            let key = li * 4096 + ri;
            let mut parts = vec![(li, a, b)];
            for (ci, keys) in attached.iter().enumerate() {
                if keys.contains(&key) {
                    for &k in &clusters[ci] {
                        parts.push((k, 0, body_end(&lines[k])));
                    }
                }
            }
            // an equation number on a line of its own level with a formula that ends its line
            let mut label_lines = Vec::new();
            if b == l.gs.len() || l.gs[b..].iter().all(dangling) {
                let (_, x1, _, _, size) = bbox(l, a, b);
                for &k in &label_line_ids {
                    let lw = &page.lines[k];
                    if lw.x0 > x1 && (page.lines[li].base() - lw.base()).abs() <= 0.5 * size {
                        label_lines.push(k);
                    }
                }
            }
            formulas.push(Formula { parts, display: false, label: None, label_lines });
        }
    }
    // display formulas: the remaining clusters
    for (ci, c) in clusters.iter().enumerate() {
        if cluster_taken[ci] {
            continue;
        }
        // the anchor: the line with the most strong glyphs
        let anchor = *c.iter().max_by_key(|&&k| lines[k].gs.iter().filter(|g| g.ev == Ev::Strong).count()).unwrap();
        let mut parts = vec![(anchor, 0, body_end(&lines[anchor]))];
        for &k in c {
            if k != anchor {
                parts.push((k, 0, body_end(&lines[k])));
            }
        }
        let label = c.iter().find_map(|&k| lines[k].label.map(|g| (k, g)));
        // a math-only line inside a paragraph (starting at its left edge) is inline
        let display = is_display(page, &lines, c, &bbox);
        // equation numbers on lines of their own, right of the formula and level with one of
        // its lines (or, for a formula of several lines, within its height)
        let mut label_lines = Vec::new();
        let (_, cx1, ctop, cbot, csize) =
            c.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, 0.0f64), |acc, &k| {
                let (a, b, t, u, s) = bbox(&lines[k], 0, body_end(&lines[k]));
                (acc.0.min(a), acc.1.max(b), acc.2.min(t), acc.3.max(u), acc.4.max(s))
            });
        for &li in &label_line_ids {
            let lw = &page.lines[li];
            if lw.x0 <= cx1 {
                continue;
            }
            let level = c.iter().any(|&k| (page.lines[k].base() - lw.base()).abs() <= 0.5 * csize);
            let within = c.len() > 1 && lw.base() > ctop + 0.5 * csize && lw.base() < cbot;
            if level || within {
                label_lines.push(li);
            }
        }
        formulas.push(Formula {
            parts,
            display,
            label: label.map(|(_, g)| g).filter(|_| label.is_some_and(|(k, _)| k == anchor)),
            label_lines,
        });
    }
    // a label line belongs to one display
    let mut label_taken = vec![false; n];
    for f in &mut formulas {
        f.label_lines.retain(|&li| !std::mem::replace(&mut label_taken[li], true));
    }

    // a formula's box for a vision model: its parts' boxes (tall symbols reach further),
    // padded by a quarter of its size and clamped to the page
    let formula_box = |f: &Formula| {
        let (mut x0, mut y0, mut x1, mut y1, mut s) =
            (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, 1.0f64);
        for &(li, a, b) in &f.parts {
            if a < b && b <= lines[li].gs.len() {
                let (bx0, bx1, top, bot, size) = bbox(&lines[li], a, b);
                x0 = x0.min(bx0);
                x1 = x1.max(bx1);
                y0 = y0.min(top);
                y1 = y1.max(bot);
                s = s.max(size);
            }
        }
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return (0.0, 0.0, page.width.max(0.0), page.height.max(0.0));
        }
        let pad = 0.25 * s;
        let w = if page.width > 0.0 { page.width } else { f64::INFINITY };
        let h = if page.height > 0.0 { page.height } else { f64::INFINITY };
        ((x0 - pad).clamp(0.0, w), (y0 - pad).clamp(0.0, h), (x1 + pad).clamp(0.0, w), (y1 + pad).clamp(0.0, h))
    };
    // read every formula
    let debug = std::env::var_os("DOPPLER_MATH_DEBUG").is_some();
    let mut extra_used = vec![false; page.extra_glyphs.len()];
    let mut extra_order: Vec<usize> = (0..page.extra_glyphs.len()).collect();
    extra_order.sort_by(|&a, &b| page.extra_glyphs[a].x.total_cmp(&page.extra_glyphs[b].x));
    let mut work: u64 = 0;
    let mut replace: Vec<(usize, usize, usize, String, f64)> = Vec::new(); // (line, start, end, text, size)
    let mut remove: Vec<(usize, usize, usize)> = Vec::new();
    for f in &formulas {
        let glyphs: usize = f.parts.iter().map(|&(_, a, b)| b - a).sum();
        let mut atoms: Vec<Atom> = Vec::with_capacity(glyphs);
        let mut actual: Vec<String> = Vec::new();
        let mut unknown = 0usize;
        for &(li, a, b) in &f.parts {
            for g in &lines[li].gs[a..b] {
                let w = &page.lines[li].words[g.word];
                let gl = page.word_glyphs(w);
                if gl.len() == 1 && gl[0].src == UniSource::ActualText && actual_text_latex(&w.text).is_some() {
                    actual.push(w.text.to_string());
                    continue;
                }
                if !g.atom.sym.known {
                    unknown += 1;
                }
                atoms.push(g.atom.clone());
            }
            // an upright operator name drawn letter by letter is one symbol (its limits can then
            // sit under the whole name)
            merge_operator_names(&mut atoms);
        }
        // named glyphs that belong to no word (big delimiters with raw whitespace codes) inside
        // the formula's box
        if !atoms.is_empty() && !page.extra_glyphs.is_empty() {
            let em = atoms.iter().map(|a| a.size).fold(1.0, f64::max);
            let (x0, x1, top, bot) =
                atoms.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY), |acc, a| {
                    (
                        acc.0.min(a.x0),
                        acc.1.max(a.x1),
                        acc.2.min(a.base - 1.5 * a.size),
                        acc.3.max(a.base + 1.0 * a.size),
                    )
                });
            let from = extra_order.partition_point(|&k| page.extra_glyphs[k].x < x0 - 1.5 * em);
            for &k in &extra_order[from..] {
                let g = &page.extra_glyphs[k];
                if g.x > x1 + 1.5 * em {
                    break;
                }
                let b = g.base.unwrap_or(0.0);
                if !extra_used[k] && b >= top && b <= bot {
                    let a = extra_atom(page, &facts, g);
                    if a.sym.known {
                        extra_used[k] = true;
                        atoms.push(a);
                    }
                }
            }
        }
        // numbers alone (figure tick labels, a negative number in prose) stay text
        let mut ctx_failed_bars = false;
        let mut reason = 0u8;
        // numbers, equation numbers and delimiters alone (figure tick labels, a stray bracket,
        // a check mark drawn with a radical sign) stay text
        let fsize = atoms.iter().filter(|a| !a.axis_symbol()).map(|a| a.size).fold(0.0, f64::max);
        let one_row = atoms.iter().all(|a| (a.base - atoms[0].base).abs() <= 0.3 * a.size.max(atoms[0].size));
        let numbers_only = !atoms.is_empty()
            && ((one_row
                && atoms.iter().all(|a| {
                    a.sym.text.chars().all(|c| {
                        c.is_ascii_digit()
                            || matches!(
                                c,
                                '.' | ',' | '−' | '-' | '+' | ' ' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '⟨' | '⟩'
                            )
                    })
                }))
                || (atoms.len() == 1
                    && matches!(
                        atoms[0].sym.class,
                        Class::Radical
                            | Class::Open
                            | Class::Close
                            | Class::Fence
                            | Class::Punct
                            | Class::Piece
                            | Class::Accent
                            | Class::Rel
                            | Class::Bin
                    )));
        // a few unknown glyphs in a longer formula become placeholders instead of sending the
        // whole formula back to text
        let partial = unknown > 0 && atoms.len() >= 3 && unknown * 4 <= atoms.len() && unknown <= 3;
        let linear = actual.is_empty() && linear_text(&atoms, &bars);
        let tex = if numbers_only || linear {
            None
        } else if !actual.is_empty() && atoms.is_empty() {
            match actual.iter().map(|t| actual_text_latex(t)).collect::<Option<Vec<String>>>() {
                Some(v) => {
                    stats.actual_text += 1;
                    Some(v.join(" "))
                }
                None => None,
            }
        } else if glyphs > opts.max_formula_glyphs
            || work > opts.max_page_work
            || (unknown > 0 && !partial)
            || !actual.is_empty()
        {
            reason = if unknown > 0 {
                1
            } else if !actual.is_empty() {
                4
            } else {
                3
            };
            if debug {
                let t: String = atoms.iter().map(|a| a.sym.text.as_str()).collect();
                eprintln!("math: skipped glyphs={glyphs} unknown={unknown} actual={} text={t}", actual.len());
            }
            None
        } else {
            let (x0, x1, top, bot) =
                atoms.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY), |acc, a| {
                    (
                        acc.0.min(a.x0),
                        acc.1.max(a.x1),
                        acc.2.min(a.base - 1.2 * a.size),
                        acc.3.max(a.base + 0.6 * a.size),
                    )
                });
            let em = atoms.iter().map(|a| a.size).fold(1.0, f64::max);
            let top = top - 1.0 * em;
            let window = bars_in(top, bot);
            work += window.len() as u64;
            let fb: Vec<Bar> = window.iter().copied().filter(|b| b.x0 >= x0 - em && b.x1 <= x1 + em).collect();
            if fb.len() > opts.max_formula_bars {
                ctx_failed_bars = true;
            }
            if debug && std::env::var("DOPPLER_MATH_DEBUG").as_deref() == Ok("2") {
                for a in &atoms {
                    eprintln!(
                        "  atom {:?} x {:.2}-{:.2} b {:.2} s {:.2} {:?} big={} ext={}",
                        a.sym.text, a.x0, a.x1, a.base, a.size, a.sym.class, a.sym.big, a.tex_ext
                    );
                }
                for b in &fb {
                    eprintln!("  bar x {:.2}-{:.2} y {:.2}", b.x0, b.x1, b.y);
                }
            }
            let mut ctx = Ctx::new(opts.max_formula_work);
            ctx.failed = ctx_failed_bars;
            let tree = layout::parse(atoms, fb, &mut ctx);
            work += ctx.work;
            let tex = layout::latex(&tree);
            if debug {
                eprintln!(
                    "math: display={} glyphs={} doubt={:.2} failed={} work={} tex={}",
                    f.display, glyphs, ctx.doubt, ctx.failed, ctx.work, tex
                );
            }
            reason = if ctx.failed { 3 } else { 2 };
            (!ctx.failed && ctx.doubt <= opts.max_doubt && !tex.is_empty()).then_some(tex)
        };
        match tex {
            Some(tex) => {
                let (li, a, b) = f.parts[0];
                let end = if f.display { f.label.unwrap_or(b) } else { b };
                let mut text = if f.display { format!("$${tex}$$") } else { format!("${tex}$") };
                for &ll in &f.label_lines {
                    text.push(' ');
                    text.push_str(page.lines[ll].text().trim());
                    remove.push((ll, 0, lines[ll].gs.len()));
                }
                // the formula's word gets the size of its main symbols, not of whatever word the
                // anchor line starts with (a script or an extension glyph)
                replace.push((li, a, end, text, fsize));
                for &(k, s, e) in &f.parts[1..] {
                    remove.push((k, s, e));
                }
                for &(k, s, e) in &f.parts {
                    used[k][s..e].iter_mut().for_each(|u| *u = true);
                }
                if f.display {
                    stats.display += 1;
                } else {
                    stats.inline += 1;
                }
                if unknown > 0 {
                    stats.partial += 1;
                    if !stats.unreadable {
                        stats.region(formula_box(f), "partial");
                    }
                }
            }
            None if numbers_only || linear => {}
            None => {
                stats.uncertain += 1;
                let why = match reason {
                    1 => {
                        stats.uncertain_unknown += 1;
                        "unknownGlyph"
                    }
                    2 => {
                        stats.uncertain_doubt += 1;
                        "doubt"
                    }
                    4 => {
                        stats.uncertain_mixed += 1;
                        "mixedActualText"
                    }
                    _ => {
                        stats.uncertain_limit += 1;
                        "limit"
                    }
                };
                if !stats.unreadable {
                    stats.region(formula_box(f), why);
                }
            }
        }
    }
    stats.math_glyphs = lines.iter().map(|l| l.gs.iter().filter(|g| g.ev == Ev::Strong).count()).sum();
    stats.math_glyphs_left = lines
        .iter()
        .enumerate()
        .map(|(li, l)| l.gs.iter().enumerate().filter(|(gi, g)| g.ev == Ev::Strong && !used[li][*gi]).count())
        .sum();
    if replace.is_empty() {
        return (escape_dollars(&page.lines), stats);
    }
    let escaped = escape_dollars(&page.lines);
    // rebuild the lines
    let mut cut: Vec<Vec<(usize, usize, Option<(String, f64)>)>> = vec![Vec::new(); n];
    for (li, a, b, tex, size) in replace {
        cut[li].push((a, b, Some((tex, size))));
    }
    for (li, a, b) in remove {
        cut[li].push((a, b, None));
    }
    let mut out = Vec::with_capacity(n);
    for (li, line) in escaped.iter().enumerate() {
        if cut[li].is_empty() {
            out.push(line.clone());
            continue;
        }
        cut[li].sort_by_key(|c| c.0);
        if !valid_cuts(&cut[li], lines[li].gs.len()) {
            // An invalid plan cannot safely rewrite any part of a multi-line formula.
            // Keep the whole page and report uncertainty instead of duplicating or
            // losing glyphs (or letting the rebuilder stop making progress).
            stats.uncertain += stats.inline + stats.display + 1;
            stats.uncertain_limit += 1;
            stats.inline = 0;
            stats.display = 0;
            stats.actual_text = 0;
            stats.partial = 0;
            stats.math_glyphs_left = stats.math_glyphs;
            stats.whole_page(page, "limit");
            return (escaped, stats);
        }
        if let Some(l) = rebuild(line, &lines[li].gs, &cut[li]) {
            out.push(Rc::new(l));
        }
    }
    (out, stats)
}

/// Whether the lines of a cluster are the rows of a table whose cells hold math: at least two
/// rows (by the baselines of full-size glyphs; scripts belong to the row they hang from), every
/// row split by gaps of at least 0.9 of its size into the same number of cells (two or more,
/// or one lone symbol per row),
/// the cells of each column lined up (left edges, right edges or centres within one size), and
/// nothing that binds rows into one formula: no relation, big operator, extensible or big
/// delimiter, and no bar (a radical's vinculum is a bar; a lone radical sign is a check mark).
fn cell_grid(lines: &[LineMath], c: &[usize], body_end: &dyn Fn(&LineMath) -> usize, bars: &[Bar]) -> bool {
    if c.len() < 2 || c.len() > 400 || !bars.is_empty() {
        return false;
    }
    let atoms: Vec<&Atom> =
        c.iter().flat_map(|&k| lines[k].gs[..body_end(&lines[k])].iter().map(|g| &g.atom)).collect();
    if atoms.len() > 4000 {
        return false;
    }
    let binds = |a: &Atom| {
        a.tex_ext
            || a.sym.big
            || a.sym.piece.is_some()
            || matches!(a.sym.class, Class::Rel | Class::LargeOp | Class::Piece | Class::Fence)
    };
    if atoms.iter().any(|a| binds(a)) {
        return false;
    }
    let size = atoms.iter().map(|a| a.size).fold(0.0, f64::max).max(1.0);
    // row baselines from full-size glyphs
    let mut bases: Vec<f64> = atoms.iter().filter(|a| a.size >= 0.85 * size).map(|a| a.base).collect();
    bases.sort_by(f64::total_cmp);
    let mut rows: Vec<f64> = Vec::new();
    for b in bases {
        if rows.last().is_none_or(|&r| b - r > 0.5 * size) {
            rows.push(b);
        }
    }
    if rows.len() < 2 {
        return false;
    }
    // each glyph to the nearest row at or above-and-near it (a subscript hangs below its row)
    let mut per_row: Vec<Vec<(f64, f64)>> = vec![Vec::new(); rows.len()];
    for a in &atoms {
        let right = rows.partition_point(|&b| b < a.base);
        let k = match right {
            0 => 0,
            right if right == rows.len() => right - 1,
            right if a.base - rows[right - 1] <= rows[right] - a.base => right - 1,
            right => right,
        };
        per_row[k].push((a.x0, a.x1));
    }
    let mut cells: Vec<Vec<(f64, f64)>> = Vec::with_capacity(rows.len());
    for r in &mut per_row {
        r.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cs: Vec<(f64, f64)> = Vec::new();
        for &(x0, x1) in r.iter() {
            match cs.last_mut() {
                Some(c) if x0 - c.1 < 0.9 * size => c.1 = c.1.max(x1),
                _ => cs.push((x0, x1)),
            }
        }
        cells.push(cs);
    }
    let n = cells[0].len();
    if cells.iter().any(|r| r.len() != n) {
        return false;
    }
    // one column: only a stack of lone symbols (check marks down a table column), never a
    // stacked formula
    if n < 2 && !(n == 1 && per_row.iter().all(|r| r.len() == 1)) {
        return false;
    }
    (0..n).all(|j| {
        let col: Vec<(f64, f64)> = cells.iter().map(|r| r[j]).collect();
        let near = |f: &dyn Fn(&(f64, f64)) -> f64| {
            let v: Vec<f64> = col.iter().map(f).collect();
            let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |acc, &x| (acc.0.min(x), acc.1.max(x)));
            hi - lo <= size
        };
        near(&|c| c.0) || near(&|c| c.1) || near(&|c| (c.0 + c.1) / 2.0)
    })
}

/// Whether a cluster with big delimiters has at least two rows of its own outside every
/// delimiter's height, none with a relation: a brace or bracket that groups some rows of a
/// table, not a matrix (whose rows all sit between its delimiters) or an aligned derivation
/// (whose further rows carry relations). Such a cluster is left as text for the table finder.
fn rows_beyond_delims(lines: &[LineMath], c: &[usize], body_end: &dyn Fn(&LineMath) -> usize) -> bool {
    if c.len() < 3 || c.len() > 400 {
        return false;
    }
    let atoms: Vec<&Atom> =
        c.iter().flat_map(|&k| lines[k].gs[..body_end(&lines[k])].iter().map(|g| &g.atom)).collect();
    if atoms.len() > 4000 {
        return false;
    }
    // an equation's operators (sums, integrals, radicals) make it a formula, whatever its rows
    if atoms.iter().any(|a| matches!(a.sym.class, Class::LargeOp | Class::Radical)) {
        return false;
    }
    let tall = |a: &Atom| a.tex_ext || a.sym.big || a.sym.piece.is_some() || a.sym.class == Class::Piece;
    let spans: Vec<(f64, f64)> = atoms
        .iter()
        .filter(|a| tall(a))
        .map(|a| {
            if a.tex_ext {
                (a.base - 0.2 * a.size, a.base + 1.6 * a.size)
            } else {
                (a.base - 1.2 * a.size, a.base + 0.5 * a.size)
            }
        })
        .collect();
    if spans.is_empty() {
        return false;
    }
    let size = atoms.iter().filter(|a| !tall(a)).map(|a| a.size).fold(0.0, f64::max).max(1.0);
    // rows by the baselines of full-size, non-delimiter glyphs, with whether they hold a relation
    let mut rows: Vec<(f64, bool)> = Vec::new();
    let mut full: Vec<&&Atom> = atoms.iter().filter(|a| !tall(a) && a.size >= 0.85 * size).collect();
    full.sort_by(|a, b| a.base.total_cmp(&b.base));
    for a in full {
        let rel = a.sym.class == Class::Rel;
        match rows.last_mut() {
            Some(r) if a.base - r.0 <= 0.5 * size => r.1 |= rel,
            _ => rows.push((a.base, rel)),
        }
    }
    let outside: Vec<&(f64, bool)> =
        rows.iter().filter(|r| spans.iter().all(|&(t, b)| r.0 < t - 0.5 * size || r.0 > b + 0.5 * size)).collect();
    outside.len() >= 2 && outside.iter().all(|r| !r.1)
}

/// The lines of the page's tables that are not typeset math (see [`rewrite_page_with`]).
fn table_lines(page: &Page, lines: &[LineMath], facts: &FontFacts, p: &crate::params::Params, em: f64) -> Vec<usize> {
    if page.lines.len() > 5000 || page.lines.is_empty() {
        return Vec::new();
    }
    let ids: Vec<usize> = (0..page.lines.len()).collect();
    // the body size is not known yet: the page's median line size stands in for it
    let body = em;
    let mut budget = crate::layout::Budget::new(p.max_page_work);
    // (member lines, column count)
    let mut found: Vec<(Vec<usize>, usize)> = Vec::new();
    if p.rules && p.tables {
        if let Some(ruled) = crate::tables::ruled_tables(page, &ids, &[], body, p, crate::TableFormat::Gfm, &mut budget)
        {
            found.extend(ruled.into_iter().map(|(m, t, _)| (m, t.rows.first().map_or(0, Vec::len))));
        }
    }
    if p.tables {
        let taken: std::collections::HashSet<usize> = found.iter().flat_map(|(m, _)| m.iter().copied()).collect();
        let rest: Vec<usize> = ids.iter().copied().filter(|i| !taken.contains(i)).collect();
        if let Some(gutter) = crate::tables::find_tables_within(page, &rest, p, body, &mut budget) {
            found.extend(gutter.into_iter().map(|(m, t)| (m, t.rows.first().map_or(0, Vec::len))));
        }
    }
    let mut out = Vec::new();
    for (members, cols) in found {
        // a candidate with a cell of eight words or more is prose set in columns (a two-column
        // page read as a table), not a table whose cells need protecting
        let prose =
            members.iter().any(|&i| crate::tables::segments(&page.lines[i], p).iter().any(|seg| seg.words.len() >= 8));
        if members.is_empty() || prose {
            continue;
        }
        if !typeset_math(page, lines, facts, &members, cols, em) {
            out.extend(members);
        }
    }
    out
}

/// Whether a table candidate is typeset math: a system of equations (at most three columns:
/// left side, relation and right side, equation number; a math relation in at least half its
/// rows, and a third of its letters and symbols math; digits and punctuation do not count), or a matrix (big delimiters on its left and right, both spanning most of its
/// rows). A grid of math-italic symbols with neither is a table.
fn typeset_math(page: &Page, lines: &[LineMath], facts: &FontFacts, members: &[usize], cols: usize, em: f64) -> bool {
    let mut bases: Vec<f64> = members.iter().map(|&i| page.lines[i].base()).collect();
    bases.sort_by(f64::total_cmp);
    let mut rows: Vec<f64> = Vec::new();
    for b in bases {
        if rows.last().is_none_or(|&r| b - r > 0.5 * em) {
            rows.push(b);
        }
    }
    if rows.len() < 2 {
        return false;
    }
    let (x0, x1, y0, y1) =
        members.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY), |a, &i| {
            let l = &page.lines[i];
            (a.0.min(l.x0), a.1.max(l.x1), a.2.min(l.y0), a.3.max(l.y1))
        });
    // tall delimiter atoms in the members and the glyphs outside words, within the box
    let mut tall: Vec<(f64, f64, f64)> = Vec::new(); // (x centre, top, bottom)
    let span = |a: &Atom| {
        if a.tex_ext {
            (a.base - 0.2 * a.size, a.base + 1.6 * a.size)
        } else {
            (a.base - 1.2 * a.size, a.base + 0.5 * a.size)
        }
    };
    let is_tall = |a: &Atom| {
        (a.tex_ext || a.sym.big || a.sym.class == Class::Piece || a.sym.piece.is_some())
            && matches!(a.sym.class, Class::Open | Class::Close | Class::Fence | Class::Piece)
    };
    let (mut glyphs, mut strong) = (0usize, 0usize);
    let mut rel_rows = vec![false; rows.len()];
    for &i in members {
        for g in &lines[i].gs {
            // letters and symbols decide (digits and punctuation are in both kinds of cell):
            // math letters and symbols are math-font or math code points, a data table's are words
            let letter_or_symbol =
                g.atom.sym.text.chars().next().is_some_and(|c| !c.is_ascii_digit() && !c.is_ascii_punctuation());
            if letter_or_symbol {
                glyphs += 1;
                strong += matches!(g.ev, Ev::Strong | Ev::Var) as usize;
            }
            if is_tall(&g.atom) {
                let (t, b) = span(&g.atom);
                tall.push(((g.atom.x0 + g.atom.x1) / 2.0, t, b));
            }
            if g.ev == Ev::Strong && g.atom.sym.class == Class::Rel {
                // rows are sorted: the nearest is at the partition point or just before it
                let b = g.atom.base;
                let j = rows.partition_point(|&r| r < b);
                let k = if j > 0 && (j == rows.len() || b - rows[j - 1] <= rows[j] - b) { j - 1 } else { j };
                rel_rows[k] = true;
            }
        }
    }
    for g in page.extra_glyphs.iter().take(4000) {
        let gx = g.x;
        let gb = g.base.unwrap_or(0.0);
        if gx < x0 - em || gx > x1 + em || gb < y0 - 2.0 * em || gb > y1 + em {
            continue;
        }
        let a = extra_atom(page, facts, g);
        if a.sym.known && is_tall(&a) {
            let (t, b) = span(&a);
            tall.push(((a.x0 + a.x1) / 2.0, t, b));
        }
    }
    // a system of equations: relations in at least half the rows, a third of the letters and
    // symbols math (a table of math-italic symbols with no relations stays a table)
    let rels = rel_rows.iter().filter(|&&r| r).count();
    if cols <= 3 && glyphs > 0 && rels * 2 >= rows.len() && strong * 3 >= glyphs {
        return true;
    }
    let mid = (x0 + x1) / 2.0;
    let side = |left: bool| -> (f64, f64) {
        tall.iter()
            .filter(|t| (t.0 < mid) == left)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |a, t| (a.0.min(t.1), a.1.max(t.2)))
    };
    let (lt, lb) = side(true);
    let (rt, rb) = side(false);
    if !(lt.is_finite() && rt.is_finite()) {
        return false;
    }
    let (t, b) = (lt.max(rt), lb.min(rb));
    let inside = rows.iter().filter(|&&r| r >= t - 0.3 * em && r <= b + 0.3 * em).count();
    inside >= 2 && inside * 5 >= rows.len() * 3
}

/// Linear math written in an ordinary text font (`x = (−b ± √(b²−4ac)) / (2a)`, `∑ᵢ₌₁ⁿ xᵢ²`):
/// every glyph is in a text font, on one baseline at one size, with no bar near it. With no
/// 2D layout to read, the text already is the formula as its author wrote it (Unicode scripts,
/// `√` without a vinculum, `/` for division), and a LaTeX reading could only guess, so it stays
/// as written.
fn linear_text(atoms: &[Atom], bars: &[Bar]) -> bool {
    let Some(first) = atoms.first() else { return false };
    if atoms.iter().any(|a| a.role != FontRole::Text || a.tex_ext || a.sym.big) {
        return false;
    }
    let size = first.size;
    if atoms.iter().any(|a| (a.size - size).abs() > 0.03 * size || (a.base - first.base).abs() > 0.08 * size) {
        return false;
    }
    let (x0, x1) = atoms.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |acc, a| (acc.0.min(a.x0), acc.1.max(a.x1)));
    let (top, bot) = (first.base - 1.3 * size, first.base + 0.5 * size);
    !bars.iter().any(|b| b.x1 > x0 && b.x0 < x1 && b.y > top && b.y < bot)
}

/// A display is set off from prose: it does not start at the left edge of the text around it.
fn is_display(
    page: &Page,
    lines: &[LineMath],
    cluster: &[usize],
    bbox: &dyn Fn(&LineMath, usize, usize) -> (f64, f64, f64, f64, f64),
) -> bool {
    let (x0, x1, top, bot, size) =
        cluster.iter().fold((f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, 0.0f64), |acc, &k| {
            let e = lines[k].label.unwrap_or(lines[k].gs.len());
            let (a, b, t, u, s) = bbox(&lines[k], 0, e);
            (acc.0.min(a), acc.1.max(b), acc.2.min(t), acc.3.max(u), acc.4.max(s))
        });
    // prose lines within a few line heights above and below, in the same column
    let mut left = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    for (k, l) in page.lines.iter().enumerate() {
        if cluster.contains(&k) || lines[k].math_only {
            continue;
        }
        let near = (l.y1 > top - 6.0 * size && l.y0 < top) || (l.y0 < bot + 6.0 * size && l.y1 > bot);
        let column = l.x1 > x0 - 2.0 * size && l.x0 < x1 + 2.0 * size;
        if near && column {
            left = left.min(l.x0);
            right = right.max(l.x1);
        }
    }
    if !left.is_finite() {
        return true;
    }
    x0 - left > 1.5 * size || (right - x1 > 4.0 * size && x0 - left > 0.5 * size)
}

/// `$` in prose would open a formula in Markdown: escape it (math mode only).
fn escape_dollar(t: &str) -> std::borrow::Cow<'_, str> {
    if t.contains('$') { std::borrow::Cow::Owned(t.replace('$', "\\$")) } else { std::borrow::Cow::Borrowed(t) }
}

/// The lines with `$` in word text escaped (shared when nothing changes).
fn escape_dollars(lines: &[Rc<Line>]) -> Vec<Rc<Line>> {
    lines
        .iter()
        .map(|l| {
            if !l.words.iter().any(|w| w.text.contains('$')) {
                return l.clone();
            }
            let words =
                l.words.iter().map(|w| Word { text: Rc::from(&*escape_dollar(&w.text)), ..w.clone() }).collect();
            Rc::new(Line::new(words, l.block, l.flow))
        })
        .collect()
}

fn valid_cuts(cuts: &[(usize, usize, Option<(String, f64)>)], len: usize) -> bool {
    let mut end = 0;
    cuts.iter().all(|&(a, b, _)| {
        let valid = a >= end && a < b && b <= len;
        end = b;
        valid
    })
}

/// A line with glyph ranges replaced by LaTeX words or removed. `None` if nothing is left.
fn rebuild(line: &Line, gs: &[G], cuts: &[(usize, usize, Option<(String, f64)>)]) -> Option<Line> {
    let mut words: Vec<Word> = Vec::new();
    let mut i = 0usize;
    let mut k = 0usize;
    // the glyphs of each word that are kept, as (word, first, end) runs
    while i < gs.len() {
        if k < cuts.len() && cuts[k].0 == i {
            let (a, b, ref what) = cuts[k];
            let b = b.max(a + 1).min(gs.len());
            if let Some((tex, fsize)) = what {
                let span = &gs[a..b];
                let x0 = span.iter().map(|g| g.atom.x0).fold(f64::INFINITY, f64::min);
                let x1 = span.iter().map(|g| g.atom.x1).fold(f64::NEG_INFINITY, f64::max);
                let first = &line.words[span[0].word];
                let last = &line.words[span[span.len() - 1].word];
                let ends_word = b >= gs.len() || gs[b].word != span[span.len() - 1].word;
                let text = tex.clone();
                words.push(Word {
                    x0: x0.min(first.x0.max(x0)),
                    x1,
                    y0: first.y0,
                    y1: first.y1,
                    text: Rc::from(text),
                    bold: false,
                    italic: false,
                    math_font: false,
                    size: if *fsize > 0.0 { *fsize } else { first.size },
                    base: first.base,
                    space: if ends_word { last.space } else { false },
                    color: first.color.clone(),
                    glyphs: Default::default(),
                    invisible: false,
                    shown: None,
                    rot: first.rot,
                    link: None,
                });
            }
            i = b;
            k += 1;
            continue;
        }
        // kept glyphs up to the next cut or the end of their word
        let w = gs[i].word;
        let stop = if k < cuts.len() { cuts[k].0 } else { gs.len() };
        let mut j = i;
        while j < stop && gs[j].word == w {
            j += 1;
        }
        let word = &line.words[w];
        let whole = (i == 0 || gs[i - 1].word != w) && (j >= gs.len() || gs[j].word != w);
        if whole {
            words.push(word.clone());
        } else {
            let text: String =
                escape_dollar(&gs[i..j].iter().map(|g| g.text.as_str()).collect::<String>()).into_owned();
            let x0 = gs[i].atom.x0;
            let x1 = gs[j - 1].atom.x1;
            let ends_word = j >= gs.len() || gs[j].word != w;
            words.push(Word {
                x0,
                x1,
                text: Rc::from(text),
                space: if ends_word { word.space } else { false },
                glyphs: Default::default(),
                ..word.clone()
            });
        }
        i = j;
    }
    words.retain(|w| !w.text.is_empty());
    if words.is_empty() {
        return None;
    }
    // `$a$$b$` would read as a display delimiter, and `$a$2` does not close: keep a space
    for k in 1..words.len() {
        let next_digit_or_math =
            words[k].text.starts_with('$') || words[k].text.starts_with(|c: char| c.is_ascii_digit());
        if !words[k - 1].space && words[k - 1].text.ends_with('$') && next_digit_or_math {
            words[k - 1].space = true;
        }
    }
    Some(Line::new(words, line.block, line.flow))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_base_expansion_does_not_overlap_previous_run() {
        let make = |x: f64, size: f64, base: f64, text: &str, ev: Ev| G {
            word: 0,
            text: text.into(),
            ev,
            atom: Atom {
                x0: x,
                x1: x + 4.0,
                base,
                size,
                sym: symbols::classify(FontRole::Text, None, text, 0, false),
                role: FontRole::Text,
                upright_text: false,
                tex_ext: false,
                word_start: false,
                span: None,
            },
        };
        let glyphs = vec![
            make(10.0, 10.0, 30.0, "a", Ev::Strong),
            make(14.0, 10.0, 30.0, "b", Ev::Text),
            make(18.0, 7.0, 25.0, "c", Ev::Strong),
        ];
        assert_eq!(runs(&glyphs), vec![(0, 3)]);
    }

    #[test]
    fn invalid_rewrite_ranges_are_rejected() {
        assert!(!valid_cuts(&[(0, 3, None), (2, 4, None)], 4));
        assert!(!valid_cuts(&[(1, 1, None)], 4));
        assert!(!valid_cuts(&[(0, 5, None)], 4));
        assert!(!valid_cuts(&[(2, 3, None), (0, 1, None)], 4));
        assert!(valid_cuts(&[(0, 2, None), (2, 4, None)], 4));
    }

    #[test]
    fn actual_text() {
        assert_eq!(actual_text_latex("\\frac{a}{b}").as_deref(), Some("\\frac{a}{b}"));
        assert_eq!(actual_text_latex("x_i^2 \\label{eq:1}").as_deref(), Some("x_i^2"));
        assert_eq!(actual_text_latex("fi"), None);
        assert_eq!(actual_text_latex("\\frac{a}{b"), None);
        assert_eq!(actual_text_latex("}{"), None);
        assert_eq!(actual_text_latex("$x$"), None);
        assert_eq!(actual_text_latex("\\begin{matrix}a"), None);
        assert_eq!(actual_text_latex("\\def\\x{1} \\x^2"), None);
        assert_eq!(actual_text_latex(&"\\alpha".repeat(1000)), None);
    }

    #[test]
    fn labels() {
        assert!(equation_label("(1)"));
        assert!(equation_label("(2.13)"));
        assert!(equation_label("(4a)"));
        assert!(!equation_label("(a)"));
        assert!(!equation_label("(x+y)"));
        assert!(!equation_label("1"));
    }
}
