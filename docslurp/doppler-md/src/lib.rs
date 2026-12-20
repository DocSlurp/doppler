//! Markdown from DocSlurp doppler `pdftotext -bbox-layout -wordmeta -rules` XHTML.
//!
//! A byte-for-byte port of `doppler_md.py` (the DocSlurp app's doppler Markdown prototype). It
//! uses only observable page evidence: word boxes, fonts, sizes, colours, vector rules and
//! poppler's flow/block/line grouping.
//!
//! The input is derived from customer PDFs and treated as hostile: no `unsafe`, no recursion
//! beyond the region depth cap, and memory proportional to the input (see
//! [`tables::gutter_columns`] for the one place Python allocates by coordinate range).

#![forbid(unsafe_code)]

mod amounts;
mod annots;
mod box_cells;
mod entities;
pub mod extract;
pub mod furniture_lines;
pub mod heading_levels;
mod hyphens;
pub mod images;
pub mod layout;
pub mod math;
pub mod model;
mod page_layout;
pub mod params;
pub mod patterns;
pub mod prose;
pub mod pyc;
pub mod records;
mod rotation;
mod scripts;
mod stitch;
mod table_join;
pub mod table_quality;
pub use table_join::JoinedTable;
pub mod tables;
mod unicode_tables;
mod vector;
mod watermark;

pub use model::ParseReport;
pub use params::{Params, UseBlocks};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use layout::Budget;
use model::Page;
use page_layout::PageLayout;
use pyc::{Counter, FloatCounter, char_len, fcmp, pmax, round0, strip};

/// `PAGE_NUM_RE.match(text)`: `^\W*(?:page\s*)?\d{1,4}(?:\s*(?:of|/)\s*\d{1,4})?\W*$` with
/// re.I. Every quantifier is followed by a character it cannot consume (a `\w` after `\W*`, a
/// digit after `\s*`, a non-digit after `\d{1,4}`), so greedy matching never needs to backtrack
/// except over the optional "of N" group, which is tried both ways. `$` before a final newline
/// is covered by the trailing `\W*`.
fn page_number(text: &str) -> bool {
    let c: Vec<char> = text.chars().collect();
    let skip = |mut i: usize, f: fn(char) -> bool| {
        while i < c.len() && f(c[i]) {
            i += 1;
        }
        i
    };
    let digits = |i: usize| {
        let mut j = i;
        while j < c.len() && j - i < 4 && pyc::is_decimal(c[j]) {
            j += 1;
        }
        if j == i || (j < c.len() && pyc::is_decimal(c[j])) { None } else { Some(j) }
    };
    let word = |i: usize, w: &str| {
        w.chars().enumerate().all(|(k, ch)| c.get(i + k).is_some_and(|&x| x.to_lowercase().eq(std::iter::once(ch))))
    };
    let not_word = |ch: char| !pyc::is_word_char(ch);
    let tail_ok = |i: usize| skip(i, not_word) == c.len();
    let mut i = skip(0, not_word);
    if word(i, "page") {
        i = skip(i + 4, pyc::is_space);
    }
    let Some(i) = digits(i) else { return false };
    let j = skip(i, pyc::is_space);
    let after_sep = if word(j, "of") {
        Some(j + 2)
    } else if c.get(j) == Some(&'/') {
        Some(j + 1)
    } else {
        None
    };
    if let Some(k) = after_sep
        && let Some(k) = digits(skip(k, pyc::is_space))
        && tail_ok(k)
    {
        return true;
    }
    tail_ok(i)
}

/// `re.sub(r'\d+', '#', text.strip().lower())`
fn norm_key(text: &str) -> String {
    let mut out = String::new();
    let mut in_digits = false;
    for ch in pyc::py_lower(strip(text)).chars() {
        if pyc::is_decimal(ch) {
            if !in_digits {
                out.push('#');
            }
            in_digits = true;
        } else {
            out.push(ch);
            in_digits = false;
        }
    }
    out
}

/// A margin line's repetition keys: digit-normalized and literal (case-folded), with the band.
type MarginKey = (bool, String);

/// A page's top- and bottom-band lines, the candidates for running headers and footers.
struct Margins {
    /// (line index, normalized key, literal key)
    cand: Vec<(usize, MarginKey, MarginKey)>,
    /// distinct keys of each kind: a page counts once per key
    keys: HashSet<MarginKey>,
    literals: HashSet<MarginKey>,
    /// the page's body size, and the keys of its large words and backdrop pictures
    body: f64,
    marks: HashSet<String>,
    pictures: HashSet<String>,
    /// the page's hyphenated words (see [`hyphens`])
    hyphens: HashSet<String>,
}

impl Margins {
    fn of(page: &Page, p: &Params) -> Margins {
        let band = p.furniture_band;
        let (body, marks) = if p.watermarks { watermark::word_keys(page, p) } else { (0.0, HashSet::new()) };
        let pictures = if p.watermarks {
            page.images.iter().filter_map(|im| watermark::image_key(page, im)).collect()
        } else {
            HashSet::new()
        };
        let hyphens = if p.dehyphenate { hyphens::page_words(page) } else { HashSet::new() };
        let mut m = Margins {
            cand: Vec::new(),
            keys: HashSet::new(),
            literals: HashSet::new(),
            body,
            marks,
            pictures,
            hyphens,
        };
        for (li, line) in page.lines.iter().enumerate() {
            let mid = (line.y0 + line.y1) / 2.0;
            let top = mid < page.height * band;
            if top || mid > page.height * (1.0 - band) {
                let key = (top, norm_key(line.text()));
                let literal = (top, pyc::py_lower(strip(line.text())).into_owned());
                m.keys.insert(key.clone());
                m.literals.insert(literal.clone());
                m.cand.push((li, key, literal));
            }
        }
        m
    }
}

/// How many pages of a window have each margin key.
#[derive(Clone, Default)]
struct MarginCounts {
    keys: HashMap<MarginKey, usize>,
    literals: HashMap<MarginKey, usize>,
    marks: HashMap<String, usize>,
    pictures: HashMap<String, usize>,
    hyphens: hyphens::Evidence,
}

impl MarginCounts {
    fn add(&mut self, m: &Margins) {
        for k in &m.keys {
            *self.keys.entry(k.clone()).or_default() += 1;
        }
        for k in &m.literals {
            *self.literals.entry(k.clone()).or_default() += 1;
        }
        for k in &m.marks {
            *self.marks.entry(k.clone()).or_default() += 1;
        }
        for k in &m.pictures {
            *self.pictures.entry(k.clone()).or_default() += 1;
        }
        hyphens::add(&self.hyphens, &m.hyphens);
    }

    fn remove(&mut self, m: &Margins) {
        hyphens::remove(&self.hyphens, &m.hyphens);
        for (map, keys) in [(&mut self.keys, &m.keys), (&mut self.literals, &m.literals)] {
            for k in keys {
                if let Some(n) = map.get_mut(k) {
                    *n -= 1;
                    if *n == 0 {
                        map.remove(k);
                    }
                }
            }
        }
        for (map, keys) in [(&mut self.marks, &m.marks), (&mut self.pictures, &m.pictures)] {
            for k in keys {
                if let Some(n) = map.get_mut(k) {
                    *n -= 1;
                    if *n == 0 {
                        map.remove(k);
                    }
                }
            }
        }
    }
}

/// Per line of `page`: a header/footer line repeated on enough of the `pages` pages that
/// `counts` covers, or a page number.
fn furniture(page: &Page, m: &Margins, counts: &MarginCounts, pages: usize, p: &Params) -> Vec<bool> {
    let mut drop = vec![false; page.lines.len()];
    let need = pmax(2.0, p.furniture_min_share * pages as f64);
    // the page's line baselines, sorted on first use: "no other line on this baseline" is a
    // neighbour lookup instead of a scan of the page
    let mut bases: Option<Vec<f64>> = None;
    let lines = &page.lines;
    for (li, key, literal) in &m.cand {
        let line = &lines[*li];
        // Different numbers can carry document meaning. In preservation mode,
        // only literal repetition is evidence of a running header or footer;
        // typography and distance from body text cannot justify deleting it.
        let count = if p.furniture_preserve_headings { counts.literals.get(literal) } else { counts.keys.get(key) }
            .copied()
            .unwrap_or(0);
        let repeated = pages >= 2 && count as f64 >= need;
        let mut page_number = || {
            page_number(line.text()) && {
                let sorted = bases.get_or_insert_with(|| {
                    let mut v: Vec<f64> = lines.iter().map(|o| o.base()).collect();
                    v.sort_by(|a, b| fcmp(*a, *b));
                    v
                });
                !layout::near_other(sorted, line.base(), 0.5 * pmax(line.size(), 1.0))
            }
        };
        if repeated || page_number() {
            drop[*li] = true;
        }
    }
    drop
}

