//! The lines a conversion removed as running headers, footers and page numbers
//! (`pdftomarkdown --furniture-out FILE`), plus opt-in geometrically separated outer-margin lines
//! (`--furniture-margins`, `"type":"margin"`) kept in the Markdown, for callers that want either
//! as context or for downstream page-furniture splitting. The Markdown does not change.
//!
//! JSON Lines, schema [`SCHEMA`], ASCII only (escaped as the page facts are):
//!
//! ```text
//! {"type":"header","schema":"doppler-furniture/1"}
//! {"type":"line","page":3,"edge":"top","text":"ACME Corp. Form 10-K 2025"}
//! {"type":"margin","page":1,"edge":"top","y0":0.0410,"y1":0.0560,"sizeRatio":0.8500,"gapRatio":2.1400,"ruleSep":false,"text":"Annual Report 2025"}
//! {"type":"end","lines":1,"truncated":false,"margins":1,"marginsTruncated":false}
//! ```
//!
//! When no `"margin"` records are emitted and `margins_truncated` is false (always the case
//! without `--furniture-margins`), the `"end"` line omits `"margins"` and `"marginsTruncated"`
//! for wire compatibility.
//!
//! The text is the document's and untrusted.

use crate::model::Page;

/// The file's schema (its header line).
pub const SCHEMA: &str = "doppler-furniture/1";
/// The most lines kept from one page (separately for removed `lines` and outer `margins`).
pub const MAX_PAGE_LINES: usize = 8;
/// The most characters kept of one removed line (cut on a character boundary).
pub const MAX_LINE_CHARS: usize = 512;
/// The most characters kept of one outer-margin line (cut on a character boundary):
/// keeps every worst-case ASCII-escaped `"margin"` record under 3,200 bytes.
pub const MAX_MARGIN_TEXT_CHARS: usize = 200;
/// The most lines kept from one document (separately for removed `lines` and outer `margins`).
pub const MAX_DOC_LINES: usize = 20_000;
/// Serialized byte ceiling applied to `to_jsonl()` when emitting `"margin"` records;
/// removed `"line"` records are always written first.
pub const MAX_JSONL_BYTES: usize = 12 * 1024 * 1024;
/// Maximum lines on a page scanned for outer-margin metadata (bounded O(n log n) work).
pub const MAX_MARGIN_SCAN_LINES: usize = 2_000;
/// Maximum rules on a page scanned for horizontal margin separators.
pub const MAX_MARGIN_SCAN_RULES: usize = 512;
/// Outer top/bottom fraction of page height eligible for margin metadata.
pub const MARGIN_MAX_BAND: f64 = 0.13;
/// Maximum visual rows peeled from either the top or bottom edge.
pub const MARGIN_MAX_ROWS: usize = 4;
/// Maximum line font size divided by document body font size for a margin line.
pub const MARGIN_MAX_SIZE_RATIO: f64 = 1.25;
/// Minimum vertical gap (as a multiple of body line step) when no horizontal rule separates the cluster.
pub const MARGIN_MIN_GAP_RATIO: f64 = 1.0;
/// Minimum total visual rows of kept text on a page before outer-margin clusters are emitted.
pub const MARGIN_MIN_ROWS: usize = 4;
/// Minimum visible width of a horizontal rule (as a fraction of page width) to count as a margin separator.
const MARGIN_MIN_RULE_WIDTH_FRAC: f64 = 0.50;

/// Which margin a removed or outer-margin line was in: the upper or the lower half of its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
}

impl Edge {
    pub fn as_str(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }
}

/// One removed line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FurnitureLine {
    /// the PDF page number, as `--page-markers` prints it
    pub page: u32,
    pub edge: Edge,
    /// the line's text, at most [`MAX_LINE_CHARS`] characters
    pub text: String,
}