/// The smallest body font size an estimate gives and a caller may give (points).
pub const BODY_SIZE_MIN: f64 = 0.5;
/// The largest body font size an estimate gives and a caller may give (points).
pub const BODY_SIZE_MAX: f64 = 1000.0;
/// The longest body colour an estimate gives and a caller may give (characters).
pub const BODY_COLOR_MAX_CHARS: usize = 64;

/// Whether `pt` is a body font size a caller may give: finite, within
/// [`BODY_SIZE_MIN`]..=[`BODY_SIZE_MAX`]. Every estimate is one.
pub fn body_size_ok(pt: f64) -> bool {
    (BODY_SIZE_MIN..=BODY_SIZE_MAX).contains(&pt)
}

/// Whether `c` is a body colour a caller may give: at most [`BODY_COLOR_MAX_CHARS`]
/// characters, no control characters. Every estimate is one.
pub fn body_color_ok(c: &str) -> bool {
    c.chars().count() <= BODY_COLOR_MAX_CHARS && !c.chars().any(char::is_control)
}

/// (body font size, body colour): the most common rounded size and colour by character count.
/// The size is a multiple of 0.5 within [`body_size_ok`] (a document's sizes outside it are
/// clamped) and the colour passes [`body_color_ok`] (other colours are not counted), so a
/// caller can always give an estimate back as `--body-size` / `--body-color`.
pub(crate) fn body_size<'a>(pages: impl Iterator<Item = &'a Page>) -> (f64, String) {
    let mut c = BodyCounter::default();
    for page in pages {
        c.add(page);
    }
    c.estimate()
}

/// The counts behind [`body_size`], page by page: adding pages one at a time in order gives
/// the estimate of all of them at once (ties go to the first seen either way).
#[derive(Default)]
struct BodyCounter {
    sizes: FloatCounter,
    colors: Counter<Rc<str>>,
}

impl BodyCounter {
    fn add(&mut self, page: &Page) {
        for line in &page.lines {
            for w in &line.words {
                let n = char_len(&w.text) as i64;
                if body_color_ok(&w.color) {
                    self.colors.add(w.color.clone(), n);
                }
                if w.size != 0.0 && w.size.is_finite() {
                    self.sizes.add((round0(w.size * 2.0) / 2.0).clamp(BODY_SIZE_MIN, BODY_SIZE_MAX), n);
                }
            }
        }
    }

    fn estimate(&self) -> (f64, String) {
        let color = self.colors.most_common().map(|s| s.to_string()).unwrap_or_default();
        (self.sizes.most_common().unwrap_or(10.0), color)
    }
}

/// Why a page was read as plain lines instead of being laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Degraded {
    /// The producer did not read the entire content stream.
    ContentTruncated,
    /// more lines than `max_page_lines`
    PageLines,
    /// more rules than `max_page_rules`
    PageRules,
    /// the layout used up `max_page_work`
    PageWork,
    /// the document's `max_doc_work` was used up
    DocWork,
    /// (math mode) most of the page's text is an invisible OCR layer
    OcrTextLayer,
    /// (math mode) the page's text layer cannot be read (garbage characters, glyphs that decode
    /// to nothing)
    UnreadableText,
}

impl Degraded {
    pub fn as_str(self) -> &'static str {
        match self {
            Degraded::ContentTruncated => "content_truncated",
            Degraded::PageLines => "page_lines",
            Degraded::PageRules => "page_rules",
            Degraded::PageWork => "page_work",
            Degraded::DocWork => "doc_work",
            Degraded::OcrTextLayer => "ocr_text_layer",
            Degraded::UnreadableText => "unreadable_text",
        }
    }
}

/// What a conversion skipped, lost or simplified, alongside its Markdown.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Reading-order blocks and the number beyond the configured record cap, when requested.
    pub layout_records: Option<page_layout::LayoutRecords>,
    /// At least one page read from the producer was incomplete, even if context-only.
    pub content_truncated: bool,
    pub parse: ParseReport,
    /// (0-based page index, reason) of every page read as plain lines
    pub degraded: Vec<(usize, Degraded)>,
    /// lines plus layout work units charged to the document budget
    pub doc_work: u64,
    /// the document budget at the last page read: `max_doc_work` plus `doc_work_per_page` per
    /// page of the document up to it, at most `max_doc_work_total` (see [`Params::doc_work_limit`])
    pub doc_work_limit: f64,
    /// the most layout work units one page used
    pub page_work_max: u64,
    /// per page, what the math reader did (empty without [`Options::math`])
    pub math: Vec<math::PageMath>,
    /// words taken out as watermarks (pale, diagonal or repeated large text)
    pub watermark_words: usize,
    /// every image the producer reported and what became of it (only with [`Options::markers`])
    pub images: Vec<images::Note>,
    /// Opt-in image record metadata, keyed by placement ID. Extraction fills an initialized
    /// map from the committed manifest, including known files shared by repeated placements.
    pub image_assets: Option<std::collections::HashMap<String, extract::ImageAsset>>,
    /// files written by image extraction (`pdftomarkdown --images-dir`); `None` when it did not
    /// run. With it, every image of the JSON gains `file` (its name in the folder, or null).
    pub images_written: Option<usize>,
    /// why image extraction failed (the folder was removed); a fixed message, no document text
    pub images_error: Option<String>,
    /// whether pdfregions reported itself confined (its `confined=` status line)
    pub images_confined: Option<bool>,
    /// (0-based) pages whose pictures and drawings used up their placing budget: the rest were
    /// marked between paragraphs, unchecked for text, or left unmarked as small drawings
    pub images_budget_pages: Vec<usize>,
    /// images past [`MAX_DOC_IMAGES`] that have no entry in `images` (their markers stand)
    pub images_notes_dropped: usize,
    /// the body size and colour used, and where they came from
    pub body: BodyInfo,
    /// a page range converted with context (see [`Window::skip`])
    pub range: Option<RangeInfo>,
    /// with [`HeadingLevels::Rank`]: heading sizes ranked by the seed, and in all at the end
    pub heading_sizes: Option<(usize, usize)>,
    /// pages read, context pages included (`parse.pages` of a range counts its own pages only);
    /// not in the JSON
    pub pages_read: usize,
    /// whether image extraction finished every batch (`manifest.jsonl` end line `complete`)
    pub images_complete: Option<bool>,
    /// the time image extraction had in all (`--images-deadline`, or its default scaled with
    /// the converted pages), in milliseconds (`manifest.jsonl` header `deadline_ms`)
    pub images_deadline_ms: Option<u64>,
    /// where image extraction spent its time (`pdftomarkdown --images-dir`)
    pub images_timing: Option<extract::Timing>,
    /// the PDF page number of each page written, in order (only with [`Options::page_markers`])
    pub page_numbers: Option<Vec<u32>>,
    /// Page spans and row counts for opt-in table joining.
    pub joined_tables: Vec<JoinedTable>,
    /// Additional joined tables beyond the report's cap.
    pub joined_tables_dropped: usize,
    /// Every table recorded with table markers or [`Converter::collect_record_metadata`],
    /// with its detection method and confidence (at most [`MAX_DOC_TABLES`]).
    pub tables: Vec<table_quality::TableNote>,
    /// tables past [`MAX_DOC_TABLES`] that have no entry in `tables` (their markers stand)
    pub tables_dropped: usize,
    /// First page with an unrecorded table. Its final recorded table need not be its last table.
    pub first_dropped_table_page: Option<u32>,
    /// the lines removed as running headers, footers and page numbers on the pages written
    /// (only after [`Converter::collect_furniture`]); not in the JSON
    pub furniture: Option<furniture_lines::FurnitureLines>,
}

/// The most uncertain math regions a report lists for a document.
pub const MAX_MATH_REGIONS: usize = 1000;

/// The most image entries a report keeps for a document (the producer's own document cap).
pub const MAX_DOC_IMAGES: usize = 100_000;

/// The most table entries a report keeps for a document.
pub const MAX_DOC_TABLES: usize = 100_000;

impl Report {
    /// Whether the input had any `<page>` (input that is not doppler XHTML has none).
    pub fn page_found(&self) -> bool {
        self.parse.pages > 0
    }

    /// The report's `tables` member (with a leading comma), or nothing without tables.
    fn tables_json(&self) -> String {
        use table_quality::fixed2;
        if self.tables.is_empty() {
            return String::new();
        }
        let one = |t: &table_quality::TableNote| {
            let quality = match t.quality {
                Some(q) => format!(
                    "\"confidence\":{},\"grid_support\":{},\"column_alignment\":{},\"fill_ratio\":{},\"row_consistency\":{}",
                    fixed2(q.confidence()),
                    fixed2(q.grid_support),
                    fixed2(q.column_alignment),
                    fixed2(q.fill_ratio),
                    fixed2(q.row_consistency)
                ),
                None => "\"confidence\":null".to_string(),
            };
            format!(
                "{{\"page\":{},\"index\":{},\"method\":\"{}\",\"rows\":{},\"columns\":{},\"bbox\":[{:.2},{:.2},{:.2},{:.2}],{quality}}}",
                t.page,
                t.index,
                t.method.as_str(),
                t.rows,
                t.columns,
                coord(t.bbox.0),
                coord(t.bbox.1),
                coord(t.bbox.2),
                coord(t.bbox.3)
            )
        };
        let dropped = if self.tables_dropped > 0 {
            format!(",\"tables_dropped\":{}", self.tables_dropped)
        } else {
            String::new()
        };
        format!(",\"tables\":[{}]{dropped}", self.tables.iter().map(one).collect::<Vec<_>>().join(","))
    }

    /// The body estimate alone, as a JSON object (`pdftomarkdown --estimate-body`).
    pub fn body_to_json(&self) -> String {
        format!("{{{}}}", &self.body_members()[1..])
    }

    /// The body estimate's JSON members, with a leading comma.
    fn body_members(&self) -> String {
        let b = &self.body;
        let given: Vec<&str> = [(b.size_given, "\"size\""), (b.color_given, "\"color\"")]
            .into_iter()
            .filter(|g| g.0)
            .map(|g| g.1)
            .collect();
        format!(
            ",\"body_size\":{},\"body_color\":{},\"body_sample_pages\":{},\"body_sample_text_pages\":{},\"body_given\":[{}]",
            json_number(b.size),
            serde_json::Value::String(b.color.clone()),
            b.sample_pages,
            b.sample_text_pages,
            given.join(",")
        )
    }

    /// The body estimate and the range, as JSON members (each with a leading comma).
    fn body_json(&self) -> String {
        let mut s = self.body_members();
        if let Some((seeded, all)) = self.heading_sizes {
            s += &format!(",\"heading_sizes\":{{\"seeded\":{seeded},\"total\":{all}}}");
        }
        if let Some(r) = &self.range {
            let why: Vec<String> = r.identity.iter().map(|w| format!("\"{w}\"")).collect();
            s += &format!(
                ",\"range\":{{\"first_page\":{},\"context_before\":{},\"context_after\":{},\"identity\":[{}],\"doc_work_limit\":{}}}",
                r.first_page,
                r.context_before,
                r.context_after,
                why.join(","),
                json_number(r.doc_work_limit)
            );
        }
        s
    }

    /// `mathUncertainRegions`: per uncertain formula (or page not read), its page, box and
    /// reason, so that a caller can crop just those regions for a vision model; at most
    /// [`MAX_MATH_REGIONS`] for the document, the rest counted in `mathUncertainRegionsDropped`.
    fn math_regions_json(&self) -> String {
        let mut items = Vec::new();
        let mut dropped = 0usize;
        for (i, m) in self.math.iter().enumerate() {
            dropped += m.regions_dropped;
            for r in &m.uncertain_regions {
                if items.len() >= MAX_MATH_REGIONS {
                    dropped += 1;
                    continue;
                }
                let (x0, y0, x1, y1) = r.bbox;
                items.push(format!(
                    "{{\"page\":{},\"bbox\":[{:.2},{:.2},{:.2},{:.2}],\"reason\":\"{}\"}}",
                    m.document_page.map_or(i + 1, |page| page as usize),
                    coord(x0),
                    coord(y0),
                    coord(x1),
                    coord(y1),
                    r.reason
                ));
            }
        }
        format!(",\"mathUncertainRegions\":[{}],\"mathUncertainRegionsDropped\":{dropped}", items.join(","))
    }

    /// One line of JSON.
    pub fn to_json(&self) -> String {
        let r = &self.parse;
        let rules_truncated_pages = r.rules_truncated_pages.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>();
        let degraded: Vec<String> = self
            .degraded
            .iter()
            .map(|(i, why)| format!("{{\"page\":{},\"reason\":\"{}\"}}", i + 1, why.as_str()))
            .collect();
        let math = if self.math.is_empty() {
            String::new()
        } else {
            let sum = |f: fn(&math::PageMath) -> usize| self.math.iter().map(f).sum::<usize>();
            let pages = |f: fn(&math::PageMath) -> bool| {
                self.math
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| f(m))
                    .map(|(i, m)| m.document_page.map_or(i + 1, |page| page as usize).to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            format!(
                concat!(
                    ",\"math\":{{\"inline\":{},\"display\":{},\"actualText\":{},\"uncertain\":{},\"partial\":{},\"uncertainWhy\":{{\"unknownGlyph\":{},\"doubt\":{},\"limit\":{},\"mixedActualText\":{}}},\"glyphsLeft\":{},",
                    "\"mathGlyphs\":{},\"skippedPages\":[{}],\"glyphsSkipped\":{},\"glyphsTruncatedPages\":[{}]}},\"mathUncertainPages\":[{}]"
                ),
                sum(|m| m.inline),
                sum(|m| m.display),
                sum(|m| m.actual_text),
                sum(|m| m.uncertain),
                sum(|m| m.partial),
                sum(|m| m.uncertain_unknown),
                sum(|m| m.uncertain_doubt),
                sum(|m| m.uncertain_limit),
                sum(|m| m.uncertain_mixed),
                sum(|m| m.math_glyphs_left),
                sum(|m| m.math_glyphs),
                pages(|m| m.skipped),
                r.glyphs_skipped,
                r.glyphs_truncated_pages.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(","),
                pages(|m| m.uncertain > 0 || m.partial > 0 || m.ocr_layer || m.unreadable)
            ) + &self.math_regions_json()
        };
        let watermark = if self.watermark_words > 0 {
            format!(",\"watermark_words\":{}", self.watermark_words)
        } else {
            String::new()
        };
        let images = if self.images.is_empty() {
            String::new()
        } else {
            let one = |n: &images::Note| {
                format!(
                    "{{\"id\":\"{}\",\"page\":{},\"bbox\":[{:.2},{:.2},{:.2},{:.2}],\"px\":[{},{}],\"kind\":\"{}\",\"placed\":\"{}\"{}{}{}{}{}{}}}",
                    n.id,
                    n.page,
                    coord(n.bbox.0),
                    coord(n.bbox.1),
                    coord(n.bbox.2),
                    coord(n.bbox.3),
                    n.px.0,
                    n.px.1,
                    if n.vector {
                        "vector"
                    } else if n.mask {
                        "mask"
                    } else {
                        "picture"
                    },
                    n.fate.as_str(),
                    n.scan.map(|s| format!(",\"scan\":\"{}\"", s.as_str())).unwrap_or_default(),
                    if n.members > 1 { format!(",\"members\":{}", n.members) } else { String::new() },
                    n.group.as_ref().map(|g| format!(",\"group\":\"{g}\"")).unwrap_or_default(),
                    if n.degraded { ",\"degraded\":true" } else { "" },
                    n.link.as_ref().map(|l| format!(",\"path\":\"{l}\"")).unwrap_or_default()
                        + &n.repeat_of.as_ref().map(|r| format!(",\"repeat_of\":\"{r}\"")).unwrap_or_default(),
                    match (&n.file, self.images_written) {
                        (Some(f), Some(_)) => format!(",\"file\":\"{f}\""),
                        (None, Some(_)) => ",\"file\":null".to_string(),
                        _ => String::new(),
                    }
                )
            };
            let mut budget = if self.images_budget_pages.is_empty() {
                String::new()
            } else {
                let pages: Vec<String> = self.images_budget_pages.iter().map(|i| (i + 1).to_string()).collect();
                format!(",\"images_budget_pages\":[{}]", pages.join(","))
            };
            if self.images_notes_dropped > 0 {
                budget += &format!(",\"images_notes_dropped\":{}", self.images_notes_dropped);
            }
            format!(",\"images\":[{}]{budget}", self.images.iter().map(one).collect::<Vec<_>>().join(","))
        } + &self.tables_json();
        format!(
            concat!(
                "{{\"page_found\":{},\"pages\":{},\"unclosed_pages\":{},\"lines\":{},\"words\":{},",
                "\"words_skipped\":{{\"missing_coord\":{},\"bad_number\":{},\"outside_line\":{},\"unclosed_line\":{}}},",
                "\"unclosed_line_at_eof\":{},\"rules_skipped\":{},\"rules_truncated_pages\":[{}],",
                "\"doc_work\":{},\"doc_work_limit\":{},\"page_work_max\":{},\"degraded\":[{}]{}{}{}{}{}}}"
            ),
            self.page_found(),
            r.pages,
            r.pages.saturating_sub(r.page_closes),
            r.lines,
            r.words,
            r.words_missing_coord,
            r.words_bad_number,
            r.words_outside_line,
            r.words_unclosed_line,
            r.unclosed_line_at_eof,
            r.rules_skipped,
            rules_truncated_pages.join(","),
            self.doc_work,
            json_number(self.doc_work_limit),
            self.page_work_max,
            degraded.join(","),
            self.body_json(),
            math,
            images,
            watermark,
            self.images_written.map(|n| format!(",\"images_written\":{n}")).unwrap_or_default()
                + &self.images_confined.map(|c| format!(",\"images_confined\":{c}")).unwrap_or_default()
                + &self.images_complete.map(|c| format!(",\"images_complete\":{c}")).unwrap_or_default()
                + &self.images_deadline_ms.map(|d| format!(",\"images_deadline_ms\":{d}")).unwrap_or_default()
                + &self.images_timing.as_ref().map(|t| format!(",{}", t.to_json())).unwrap_or_default()
                + &self
                    .page_numbers
                    .as_ref()
                    .map(|v| {
                        let v: Vec<String> = v.iter().map(|n| n.to_string()).collect();
                        format!(",\"page_numbers\":[{}]", v.join(","))
                    })
                    .unwrap_or_default()
                + &self
                    .images_error
                    .as_ref()
                    .map(|e| format!(",\"images_error\":{}", serde_json::Value::String(e.clone())))
                    .unwrap_or_default()
                + &if r.page_info.iter().all(|p| p.crop.is_none()) {
                    // only with the producer's crop sizes (pdftomarkdown --page-info)
                    String::new()
                } else {
                    let v: Vec<String> = r
                        .page_info
                        .iter()
                        .enumerate()
                        .map(|(i, p)| {
                            format!(
                                "{{\"page\":{},\"size\":{},\"words\":{},\"invisible\":{},\"text\":\"{}\"}}",
                                // the PDF's page number (pdftotext writes it with -crop-sizes), so a
                                // -f/-l range reports its own pages; else the position
                                p.number.unwrap_or(i as u32 + 1),
                                p.crop.as_deref().map_or("null".to_string(), |s| format!("\"{s}\"")),
                                p.words,
                                p.invisible,
                                p.text_layer()
                            )
                        })
                        .collect();
                    format!(",\"page_info\":[{}]", v.join(","))
                }
                + &if self.joined_tables.is_empty() {
                    String::new()
                } else {
                    let records: Vec<_> = self
                        .joined_tables
                        .iter()
                        .map(|table| {
                            format!(
                                "{{\"startPage\":{},\"endPage\":{},\"rows\":{}}}",
                                table.start_page, table.end_page, table.rows
                            )
                        })
                        .collect();
                    format!(
                        ",\"joinedTables\":[{}],\"joinedTablesDropped\":{}",
                        records.join(","),
                        self.joined_tables_dropped
                    )
                }
        )
    }
}

/// A finite number as JSON (`null` otherwise); integers without a fraction.
fn json_number(v: f64) -> String {
    if v.is_finite() { format!("{v}") } else { "null".to_string() }
}

/// A report coordinate, within a billion points of the origin (direct XHTML can say 1e308, which
/// would print as hundreds of digits).
fn coord(v: f64) -> f64 {
    v.clamp(-1e9, 1e9)
}

/// One Markdown string per page.
pub fn to_markdown(xhtml: &str, p: &Params) -> Vec<String> {
    to_markdown_report(xhtml, p).0
}

/// A degraded page: its kept lines in poppler order, one per Markdown line.
fn plain_lines(page: &Page, drop: &[bool]) -> String {
    let kept: Vec<&str> = page
        .lines
        .iter()
        .zip(drop)
        .filter(|(_, d)| !**d)
        .map(|(l, _)| strip(l.text()))
        .filter(|t| !t.is_empty())
        .collect();
    kept.join("\n")
}

/// How tables are written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableFormat {
    /// GFM pipe tables (the first row is always the header row).
    #[default]
    Gfm,
    /// HTML `<table>` blocks: escaped cells, `<thead>` only for a detected header, `dir="rtl"`
    /// for right-to-left tables. Prose stays Markdown.
    Html,
}