/// One kept line in the outer top or bottom margin of a page, with its normalized vertical
/// geometry relative to the page body.
#[derive(Clone, Debug, PartialEq)]
pub struct MarginLine {
    /// the PDF page number, as `--page-markers` prints it
    pub page: u32,
    pub edge: Edge,
    /// normalized top edge (`0.0..=1.0`, top-down)
    pub y0: f64,
    /// normalized bottom edge (`0.0..=1.0`, top-down)
    pub y1: f64,
    /// line font size divided by the document's body font size (`0.0001..=10.0`)
    pub size_ratio: f64,
    /// vertical gap between this edge's margin cluster and the adjacent body row,
    /// divided by the page's typical body line step (`0.0..=99.9999`)
    pub gap_ratio: f64,
    /// whether a horizontal vector rule separates this edge's cluster from the body
    pub rule_sep: bool,
    /// the line's text, at most [`MAX_MARGIN_TEXT_CHARS`] characters
    pub text: String,
}

/// The removed lines and opt-in outer-margin metadata of the pages written, in the order they were written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FurnitureLines {
    pub lines: Vec<FurnitureLine>,
    /// a cap ([`MAX_PAGE_LINES`], [`MAX_LINE_CHARS`] or [`MAX_DOC_LINES`]) left something out of [`Self::lines`]
    pub truncated: bool,
    /// kept lines in the outer top/bottom margins separated from the body by a gap or rule
    pub margins: Vec<MarginLine>,
    /// a cap ([`MAX_PAGE_LINES`], [`MAX_MARGIN_TEXT_CHARS`], [`MAX_DOC_LINES`], [`MAX_MARGIN_SCAN_LINES`],
    /// [`MAX_MARGIN_SCAN_RULES`], [`MAX_JSONL_BYTES`] or page degradation) left margin coverage incomplete
    pub margins_truncated: bool,
}

struct VisualRow {
    y0: f64,
    y1: f64,
    max_size: f64,
    indices: Vec<usize>,
}

fn clamp_finite(v: f64, lo: f64, hi: f64) -> f64 {
    let c = if v.is_nan() {
        lo
    } else if v.is_infinite() {
        if v.is_sign_positive() { hi } else { lo }
    } else {
        v.clamp(lo, hi)
    };
    // Normalize -0.0 to +0.0 so JSON never prints "-0.0000".
    if c == 0.0 { 0.0 } else { c }
}

/// Clamped, finite, non-negative-zero geometry values `(y0, y1, size_ratio, gap_ratio)` for serialization.
pub fn clamp_margin_fields(m: &MarginLine) -> (f64, f64, f64, f64) {
    let y0 = clamp_finite(m.y0, 0.0, 1.0);
    let y1 = clamp_finite(m.y1, y0, 1.0);
    let size_ratio = clamp_finite(m.size_ratio, 0.0001, 10.0);
    let gap_ratio = clamp_finite(m.gap_ratio, 0.0, 99.9999);
    (y0, y1, size_ratio, gap_ratio)
}

fn truncate_text<'a>(text: &'a str, max_chars: usize, truncated: &mut bool) -> &'a str {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => {
            *truncated = true;
            &text[..cut]
        }
        None => text,
    }
}

impl FurnitureLines {
    /// Adds the lines of `page` that `drop` marks, plus geometrically separated outer-margin lines
    /// when `scan_margins` is true, for the page numbered `number`.
    pub(crate) fn add_page(
        &mut self,
        page: &Page,
        drop: &[bool],
        number: u32,
        body_size: f64,
        scan_margins: bool,
        degraded: bool,
    ) {
        let mut on_page = 0;
        for (line, _) in page.lines.iter().zip(drop).filter(|(_, d)| **d) {
            let text = line.text();
            if text.trim().is_empty() {
                continue;
            }
            if on_page >= MAX_PAGE_LINES || self.lines.len() >= MAX_DOC_LINES {
                self.truncated = true;
                break;
            }
            on_page += 1;
            let text = truncate_text(text, MAX_LINE_CHARS, &mut self.truncated);
            let edge = if line.base() < page.height / 2.0 { Edge::Top } else { Edge::Bottom };
            self.lines.push(FurnitureLine { page: number, edge, text: text.to_string() });
        }

        if scan_margins {
            self.add_margin_lines(page, drop, number, body_size, degraded);
        }
    }