/// Output choices that are not layout tuning (those are [`Params`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub tables: TableFormat,
    /// Read typeset math from `pdftotext -glyphs` records and write it as LaTeX (`$...$`,
    /// `$$...$$`). Off: glyph records are ignored and the output is unchanged.
    pub math: bool,
    /// Mark where pictures sit in the text, for a caller that restitches them (see
    /// [`images`]). Needs `pdftotext -images`; off, image records are ignored and the output
    /// is unchanged.
    pub markers: bool,
    /// Only the table markers of [`Options::markers`]: a `<!-- doppler:table method=M
    /// confidence=C -->` comment before each table and its entry in the report's `tables`
    /// (`--table-markers`), for a caller that routes tables on their confidence. Implied by
    /// `markers`.
    pub table_markers: bool,
    /// Start each page with a sealed `<!-- doppler:page N -->` line (its PDF page number); the
    /// report lists the pages written (`page_numbers`).
    pub page_markers: bool,
    /// The PDF page number of the first page, for pages whose producer did not write
    /// `number="N"` (`-f`; default 1).
    pub first_page: Option<u32>,
}

/// One Markdown string per page, and a [`Report`] of what was skipped or simplified.
pub fn to_markdown_report(xhtml: &str, p: &Params) -> (Vec<String>, Report) {
    to_markdown_report_with(xhtml, p, &Options::default())
}

/// [`to_markdown_report`] with output [`Options`].
pub fn to_markdown_report_with(xhtml: &str, p: &Params, o: &Options) -> (Vec<String>, Report) {
    let mut parse = ParseReport::default();
    let pages = model::parse_with(xhtml, &mut parse, o.math);
    let mut out = Vec::with_capacity(pages.len());
    let mut c = Converter::new(p, *o, None);
    for page in pages {
        c.push(page, &mut |_, md| out.push(md));
    }
    let report = c.finish(parse, &mut |_, md| out.push(md));
    (out, report)
}

/// How the body font size and colour are estimated (see [`Window`]).
/// `Pages` and `TextPages` also end once the pages held reach [`BODY_SAMPLE_MAX_ITEMS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodySample {
    /// over every page of the document (every page waits for the last one)
    Document,
    /// over the first N pages, blank ones included (the windowed rule before 2026-11:
    /// N = window + 1, which takes front matter for the body on small windows)
    Pages(usize),
    /// over the pages up to and including the N-th that has text, or the first 2N pages when
    /// fewer have text (scans without a text layer): pages are held, and none is written, until
    /// then (or the end of the input)
    TextPages(usize),
}

/// The body sample of a furniture window by default: pages up to the 16th with text. Measured
/// on 18 long PDFs (FURNITURE.md), 16 pages give the whole document's body size on 16 of 18,
/// the same as 32 (which misses a different one), with no change in the judged golden cases;
/// shorter samples (the old first window + 1 pages) gave it on 4 to 13 of 15. 16 halves what
/// is held before the first page is written (owner decision).
pub const DEFAULT_BODY_PAGES: usize = 16;

/// A page-count body sample ([`BodySample::Pages`], [`BodySample::TextPages`]) is also complete
/// once the pages it holds have this many words, rules and glyph records in all: the
/// pages held before the first is written are bounded in size, not only in number. Ordinary
/// text pages hold a few thousand; 32 of them stay well under it.
pub const BODY_SAMPLE_MAX_ITEMS: usize = 256 * 1024;

/// The furniture window of `pdftomarkdown --stream` (pages either side). 4 (owner decision,
/// FURNITURE.md): with the body sample separated, it leaves about 15% fewer running heads and
/// footers than 16 with no change in the judged golden cases; 16 agrees more closely with the
/// whole-document run, which itself keeps the most running heads.
pub const STREAM_WINDOW: usize = 4;

/// What a [`Converter`] looks at beyond the page it writes, and which pages it writes.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// Furniture window: running headers and footers, repeated watermark words and backdrop
    /// pictures are judged over this many pages either side of each page. `None`: over the
    /// whole document (every page waits for the last one).
    pub furniture: Option<usize>,
    /// Pages the body size and colour are estimated from. `None`:
    /// `TextPages(DEFAULT_BODY_PAGES)` with a furniture window, else `Document`.
    pub body: Option<BodySample>,
    /// Body font size given by the caller (no estimate).
    pub body_size: Option<f64>,
    /// Body colour given by the caller (no estimate).
    pub body_color: Option<String>,
    /// Leading context: the first `skip` pages are read (they count towards repetition and
    /// the body estimate) but not written or reported.
    pub skip: usize,
    /// Pages written after the leading context; the pages after them are trailing context.
    /// `None`: every page after the leading context.
    pub emit: Option<usize>,
    /// Trailing context pages asked for (for the report's identity check only).
    pub after: usize,
    /// The PDF page number of the first page read (1 for a whole document): the document
    /// work budget at a page depends on it, and the report's identity check.
    pub first_page: u32,
    /// How heading levels are set (see [`HeadingLevels`]).
    pub headings: HeadingLevels,
}