    fn add_margin_lines(&mut self, page: &Page, drop: &[bool], number: u32, body_size: f64, degraded: bool) {
        if self.margins.len() >= MAX_DOC_LINES {
            self.margins_truncated = true;
            return;
        }
        if degraded || page.lines.len() > MAX_MARGIN_SCAN_LINES {
            self.margins_truncated = true;
            return;
        }
        if !page.height.is_finite() || page.height <= 1.0 || !page.width.is_finite() || page.width <= 1.0 {
            return;
        }
        let body = if body_size.is_finite() && body_size >= 0.5 { body_size } else { 10.0 };

        // Collect kept, horizontal, visible, non-empty lines with ordered finite boxes.
        // Geometry and rotation are checked before line.text() so invalid lines avoid text allocation.
        let mut kept: Vec<usize> = Vec::new();
        for (i, line) in page.lines.iter().enumerate() {
            if drop.get(i).copied().unwrap_or(false) {
                continue;
            }
            if line.words.is_empty() || line.words.iter().any(|w| w.rot != 0) {
                continue;
            }
            if !line.y0.is_finite()
                || !line.y1.is_finite()
                || !line.x0.is_finite()
                || !line.x1.is_finite()
                || line.x1 <= line.x0
                || line.y1 <= line.y0
            {
                continue;
            }
            // Reject entirely off-page lines and lines whose vertical center lies outside the page.
            if line.x1 <= 0.0 || line.x0 >= page.width || line.y1 <= 0.0 || line.y0 >= page.height {
                continue;
            }
            let mid_y = 0.5 * (line.y0 + line.y1);
            if mid_y < 0.0 || mid_y > page.height {
                continue;
            }
            let sz = line.size();
            if !sz.is_finite() || sz <= 0.1 {
                continue;
            }
            if line.text().trim().is_empty() {
                continue;
            }
            kept.push(i);
        }
        if kept.len() < MARGIN_MIN_ROWS {
            return;
        }

        kept.sort_by(|&a, &b| {
            let la = &page.lines[a];
            let lb = &page.lines[b];
            la.y0.total_cmp(&lb.y0).then_with(|| la.x0.total_cmp(&lb.x0))
        });

        // Group lines sharing a visual baseline row (within 0.5 * body_size).
        let row_tol = 0.5 * body;
        let mut rows: Vec<VisualRow> = Vec::new();
        for i in kept {
            let line = &page.lines[i];
            let sz = line.size();
            if let Some(last) = rows.last_mut()
                && (line.y0 - last.y0).abs() <= row_tol
            {
                last.y0 = last.y0.min(line.y0);
                last.y1 = last.y1.max(line.y1);
                last.max_size = last.max_size.max(sz);
                last.indices.push(i);
            } else {
                rows.push(VisualRow { y0: line.y0, y1: line.y1, max_size: sz, indices: vec![i] });
            }
        }
        if rows.len() < MARGIN_MIN_ROWS {
            return;
        }
        for r in &mut rows {
            r.indices.sort_by(|&a, &b| page.lines[a].x0.total_cmp(&page.lines[b].x0));
        }

        // Typical vertical line-to-line step in the page body.
        let mut steps: Vec<f64> = rows
            .windows(2)
            .map(|w| w[1].y0 - w[0].y0)
            .filter(|&d| d.is_finite() && d >= 0.5 * body && d <= 3.5 * body)
            .collect();
        let body_lead = if steps.is_empty() {
            1.25 * body
        } else {
            steps.sort_by(|a, b| a.total_cmp(b));
            steps[steps.len() / 2].max(0.8 * body)
        };

        // Wide visible horizontal rules (not filled boxes) that can separate running furniture from body.
        let mut h_rules: Vec<f64> = Vec::new();
        if page.rules.len() > MAX_MARGIN_SCAN_RULES {
            self.margins_truncated = true;
        } else {
            let min_w = MARGIN_MIN_RULE_WIDTH_FRAC * page.width;
            for r in &page.rules {
                if r.boxed {
                    continue;
                }
                if !r.x0.is_finite() || !r.x1.is_finite() || !r.y0.is_finite() || !r.y1.is_finite() {
                    continue;
                }
                if r.x1 <= r.x0 || r.y1 < r.y0 || (r.y1 - r.y0) > 4.0 {
                    continue;
                }
                let ry = 0.5 * (r.y0 + r.y1);
                if ry <= 0.0 || ry >= page.height {
                    continue;
                }
                let clipped_w = r.x1.min(page.width) - r.x0.max(0.0);
                if clipped_w >= min_w {
                    h_rules.push(ry);
                }
            }
        }
        // Reject overlapping/reversed intervals rather than sorting endpoints.
        let has_rule_between = |lo: f64, hi: f64| -> bool {
            if hi < lo - 2.0 {
                return false;
            }
            let a = lo - 2.0;
            let b = hi + 2.0;
            h_rules.iter().any(|&ry| ry >= a && ry <= b)
        };

        // Peel top outer-margin cluster: stop at the first gap/rule boundary so body subtitles
        // below a separated header are never swallowed.
        let mut top_cluster: Option<(usize, f64, bool)> = None;
        let max_top = MARGIN_MAX_ROWS.min(rows.len() - 2);
        for k in 1..=max_top {
            let r = &rows[k - 1];
            if r.y1 / page.height > MARGIN_MAX_BAND || r.max_size / body > MARGIN_MAX_SIZE_RATIO {
                break;
            }
            let next = &rows[k];
            let raw_gap = (next.y0 - r.y1).max(0.0);
            let gap_ratio = clamp_finite(raw_gap / body_lead, 0.0, 99.9999);
            let rule_sep = has_rule_between(r.y1, next.y0);
            if gap_ratio >= MARGIN_MIN_GAP_RATIO || rule_sep {
                top_cluster = Some((k, gap_ratio, rule_sep));
                break;
            }
        }

        // Peel bottom outer-margin cluster symmetrically without overlapping the top cluster.
        let top_end = top_cluster.map_or(0, |(k, _, _)| k);
        let mut bottom_cluster: Option<(usize, f64, bool)> = None;
        if rows.len() - top_end >= 3 {
            let max_bot = MARGIN_MAX_ROWS.min(rows.len() - top_end - 2);
            for k in 1..=max_bot {
                let idx = rows.len() - k;
                let r = &rows[idx];
                if 1.0 - (r.y0 / page.height) > MARGIN_MAX_BAND || r.max_size / body > MARGIN_MAX_SIZE_RATIO {
                    break;
                }
                let prev = &rows[idx - 1];
                let raw_gap = (r.y0 - prev.y1).max(0.0);
                let gap_ratio = clamp_finite(raw_gap / body_lead, 0.0, 99.9999);
                let rule_sep = has_rule_between(prev.y1, r.y0);
                if gap_ratio >= MARGIN_MIN_GAP_RATIO || rule_sep {
                    bottom_cluster = Some((k, gap_ratio, rule_sep));
                    break;
                }
            }
        }

        let mut on_page = 0usize;
        let mut emit_rows = |slice: &[VisualRow], edge: Edge, gap_ratio: f64, rule_sep: bool| {
            for row in slice {
                for &li in &row.indices {
                    let line = &page.lines[li];
                    let text = line.text();
                    if text.trim().is_empty() {
                        continue;
                    }
                    if on_page >= MAX_PAGE_LINES || self.margins.len() >= MAX_DOC_LINES {
                        self.margins_truncated = true;
                        return;
                    }
                    on_page += 1;
                    let text = truncate_text(text, MAX_MARGIN_TEXT_CHARS, &mut self.margins_truncated);
                    let y0 = clamp_finite(line.y0 / page.height, 0.0, 1.0);
                    let y1 = clamp_finite(line.y1 / page.height, y0, 1.0);
                    let size_ratio = clamp_finite(line.size() / body, 0.0001, 10.0);
                    self.margins.push(MarginLine {
                        page: number,
                        edge,
                        y0,
                        y1,
                        size_ratio,
                        gap_ratio,
                        rule_sep,
                        text: text.to_string(),
                    });
                }
            }
        };

        if let Some((k, gap_ratio, rule_sep)) = top_cluster {
            emit_rows(&rows[..k], Edge::Top, gap_ratio, rule_sep);
        }
        if let Some((k, gap_ratio, rule_sep)) = bottom_cluster {
            let start = rows.len() - k;
            emit_rows(&rows[start..], Edge::Bottom, gap_ratio, rule_sep);
        }
    }