/// How heading levels are set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeadingLevels {
    /// by the heading's size relative to the body size (`h1_ratio`, `h2_ratio`)
    #[default]
    Size,
    /// by the rank of the heading's size among the document's heading sizes, seeded from the
    /// first pages and only added to after (see [`heading_levels`]); the body size still
    /// decides which paragraphs are headings
    Rank,
}

impl Default for Window {
    fn default() -> Self {
        Window {
            furniture: None,
            body: None,
            body_size: None,
            body_color: None,
            skip: 0,
            emit: None,
            after: 0,
            first_page: 1,
            headings: HeadingLevels::Size,
        }
    }
}

impl Window {
    /// A furniture window of `w` pages either side (`None`: the whole document) with the
    /// default body estimate.
    pub fn furniture(w: Option<usize>) -> Self {
        Window { furniture: w, ..Window::default() }
    }

    /// The body sample this window uses.
    pub fn body_sample(&self) -> BodySample {
        self.body.unwrap_or(match self.furniture {
            Some(_) => BodySample::TextPages(DEFAULT_BODY_PAGES),
            None => BodySample::Document,
        })
    }

    /// Whether this is a page range (leading or trailing context, or a range that does not start
    /// at the first page).
    fn is_range(&self) -> bool {
        self.skip > 0 || self.emit.is_some() || self.first_page > 1
    }
}

/// The body estimate a conversion used (always in the report).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BodyInfo {
    pub size: f64,
    pub color: String,
    /// pages read when the estimate was fixed (0 when both were given)
    pub sample_pages: usize,
    /// of those, pages with text
    pub sample_text_pages: usize,
    pub size_given: bool,
    pub color_given: bool,
}

/// A page range converted with context: what was read around it, and why its pages may differ
/// from the same pages of a whole-document conversion with the same window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RangeInfo {
    /// PDF page number of the first page written
    pub first_page: u32,
    pub context_before: usize,
    pub context_after: usize,
    /// reasons the written pages may differ from a whole-document run (empty: identical,
    /// provided the whole run degrades no page for the document budget)
    pub identity: Vec<&'static str>,
    /// the document budget at the first page written (it only grows after it): the ranges of a
    /// document are identical to the whole run when, for each range, its `doc_work` and that of
    /// the ranges before it sum to at most this
    pub doc_work_limit: f64,
}

/// Page-at-a-time conversion with a bounded lookahead. Two decisions look beyond the page: the
/// body font size and colour (estimated from a sample of pages and fixed before the first page
/// is written, see [`BodySample`], or given), and running headers and footers (a margin line
/// repeated on `furniture_min_share` of the pages within the furniture window either side).
/// The converter holds the pages read but not yet written: at most the furniture window + 1,
/// or the body sample when it is longer (a page-count sample also ends at
/// [`BODY_SAMPLE_MAX_ITEMS`]), plus the margin keys of `window` written pages.
///
/// With no furniture window and the document body estimate (`Window::default()`), both
/// decisions see the whole document and the output is [`to_markdown_report_with`]'s. A window
/// at least as long as the document does too only when the body sample also covers the
/// document ([`BodySample::Document`], or a given body equal to the whole document's): the
/// default sample, 32 pages with text, sees only the start of a longer document.
///
/// Every detection of content by its repetition across pages (running headers and footers,
/// repeated watermark words and backdrop pictures) sees only the furniture window.
pub struct Converter<'p> {
    p: &'p Params,
    o: Options,
    win: Window,
    sample: BodySample,
    /// received pages not yet written, oldest first: page `next` onwards
    ahead: VecDeque<(Page, Margins)>,
    /// margins of written pages still inside the window, oldest first
    behind: VecDeque<Margins>,
    counts: MarginCounts,
    /// pages in `counts`: the window around the next page to write
    counted: usize,
    /// pages whose margins went into `counts` (0..added)
    added: usize,
    received: usize,
    text_pages: usize,
    /// words, rules and glyph records of the pages received (for the body sample)
    items: usize,
    /// the body estimate was fixed by the end of the input, not by a complete sample
    body_at_end: bool,
    next: usize,
    body: Option<(f64, String)>,
    body_info: BodyInfo,
    spent: u64,
    report: Report,
    /// what the page just written left open, for the next to continue (only with markers)
    carry: stitch::Carry,
    record_metadata: bool,
    collect_furniture_margins: bool,
    join_tables: Option<table_join::TableJoiner>,
    /// `carry` may differ from a whole-document run's (a range whose context does not reach
    /// back to the start of a table that runs on)
    carry_unsure: bool,
    /// `carry_unsure` when the first written page was reached
    carry_unsure_at_first: bool,
    /// lines and words of the context pages (taken out of the parse report)
    context_lines: usize,
    context_words: usize,
    /// this conversion's seal on its own markers (see [`images::seal`])
    seal: String,
    /// with [`HeadingLevels::Rank`], the document's heading sizes once seeded
    headings: Option<heading_levels::HeadingTable>,
    /// the heading seed was fixed by the end of the input, not by a complete sample
    headings_at_end: bool,
    /// the links of marked images (see [`extract::layout`])
    linker: extract::layout::Linker,
    /// [`Converter::with_doc_stats`]: the whole document's statistics were given, so the margin
    /// counts are complete and each page is written as soon as it is read
    doc_stats: Option<DocStats>,
}

/// What a whole-document conversion (no furniture window) learns from every page before it
/// writes the first: the body estimate and how many pages have each margin line, watermark
/// word and backdrop picture. [`DocStatsPass`] collects them in one pass over the pages, holding
/// only these counts; [`Converter::with_doc_stats`] then converts a second pass over the same
/// pages page by page, and writes the same bytes as [`Converter::new`] with no window.
#[derive(Clone, Default)]
pub struct DocStats {
    counts: MarginCounts,
    pages: usize,
    text_pages: usize,
    body: (f64, String),
}

impl DocStats {
    /// Pages counted.
    pub fn pages(&self) -> usize {
        self.pages
    }
}

/// The first pass of a two-pass whole-document conversion (see [`DocStats`]): each page is read
/// as [`Converter::push`] reads it (pictures dropped without markers, page-local watermarks
/// stripped, math rewritten), counted, and dropped.
pub struct DocStatsPass<'p> {
    p: &'p Params,
    o: Options,
    stats: DocStats,
    body: BodyCounter,
    content_truncated: bool,
}

impl<'p> DocStatsPass<'p> {
    /// With the parameters and options of the conversion that will use the statistics.
    pub fn new(p: &'p Params, o: Options) -> Self {
        DocStatsPass { p, o, stats: DocStats::default(), body: BodyCounter::default(), content_truncated: false }
    }

    pub fn push(&mut self, mut page: Page) {
        self.content_truncated |= page.content_truncated;
        normalize(&mut page, self.p, &self.o);
        if page.lines.iter().any(|l| !l.words.is_empty()) {
            self.stats.text_pages += 1;
        }
        self.body.add(&page);
        self.stats.counts.add(&Margins::of(&page, self.p));
        self.stats.pages += 1;
    }

    /// The first pass so far, from a whole-document converter's held pages: what
    /// [`DocStatsPass::push`] of each of its pages would have counted (they were read the same
    /// way), without reading them again. `None` (and the converter is dropped) unless `conv`
    /// has no furniture window and no statistics given, and has written nothing.
    pub fn from_held(conv: Converter<'p>) -> Option<Self> {
        if conv.win.furniture.is_some() || conv.doc_stats.is_some() || conv.next > 0 {
            return None;
        }
        let mut pass = DocStatsPass::new(conv.p, conv.o);
        for (page, m) in &conv.ahead {
            pass.body.add(page);
            pass.stats.counts.add(m);
        }
        pass.stats.pages = conv.received;
        pass.stats.text_pages = conv.text_pages;
        pass.content_truncated = conv.report.content_truncated;
        Some(pass)
    }

    /// Pages counted so far.
    pub fn pages(&self) -> usize {
        self.stats.pages
    }

    /// Whether a page so far was cut short by its producer (see [`Converter::content_truncated`]).
    pub fn content_truncated(&self) -> bool {
        self.content_truncated
    }

    pub fn finish(mut self) -> DocStats {
        self.stats.body = self.body.estimate();
        self.stats
    }
}

/// What [`Converter::push`] does to a page before anything looks past it: without markers its
/// pictures and drawings are dropped, page-local watermark words are stripped, and with math its
/// lines are rewritten. Returns the watermark words stripped and the page's math statistics.
fn normalize(page: &mut Page, p: &Params, o: &Options) -> (usize, Option<math::PageMath>) {
    if !o.markers {
        page.images = Vec::new();
        page.graphics = Vec::new();
    }
    let watermark_words = if p.watermarks { watermark::strip_local(page, p) } else { 0 };
    let math = o.math.then(|| {
        let (lines, stats) = math::rewrite_page_with(page, &math::MathOptions::default(), Some(p));
        page.lines = lines;
        stats
    });
    (watermark_words, math)
}

impl<'p> Converter<'p> {
    /// A converter with a furniture window of `window` pages (`None`: the whole document) and
    /// the default body estimate.
    pub fn new(p: &'p Params, o: Options, window: Option<usize>) -> Self {
        Self::with(p, o, Window::furniture(window))
    }

    pub fn with(p: &'p Params, o: Options, win: Window) -> Self {
        let sample = win.body_sample();
        let body_info = BodyInfo {
            size_given: win.body_size.is_some(),
            color_given: win.body_color.is_some(),
            ..BodyInfo::default()
        };
        let carry_unsure = o.markers && win.first_page > 1;
        let mut c = Converter {
            p,
            o,
            win,
            sample,
            ahead: VecDeque::new(),
            behind: VecDeque::new(),
            counts: MarginCounts::default(),
            counted: 0,
            added: 0,
            received: 0,
            text_pages: 0,
            items: 0,
            body_at_end: false,
            next: 0,
            body: None,
            body_info,
            spent: 0,
            report: Report::default(),
            carry: stitch::Carry::default(),
            record_metadata: false,
            collect_furniture_margins: false,
            join_tables: None,
            carry_unsure,
            carry_unsure_at_first: false,
            context_lines: 0,
            context_words: 0,
            seal: if o.markers || o.page_markers || o.table_markers { images::seal() } else { String::new() },
            headings: None,
            headings_at_end: false,
            linker: extract::layout::Linker::default(),
            doc_stats: None,
        };
        c.decide_body(false);
        c
    }

    /// The second pass of a two-pass whole-document conversion: `stats` are the first pass's
    /// over the same pages (see [`DocStats`]). Each page is written once it is read (after the
    /// heading seed with [`HeadingLevels::Rank`]), holding one page instead of the document;
    /// the pages and report are those of [`Converter::with`] with `win`. `win` must have no
    /// furniture window and estimate the body over the whole document ([`BodySample::Document`])
    /// or be given it (`None` otherwise: the statistics are of the whole document).
    pub fn with_doc_stats(p: &'p Params, o: Options, win: Window, stats: DocStats) -> Option<Self> {
        let body_given = win.body_size.is_some() && win.body_color.is_some();
        if win.furniture.is_some() || !(win.body_sample() == BodySample::Document || body_given) {
            return None;
        }
        let mut c = Self::with(p, o, win);
        // the margins of every page are counted already
        c.counts = stats.counts.clone();
        c.counted = stats.pages;
        c.doc_stats = Some(stats);
        // a whole run fixes the body at the end of the input, over every page
        c.decide_body(true);
        Some(c)
    }

    /// The body (size, colour), once fixed: when the sample is complete, both were given, or
    /// at the end of the input.
    pub fn body(&self) -> Option<(f64, &str)> {
        self.body.as_ref().map(|(s, c)| (*s, c.as_str()))
    }

    pub fn content_truncated(&self) -> bool {
        self.report.content_truncated
    }

    /// Pages pushed so far (context pages included).
    pub fn pages_read(&self) -> usize {
        self.received
    }

    /// Whether the page read at local index `i` is written (not context).
    fn emitted(&self, i: usize) -> bool {
        i >= self.win.skip && self.win.emit.is_none_or(|e| i - self.win.skip < e)
    }

    /// Fixes the body when the sample is complete (`end`: the input ended).
    fn decide_body(&mut self, end: bool) {
        if self.body.is_some() {
            return;
        }
        let given = (self.win.body_size, self.win.body_color.clone());
        let both_given = matches!(given, (Some(_), Some(_)));
        let complete = both_given
            || match self.sample {
                BodySample::Document => false,
                BodySample::Pages(n) => self.received >= n || self.items >= BODY_SAMPLE_MAX_ITEMS,
                BodySample::TextPages(n) => {
                    self.text_pages >= n || self.received >= n.saturating_mul(2) || self.items >= BODY_SAMPLE_MAX_ITEMS
                }
            };
        if !(end || complete) {
            return;
        }
        self.body_at_end = !complete;
        let (size, color) = match given {
            (Some(s), Some(c)) => (s, c),
            (s, c) => {
                let (size, color) = match &self.doc_stats {
                    Some(d) => {
                        self.body_info.sample_pages = d.pages;
                        self.body_info.sample_text_pages = d.text_pages;
                        d.body.clone()
                    }
                    None => {
                        self.body_info.sample_pages = self.received;
                        self.body_info.sample_text_pages = self.text_pages;
                        body_size(self.ahead.iter().map(|(pg, _)| pg))
                    }
                };
                (s.unwrap_or(size), c.unwrap_or(color))
            }
        };
        self.body_info.size = size;
        self.body_info.color = color.clone();
        self.body = Some((size, color));
    }

    /// Seeds the heading table (with [`HeadingLevels::Rank`]) once the first
    /// [`DEFAULT_BODY_PAGES`] pages with text are read, as the body's `TextPages` sample (`end`:
    /// the input ended). Nothing is written before.
    fn decide_headings(&mut self, end: bool) {
        if self.win.headings != HeadingLevels::Rank || self.headings.is_some() {
            return;
        }
        let n = DEFAULT_BODY_PAGES;
        let complete =
            self.text_pages >= n || self.received >= n.saturating_mul(2) || self.items >= BODY_SAMPLE_MAX_ITEMS;
        if !(end || complete) {
            return;
        }
        self.headings_at_end = !complete;
        // no page has been written yet: `ahead` holds every page read
        self.headings = Some(heading_levels::HeadingTable::seed(self.ahead.iter().map(|(pg, _)| pg), self.p));
    }

    /// Whether pages can be written: the body is fixed, and the heading table seeded when
    /// levels are ranked.
    fn ready(&self) -> bool {
        self.body.is_some() && (self.win.headings != HeadingLevels::Rank || self.headings.is_some())
    }

    /// The links of marked images (default: `images/` prefix, `.webp` pictures, `.svg`
    /// figures, repeats linked to their first placement). Set before the first page.
    pub fn set_link_style(&mut self, style: extract::layout::LinkStyle) {
        self.linker = extract::layout::Linker::new(style);
    }

    /// Keep the lines removed as running headers, footers and page numbers of the pages
    /// written, in the report's `furniture` (`pdftomarkdown --furniture-out`). Context pages
    /// add none. Call before reading input; the Markdown does not change.
    pub fn collect_furniture(&mut self) {
        if self.report.furniture.is_none() {
            self.report.furniture = Some(furniture_lines::FurnitureLines::default());
        }
    }

    /// Also collect kept outer-margin geometry metadata (`--furniture-margins`) in the report's
    /// `furniture` alongside removed lines. Call before reading input; the Markdown does not change.
    pub fn collect_furniture_margins(&mut self) {
        self.collect_furniture();
        self.collect_furniture_margins = true;
    }

    /// Enable metadata for independent output records before reading input. Output callbacks
    /// then receive the one-based source page number, and table notes are collected even when
    /// Markdown markers are disabled.
    pub fn collect_record_metadata(&mut self, layout: bool) {
        self.record_metadata = true;
        if layout {
            self.report.layout_records = Some(page_layout::LayoutRecords::default());
        }
    }

    /// Join compatible tables across adjoining pages without removing page slots.
    /// Call before reading input. Image/continuation marker mode keeps tables page-local.
    pub fn enable_page_table_joining(&mut self) -> bool {
        if self.o.markers || self.received != 0 {
            return false;
        }
        self.join_tables = Some(table_join::TableJoiner::new(self.win.furniture.unwrap_or(16).clamp(1, 64)));
        true
    }

    fn emit_joined_pages(&mut self, pages: Vec<table_join::JoinPage>, out: &mut dyn FnMut(usize, String)) {
        for page in pages {
            let body = page.layout.markdown(self.o.tables, self.o.math, &self.seal);
            let body = with_scan_marker(page.scan_marker, body);
            out(
                if self.record_metadata { page.number as usize } else { page.index },
                self.written_with_notes(page.number, page.notes, body),
            );
        }
    }

    fn flush_joined_pages(&mut self, out: &mut dyn FnMut(usize, String)) {
        if let Some(joiner) = &mut self.join_tables {
            let pages = joiner.flush();
            self.emit_joined_pages(pages, out);
        }
    }

    /// A page's Markdown as written: its page marker, then (with markers or page markers)
    /// neutralised PDF text and the converter's markers expanded (see [`images::unseal`]). The
    /// notes of the page (from `first_note`) get their links.
    fn written(&mut self, number: u32, first_note: usize, md: String) -> String {
        self.written_with_notes(number, first_note..self.report.images.len(), md)
    }