    /// The file's contents: a header line, a line per removed line, opt-in margin lines
    /// bounded by [`MAX_JSONL_BYTES`] (removed lines take priority), and an end line.
    pub fn to_jsonl(&self) -> String {
        let mut s = format!("{{\"type\":\"header\",\"schema\":\"{SCHEMA}\"}}\n");
        for l in &self.lines {
            s.push_str(&format!("{{\"type\":\"line\",\"page\":{},\"edge\":\"{}\",\"text\":", l.page, l.edge.as_str()));
            json_ascii(&l.text, &mut s);
            s.push_str("}\n");
        }
        let mut margins_written = 0usize;
        let mut margins_truncated = self.margins_truncated;
        if !self.margins.is_empty() {
            // Reserve worst-case bytes for the closing end line so total length stays <= MAX_JSONL_BYTES.
            const MAX_END_BYTES: usize = 128;
            let mut rec = String::new();
            for m in &self.margins {
                let (y0, y1, size_ratio, gap_ratio) = clamp_margin_fields(m);
                rec.clear();
                rec.push_str(&format!(
                    "{{\"type\":\"margin\",\"page\":{},\"edge\":\"{}\",\"y0\":{y0:.4},\"y1\":{y1:.4},\"sizeRatio\":{size_ratio:.4},\"gapRatio\":{gap_ratio:.4},\"ruleSep\":{},\"text\":",
                    m.page,
                    m.edge.as_str(),
                    m.rule_sep
                ));
                json_ascii(&m.text, &mut rec);
                rec.push_str("}\n");
                if s.len().saturating_add(rec.len()).saturating_add(MAX_END_BYTES) > MAX_JSONL_BYTES {
                    margins_truncated = true;
                    break;
                }
                s.push_str(&rec);
                margins_written += 1;
            }
        }
        if margins_written == 0 && !margins_truncated {
            s.push_str(&format!(
                "{{\"type\":\"end\",\"lines\":{},\"truncated\":{}}}\n",
                self.lines.len(),
                self.truncated
            ));
        } else {
            s.push_str(&format!(
                "{{\"type\":\"end\",\"lines\":{},\"truncated\":{},\"margins\":{},\"marginsTruncated\":{}}}\n",
                self.lines.len(),
                self.truncated,
                margins_written,
                margins_truncated
            ));
        }
        s
    }
}