    fn written_with_notes(&mut self, number: u32, notes: std::ops::Range<usize>, md: String) -> String {
        // superscript and subscript tags (scripts.rs), before anything looks at the text
        let md = match scripts::tags(&md) {
            std::borrow::Cow::Borrowed(_) => md,
            std::borrow::Cow::Owned(t) => t,
        };
        let md = if self.o.page_markers {
            self.report.page_numbers.get_or_insert_with(Vec::new).push(number);
            let m = format!("<!-- doppler{}:page {number} -->", self.seal);
            if md.is_empty() { m } else { format!("{m}\n\n{md}") }
        } else {
            md
        };
        if !self.o.markers && !self.o.page_markers && !self.o.table_markers {
            return md;
        }
        let len = self.report.images.len();
        let notes = &mut self.report.images[notes.start.min(len)..notes.end.min(len)];
        self.linker.assign(notes);
        let links: std::collections::HashMap<&str, &str> =
            notes.iter().filter_map(|n| Some((n.id.as_str(), n.link.as_deref()?))).collect();
        let linker = &self.linker;
        // a marker whose note was dropped (past the report's cap) has no manifest entry and no
        // file: it keeps the neutral `doppler-image:<id>` form instead of a path
        images::unseal(&md, &self.seal, &|id| links.get(id).and_then(|l| linker.target(id, Some(l))))
    }

    /// Adds the next page; passes (page index, Markdown) to `out` for each page whose window
    /// is now complete. The default index counts written pages starting at zero, excluding
    /// context. After [`Self::collect_record_metadata`], the index is the one-based PDF page number.
    pub fn push(&mut self, mut page: Page, out: &mut dyn FnMut(usize, String)) {
        self.report.content_truncated |= page.content_truncated;
        let local = self.received;
        let emitted = self.emitted(local);
        if !emitted {
            self.context_lines += page.lines.len();
            self.context_words += page.lines.iter().map(|l| l.words.len()).sum::<usize>();
        }
        let (watermark_words, math) = normalize(&mut page, self.p, &self.o);
        if emitted {
            self.report.watermark_words += watermark_words;
        }
        if let Some(mut stats) = math
            && emitted
        {
            let pi = local - self.win.skip;
            if stats.ocr_layer {
                self.report.degraded.push((pi, Degraded::OcrTextLayer));
            } else if stats.unreadable {
                self.report.degraded.push((pi, Degraded::UnreadableText));
            }
            let fallback = self.o.first_page.map_or_else(
                || self.win.first_page.saturating_add(local as u32),
                |first_page| first_page.saturating_add(pi as u32),
            );
            stats.document_page = Some(page.number.unwrap_or(fallback));
            self.report.math.push(stats);
        }
        // links and form fields (pdftotext -annots), before anything reads the words
        annots::assign_links(&mut page);
        annots::place_fields(&mut page);
        if page.lines.iter().any(|l| !l.words.is_empty()) {
            self.text_pages += 1;
        }
        let words: usize = page.lines.iter().map(|l| l.words.len()).sum();
        // images and graphics are capped per page by the parser, and counting them would make
        // the sample depend on --markers
        self.items = self.items.saturating_add(words + page.rules.len() + page.glyphs.len() + page.extra_glyphs.len());
        let m = Margins::of(&page, self.p);
        self.received += 1;
        self.ahead.push_back((page, m));
        self.decide_body(false);
        self.decide_headings(false);
        while self.ready()
            && (self.win.furniture.is_some_and(|w| self.ahead.len() > w)
                || (self.doc_stats.is_some() && !self.ahead.is_empty()))
        {
            self.write_next(out);
        }
    }

    /// Ends the input: writes the remaining pages and returns the report, with `parse` as its
    /// parse report.
    pub fn finish(mut self, mut parse: ParseReport, out: &mut dyn FnMut(usize, String)) -> Report {
        self.decide_body(true);
        self.decide_headings(true);
        while !self.ahead.is_empty() {
            self.write_next(out);
        }
        self.flush_joined_pages(out);
        if let Some(joiner) = self.join_tables.take() {
            (self.report.joined_tables, self.report.joined_tables_dropped) = joiner.reports();
        }
        // the parse report covers the written pages only
        let context = self.received - (self.next_emitted());
        if self.win.is_range() {
            let (skip, kept) = (self.win.skip, self.next_emitted());
            let in_range = |i: &usize| *i >= skip && *i - skip < kept;
            parse.rules_truncated_pages =
                parse.rules_truncated_pages.iter().filter(|i| in_range(i)).map(|i| i - skip).collect();
            parse.glyphs_truncated_pages =
                parse.glyphs_truncated_pages.iter().filter(|i| in_range(i)).map(|i| i - skip).collect();
            let info: Vec<_> =
                parse.page_info.iter().enumerate().filter(|(i, _)| in_range(i)).map(|(_, p)| p.clone()).collect();
            parse.page_info = info;
            parse.pages = parse.pages.saturating_sub(context);
            parse.page_closes = parse.page_closes.saturating_sub(context);
            parse.lines = parse.lines.saturating_sub(self.context_lines);
            parse.words = parse.words.saturating_sub(self.context_words);
            self.report.range = Some(self.range_info());
        }
        self.report.parse = parse;
        self.report.pages_read = self.received;
        self.report.doc_work = self.spent;
        self.report.doc_work_limit =
            self.p.doc_work_limit((self.win.first_page as usize).saturating_sub(1) + self.received);
        self.report.body = self.body_info.clone();
        self.report.heading_sizes = self.headings.as_ref().map(|t| (t.seeded, t.len()));
        self.report
    }

    /// Pages written (not context).
    fn next_emitted(&self) -> usize {
        let after_skip = self.received.saturating_sub(self.win.skip);
        self.win.emit.map_or(after_skip, |e| after_skip.min(e))
    }

    fn range_info(&self) -> RangeInfo {
        let w = &self.win;
        let emitted = self.next_emitted();
        let got_after = self.received - w.skip.min(self.received) - emitted;
        let first_written = w.first_page as usize + w.skip;
        let mut identity: Vec<&'static str> = Vec::new();
        // the body estimate saw other pages than a whole run's
        let given = self.body_info.size_given && self.body_info.color_given;
        // the range ended before the sample did
        let sample_cut = self.body_at_end;
        if !given && (w.first_page > 1 || (w.emit.is_some() && sample_cut)) {
            identity.push("body");
        }
        match w.furniture {
            None => identity.push("furniture"),
            Some(f) => {
                // too few pages either side, unless the document starts or ends there
                let short_before = w.skip < f && w.first_page > 1;
                let short_after = w.emit.is_some() && got_after == w.after && w.after < f;
                if short_before || short_after {
                    identity.push("context");
                }
            }
        }
        if self.carry_unsure_at_first {
            identity.push("markers");
        }
        // ranked heading levels: the seed is the document's first pages, and sizes are added
        // in page order from there
        if w.headings == HeadingLevels::Rank && (w.first_page > 1 || (w.emit.is_some() && self.headings_at_end)) {
            identity.push("headings");
        }
        if first_written > 1 {
            // the work of the pages before the range is not charged here
            identity.push("doc_work");
        }
        RangeInfo {
            first_page: first_written as u32,
            context_before: w.skip.min(self.received),
            context_after: got_after,
            identity,
            doc_work_limit: self.p.doc_work_limit(first_written),
        }
    }

    fn write_next(&mut self, out: &mut dyn FnMut(usize, String)) {
        if self.ahead.is_empty() {
            return;
        }
        // margins of the pages up to `furniture` after this one go into the counts
        let upto = match self.win.furniture {
            Some(w) => self.next.saturating_add(w).saturating_add(1).min(self.received),
            // the document's counts were given: nothing to add
            None if self.doc_stats.is_some() => 0,
            None => self.received,
        };
        while self.added < upto {
            if let Some((_, m)) = self.ahead.get(self.added - self.next) {
                self.counts.add(m);
            }
            self.counted += 1;
            self.added += 1;
        }
        let Some((page, m)) = self.ahead.pop_front() else { return };
        let local = self.next;
        self.next += 1;
        if let Some(w) = self.win.furniture {
            while self.behind.len() > w {
                if let Some(old) = self.behind.pop_front() {
                    self.counts.remove(&old);
                    self.counted -= 1;
                }
            }
        }
        let emitted = self.emitted(local);
        let before = local < self.win.skip;
        if emitted {
            if local == self.win.skip {
                self.carry_unsure_at_first = self.carry_unsure;
            }
            self.write_page(local - self.win.skip, page, &m, out);
        } else if before && self.o.markers {
            // a leading context page is laid out (not written, not reported) only for what it
            // leaves open for the next page (continuation markers). Its work is charged to
            // the document budget (a whole run charges it too, and more before it), so the
            // range stays within the document budget
            let report = std::mem::take(&mut self.report);
            let unsure = self.carry_unsure;
            self.write_page(local, page, &m, &mut |_, _| {});
            // what this page leaves open depends on what it was handed only through a table
            // that runs on from the previous page to its end
            self.carry_unsure = unsure && self.carry.depends_on_prev();
            self.report = report;
        }
        if self.win.furniture.is_some() {
            self.behind.push_back(m);
        }
    }

    /// Lays out one page and passes its Markdown to `out` (`pi`: its index in the report).
    fn write_page(&mut self, pi: usize, mut page: Page, m: &Margins, out: &mut dyn FnMut(usize, String)) {
        // the hyphenated words of the window, for line-end hyphens in prose
        let page_params = Params {
            // With glyph records the math pass already owns scripts.
            scripts: self.p.scripts && (!self.o.math || page.glyphs.is_empty()),
            display_math_paragraphs: self.o.math || self.p.display_math_paragraphs,
            hyphen_words: if self.p.dehyphenate { Some(self.counts.hyphens.clone()) } else { None },
            ..self.p.clone()
        };
        let p = &page_params;
        let (body, body_color) = self.body.clone().unwrap_or((10.0, String::new()));
        // large words that repeat on enough pages (computed over the window, like running
        // headers); a page that loses words gets its margins read again
        let need = pmax(2.0, p.furniture_min_share * self.counted as f64);
        let mut repeated_pictures: Vec<bool> = Vec::new();
        let mut fresh: Option<Margins> = None;
        if p.watermarks && self.counted >= 2 {
            if !page.images.is_empty() {
                repeated_pictures = page
                    .images
                    .iter()
                    .map(|im| {
                        watermark::image_key(&page, im)
                            .is_some_and(|k| self.counts.pictures.get(&k).is_some_and(|&n| n as f64 >= need))
                    })
                    .collect();
            }
            let removed = watermark::strip_repeated(&mut page, m.body, &self.counts.marks, need, p);
            if removed > 0 {
                self.report.watermark_words += removed;
                fresh = Some(Margins::of(&page, p));
            }
        }
        let drop = furniture(&page, fresh.as_ref().unwrap_or(m), &self.counts, self.counted, p);
        let n = page.lines.len();
        // the budget grows with the pages of the document up to this one (the PDF's page
        // number: a range or a stream sees what a whole run sees here)
        let doc_left = p.doc_work_limit((self.win.first_page as usize).saturating_sub(1) + self.next)
            - self.spent as f64
            - n as f64;
        let early = if page.content_truncated {
            Some(Degraded::ContentTruncated)
        } else if n as f64 > p.max_page_lines {
            Some(Degraded::PageLines)
        } else if page.rules.len() as f64 > p.max_page_rules {
            Some(Degraded::PageRules)
        } else if doc_left < 0.0 {
            Some(Degraded::DocWork)
        } else {
            None
        };
        let number = page.number.unwrap_or(pi as u32 + 1);
        // the page marker's number: the producer's, else counted from -f
        let marked = page.number.unwrap_or(self.o.first_page.unwrap_or(1).saturating_add(pi as u32));
        // (a leading context page is laid out with another report: it adds nothing here)
        if let Some(f) = &mut self.report.furniture {
            f.add_page(&page, &drop, marked, body, self.collect_furniture_margins, early.is_some());
        }
        if let Some(why) = early {
            self.report.degraded.push((pi, why));
            self.carry = stitch::Carry::default();
            let md = plain_lines(&page, &drop);
            let first = self.report.images.len();
            self.flush_joined_pages(out);
            out(if self.record_metadata { marked as usize } else { pi }, self.written(marked, first, md));
            return;
        }
        self.spent += n as u64;
        // placing pictures and drawings has a page budget of its own (so that markers do not
        // take the layout's), charged to the document's
        let mut placing = Budget::new(pyc::pmin(p.max_page_work, doc_left));
        let first_note = self.report.images.len();
        let (mut figures, notes) = if page.images.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            images::place(
                &mut page,
                &drop,
                body,
                p,
                number,
                &repeated_pictures,
                &self.seal,
                &mut placing,
                self.linker.style.scans,
            )
        };
        // a page scan's marker opens the page, before its (OCR) text
        let scan_marker = notes
            .iter()
            .find(|n| n.fate == images::Fate::PageScan)
            .map(|n| images::scan_marker(number, &n.id, &self.seal));
        self.report.images.extend(notes);
        // vector drawing, or filled boxes that may be bar charts (vector::bar_regions)
        if !page.graphics.is_empty() || page.rules.iter().any(|r| r.boxed) {
            let raster: Vec<(images::Figure, String)> = figures
                .iter()
                .map(|f| {
                    let marker = f.marker.replace(&self.seal, "");
                    let id = marker.trim_start_matches("![image](").trim_start_matches(images::SCHEME);
                    (f.clone(), id.trim_end_matches(')').to_string())
                })
                .collect();
            let (vector, notes, absorbed) =
                vector::place(&page, &drop, body, p, number, &raster, &self.seal, &mut placing);
            // pictures inside a vector figure are marked with it
            let mut gone = vec![false; figures.len()];
            for (k, id) in absorbed {
                gone[k] = true;
                let old = &raster[k].1;
                for n in &mut self.report.images[first_note..] {
                    if n.id == *old || n.group.as_deref() == Some(old.as_str()) {
                        n.fate = images::Fate::Grouped;
                        n.group = Some(id.clone());
                    }
                }
            }
            let mut k = 0;
            figures.retain(|_| {
                k += 1;
                !gone[k - 1]
            });
            figures.extend(vector);
            self.report.images.extend(notes);
        }
        if placing.used as f64 > placing.limit {
            self.report.images_budget_pages.push(pi);
        }
        self.spent += placing.used;
        let doc_left = doc_left - placing.used as f64;
        let mut budget = Budget::new(pyc::pmin(p.max_page_work, doc_left));
        let layout = match PageLayout::within(
            &page,
            &drop,
            body,
            &body_color,
            p,
            self.o.tables,
            &mut budget,
            &figures,
            &self.seal,
        ) {
            Some(mut layout) => {
                if let Some(table) = &mut self.headings {
                    layout.relevel(table, p, &mut budget);
                }
                if let Some(records) = &mut self.report.layout_records {
                    records.add_page(marked, &layout);
                }
                if self.o.markers {
                    self.carry = layout.stitch(&self.carry, page.height, p, &self.seal);
                }
                let mark_tables = self.o.markers || self.o.table_markers;
                if mark_tables || self.record_metadata {
                    layout.mark_tables(
                        &page,
                        &drop,
                        marked,
                        mark_tables.then_some(self.seal.as_str()),
                        &mut self.report.tables,
                        &mut self.report.tables_dropped,
                    );
                    if self.report.tables_dropped > 0 && self.report.first_dropped_table_page.is_none() {
                        self.report.first_dropped_table_page = Some(marked);
                    }
                }
                if p.scripts {
                    scripts::format_blocks(&mut layout.blocks, &page, p, self.join_tables.is_some());
                }
                Ok(layout)
            }
            None => {
                let why = if p.max_page_work <= doc_left { Degraded::PageWork } else { Degraded::DocWork };
                self.report.degraded.push((pi, why));
                self.carry = stitch::Carry::default();
                let mut md = plain_lines(&page, &drop);
                // the pictures between paragraphs follow the text, top to bottom, so that no
                // marker is lost; their notes say so
                figures.sort_by(|a, b| fcmp(a.y0, b.y0).then(fcmp(a.x0, b.x0)));
                for f in &figures {
                    if !md.is_empty() {
                        md.push_str("\n\n");
                    }
                    md.push_str(&f.marker);
                }
                for n in &mut self.report.images[first_note..] {
                    if matches!(n.fate, images::Fate::Block | images::Fate::Inline | images::Fate::PageScan) {
                        n.degraded = true;
                    }
                }
                Err(md)
            }
        };
        if self.report.images.len() > MAX_DOC_IMAGES {
            self.report.images_notes_dropped += self.report.images.len() - MAX_DOC_IMAGES;
            self.report.images.truncate(MAX_DOC_IMAGES);
        }
        let body = match (layout, &mut self.join_tables) {
            (Ok(layout), Some(joiner)) => {
                let notes = first_note..self.report.images.len();
                let pending = table_join::JoinPage {
                    index: pi,
                    number: marked,
                    width: page.width,
                    height: page.height,
                    layout,
                    notes,
                    scan_marker,
                };
                let ready = joiner.push(pending, &mut budget);
                self.emit_joined_pages(ready, out);
                None
            }
            (Ok(layout), None) => {
                Some(with_scan_marker(scan_marker, layout.markdown(self.o.tables, self.o.math, &self.seal)))
            }
            (Err(md), _) => {
                self.flush_joined_pages(out);
                Some(with_scan_marker(scan_marker, md))
            }
        };
        self.spent += budget.used;
        self.report.page_work_max = self.report.page_work_max.max(budget.used);
        if let Some(md) = body {
            out(if self.record_metadata { marked as usize } else { pi }, self.written(marked, first_note, md));
        }
    }
}

fn with_scan_marker(marker: Option<String>, md: String) -> String {
    match marker {
        Some(m) if md.is_empty() => m,
        Some(m) => format!("{m}\n\n{md}"),
        None => md,
    }
}