/// `t` as a JSON string of ASCII only, as the page facts write strings: printable ASCII but
/// `"`, `\`, `<`, `>` and `&` as itself, everything else as `\uXXXX` (lower-case hex; a
/// surrogate pair above U+FFFF).
pub fn json_ascii(t: &str, out: &mut String) {
    out.push('"');
    for c in t.chars() {
        let u = c as u32;
        if (0x20..0x7f).contains(&u) && !matches!(c, '"' | '\\' | '<' | '>' | '&') {
            out.push(c);
        } else if u >= 0x10000 {
            let v = u - 0x10000;
            out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xd800 + (v >> 10), 0xdc00 + (v & 0x3ff)));
        } else {
            out.push_str(&format!("\\u{u:04x}"));
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(t: &str) -> String {
        let mut s = String::new();
        json_ascii(t, &mut s);
        s
    }

    #[test]
    fn escapes_to_ascii() {
        assert_eq!(esc("Plain text 1/2"), "\"Plain text 1/2\"");
        assert_eq!(esc("a\"b\\c<d>&e"), "\"a\\u0022b\\u005cc\\u003cd\\u003e\\u0026e\"");
        assert_eq!(esc("tab\there\n\u{7f}"), "\"tab\\u0009here\\u000a\\u007f\"");
        assert_eq!(esc("Société — 日本"), "\"Soci\\u00e9t\\u00e9 \\u2014 \\u65e5\\u672c\"");
        assert_eq!(esc("𝔸"), "\"\\ud835\\udd38\"");
        assert!(esc("Société\u{1F600}\u{0}").is_ascii());
    }

    #[test]
    fn empty_file() {
        assert_eq!(
            FurnitureLines::default().to_jsonl(),
            "{\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}\n{\"type\":\"end\",\"lines\":0,\"truncated\":false}\n"
        );
    }

    #[test]
    fn margin_jsonl_is_ascii_normalizes_neg_zero_and_clamps_non_finite() {
        let mut f = FurnitureLines::default();
        f.margins.push(MarginLine {
            page: 1,
            edge: Edge::Top,
            y0: -0.0,
            y1: f64::INFINITY,
            size_ratio: f64::NEG_INFINITY,
            gap_ratio: f64::INFINITY,
            rule_sep: true,
            text: "Société <header>".into(),
        });
        let jsonl = f.to_jsonl();
        assert!(jsonl.is_ascii());
        assert!(!jsonl.contains("-0.0000"), "{jsonl}");
        assert_eq!(
            jsonl,
            "{\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}\n\
             {\"type\":\"margin\",\"page\":1,\"edge\":\"top\",\"y0\":0.0000,\"y1\":1.0000,\"sizeRatio\":0.0001,\"gapRatio\":99.9999,\"ruleSep\":true,\"text\":\"Soci\\u00e9t\\u00e9 \\u003cheader\\u003e\"}\n\
             {\"type\":\"end\",\"lines\":0,\"truncated\":false,\"margins\":1,\"marginsTruncated\":false}\n"
        );
    }

    #[test]
    fn margin_jsonl_enforces_byte_ceiling_and_prioritizes_lines() {
        let mut f = FurnitureLines::default();
        f.lines.push(FurnitureLine { page: 1, edge: Edge::Top, text: "Kept removed header".into() });
        // 200 supplementary chars escape to 2400 bytes each; ~6000 records would exceed 12 MiB.
        let heavy: String = "\u{1d538}".repeat(MAX_MARGIN_TEXT_CHARS);
        for p in 1..=6000u32 {
            f.margins.push(MarginLine {
                page: p,
                edge: Edge::Top,
                y0: 0.04,
                y1: 0.06,
                size_ratio: 0.9,
                gap_ratio: 2.0,
                rule_sep: false,
                text: heavy.clone(),
            });
        }
        let jsonl = f.to_jsonl();
        assert!(jsonl.len() <= MAX_JSONL_BYTES, "len={}", jsonl.len());
        assert!(jsonl.contains("\"type\":\"line\",\"page\":1,\"edge\":\"top\",\"text\":\"Kept removed header\""));
        assert!(jsonl.contains("\"marginsTruncated\":true"));
    }
}
