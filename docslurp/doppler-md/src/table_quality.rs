//! How a table was found and how sure the layout is of its structure: a per-table method
//! (`ruled` or `whitespace`) and a confidence in [0, 1], so that a caller can send the tables it
//! doubts to another reader (a vision model, say). Written with `--markers` before each table
//! (`<!-- doppler:table method=ruled confidence=0.92 -->`) and listed in the report's `tables`.
//!
//! The confidence is the mean of four components, each in [0, 1]:
//!
//! - **grid support**: what the columns rest on. A ruled table: the share of its top and bottom
//!   edges drawn as rules, and the share of its inner column boundaries a vertical rule backs
//!   (half each); without vertical rules (booktabs) the column half is the gutter clearance below.
//!   A whitespace table: the gutter clearance, the share of (row, gutter) pairs no word crosses,
//!   scaled by the gutters' median width (full at a font size or more, half at none).
//! - **column alignment**: per column, the share of its cells (one per line) whose left edge,
//!   right edge or centre (whichever agrees best) lies within a quarter font size (and a point)
//!   of the column's median; the mean over columns, weighted by their cells.
//! - **fill ratio**: filled cells over rows times columns.
//! - **row consistency**: the share of rows (past the first, a header) whose filled cells number
//!   the median count, give or take one.
//!
//! Computed only with `--markers`. Work: the page's lines are sorted by baseline once; each
//! table visits the lines and words inside its box once (columns and gutters by binary search)
//! and, if ruled, the page's rules once. A table of more than [`MAX_WORDS`] words, or a page past
//! [`MAX_PAGE_WORDS`] words visited, gets no confidence (`None`), never a partial one.

use crate::model::{Line, Page, Rule};
use crate::pyc::{fcmp, median, pmax, pmin};
use crate::tables::Table;
use std::rc::Rc;

/// The most words a table may hold for its confidence to be computed.
pub const MAX_WORDS: usize = 100_000;
/// The most words the tables of one page may visit in all.
pub const MAX_PAGE_WORDS: usize = 1_000_000;

/// How a table was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// from drawn rules (a ruled grid, booktabs rules, or cell boxes)
    Ruled,
    /// from the gaps between the words (a borderless table)
    Whitespace,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Ruled => "ruled",
            Method::Whitespace => "whitespace",
        }
    }
}

/// The components of a table's confidence (see the module documentation).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quality {
    pub grid_support: f64,
    pub column_alignment: f64,
    pub fill_ratio: f64,
    pub row_consistency: f64,
}

impl Quality {
    /// The mean of the four components, in [0, 1].
    pub fn confidence(&self) -> f64 {
        let c = (self.grid_support + self.column_alignment + self.fill_ratio + self.row_consistency) / 4.0;
        if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// A table's entry in the report (`tables`): where it is, how it was found and how sure the
/// layout is of it.
#[derive(Clone, Debug, PartialEq)]
pub struct TableNote {
    /// the PDF page number
    pub page: u32,
    /// its position among the page's tables (0-based, in reading order)
    pub index: usize,
    pub method: Method,
    pub rows: usize,
    pub columns: usize,
    pub bbox: (f64, f64, f64, f64),
    /// `None` when the table was too large to judge (see [`MAX_WORDS`])
    pub quality: Option<Quality>,
}

/// Two decimals, as the marker and the report print a component.
pub fn fixed2(x: f64) -> String {
    format!("{:.2}", if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 })
}

/// The lines of a page sorted by baseline, for the tables' look-ups.
pub(crate) struct LineIndex<'a> {
    lines: Vec<&'a Rc<Line>>,
    visited: usize,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(page: &'a Page, drop: &[bool]) -> Self {
        let mut lines: Vec<&Rc<Line>> = page
            .lines
            .iter()
            .enumerate()
            .filter(|(i, l)| !drop.get(*i).copied().unwrap_or(false) && l.base().is_finite())
            .map(|(_, l)| l)
            .collect();
        lines.sort_by(|a, b| fcmp(a.base(), b.base()));
        LineIndex { lines, visited: 0 }
    }

    /// The lines whose centre lies in the box (1 point of slack), or `None` past the caps.
    fn within(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Vec<&'a Rc<Line>>> {
        // a line's baseline lies within its own height of its centre
        let lo = self.lines.partition_point(|l| l.base() < y0 - 1.0 - 2.0 * pmax(l.size(), 1.0));
        let hi = self.lines.partition_point(|l| l.base() <= y1 + 1.0 + pmax(l.size(), 1.0));
        let mut out = Vec::new();
        let mut words = 0usize;
        for l in &self.lines[lo..hi.max(lo)] {
            let (cx, cy) = ((l.x0 + l.x1) / 2.0, (l.y0 + l.y1) / 2.0);
            if cx >= x0 - 1.0 && cx <= x1 + 1.0 && cy >= y0 - 1.0 && cy <= y1 + 1.0 {
                words += l.words.len();
                out.push(*l);
            }
        }
        self.visited = self.visited.saturating_add(words + (hi.max(lo) - lo));
        (words <= MAX_WORDS && self.visited <= MAX_PAGE_WORDS).then_some(out)
    }
}

/// The column of x among ordered columns: the one holding it (1 point of slack), else the nearer
/// of its neighbours; a binary search.
fn column(cols: &[(f64, f64)], x: f64) -> usize {
    let k = cols.partition_point(|&(_, b)| b + 1.0 < x);
    if k >= cols.len() {
        return cols.len().saturating_sub(1);
    }
    if k == 0 || cols[k].0 - 1.0 <= x {
        return k;
    }
    let d = |i: usize| ((cols[i].0 + cols[i].1) / 2.0 - x).abs();
    if d(k - 1) <= d(k) { k - 1 } else { k }
}

/// The fill ratio and row consistency of a grid.
fn cells(table: &Table) -> (f64, f64) {
    let rows = &table.rows;
    let n = rows.first().map_or(0, |r| r.len());
    if rows.is_empty() || n == 0 {
        return (0.0, 0.0);
    }
    let filled: Vec<usize> = rows.iter().map(|r| r.iter().filter(|c| !c.trim().is_empty()).count()).collect();
    let fill = filled.iter().sum::<usize>() as f64 / (rows.len() * n) as f64;
    let body = if filled.len() > 2 { &filled[1..] } else { &filled[..] };
    let mid = median(body.iter().map(|&f| f as f64).collect());
    let consistent = body.iter().filter(|&&f| (f as f64 - mid).abs() <= 1.0).count() as f64 / body.len() as f64;
    (fill, consistent)
}

/// Column alignment and gutter clearance of the table's words, by its columns.
fn geometry(lines: &[&Rc<Line>], cols: &[(f64, f64)]) -> (f64, f64, f64) {
    let n = cols.len();
    // per column: (x0, x1) of each line's words in it
    let mut extents: Vec<Vec<(f64, f64)>> = vec![Vec::new(); n];
    let mut sizes = Vec::new();
    // gutters between neighbouring columns, and the lines with a word across each
    let gutters: Vec<(f64, f64)> = cols.windows(2).map(|w| (w[0].1, w[1].0)).filter(|&(a, b)| b > a).collect();
    let mut crossed = 0usize;
    for l in lines {
        sizes.push(l.size());
        let mut per: Vec<Option<(f64, f64)>> = vec![None; n];
        for w in &l.words {
            let k = column(cols, (w.x0 + w.x1) / 2.0);
            per[k] = Some(per[k].map_or((w.x0, w.x1), |(a, b)| (pmin(a, w.x0), pmax(b, w.x1))));
            // the gutters it crosses (ordered: from the first ending past its left edge)
            let from = gutters.partition_point(|&(_, b)| b - 0.5 <= w.x0);
            crossed += gutters[from..].iter().take_while(|&&(a, _)| a + 0.5 < w.x1).count();
        }
        for (k, e) in per.into_iter().enumerate() {
            if let Some(e) = e {
                extents[k].push(e);
            }
        }
    }
    let size = pmax(median(sizes), 1.0);
    let tol = 1.0 + 0.25 * size;
    let (mut aligned, mut total) = (0usize, 0usize);
    for e in &extents {
        if e.is_empty() {
            continue;
        }
        let edges: [Vec<f64>; 3] = [
            e.iter().map(|c| c.0).collect(),
            e.iter().map(|c| c.1).collect(),
            e.iter().map(|c| (c.0 + c.1) / 2.0).collect(),
        ];
        let best = edges
            .iter()
            .map(|xs| {
                let m = median(xs.clone());
                xs.iter().filter(|&&x| (x - m).abs() <= tol).count()
            })
            .max()
            .unwrap_or(0);
        aligned += best;
        total += e.len();
    }
    let alignment = if total == 0 { 0.0 } else { aligned as f64 / total as f64 };
    let pairs = lines.len() * gutters.len();
    let clearance = if pairs == 0 { 0.0 } else { 1.0 - pmin(1.0, crossed as f64 / pairs as f64) };
    let width = if gutters.is_empty() { 0.0 } else { median(gutters.iter().map(|g| g.1 - g.0).collect()) };
    let gutter = clearance * (0.5 + 0.5 * pmin(1.0, width / size));
    (alignment, gutter, size)
}

/// The share of a ruled table's top and bottom edges drawn as rules, and the share of its inner
/// column boundaries backed by vertical rules over half its height (`None` when no vertical
/// rule lies inside it).
fn rule_support(rules: &[Rule], cols: &[(f64, f64)], bbox: (f64, f64, f64, f64)) -> (f64, Option<f64>) {
    let (x0, y0, x1, y1) = bbox;
    let (w, h) = (x1 - x0, y1 - y0);
    let mut edges = [false; 2];
    // per inner boundary, the height of vertical rule over it
    let bounds: Vec<(f64, f64)> = cols.windows(2).map(|c| (pmin(c[0].1, c[1].0), pmax(c[0].1, c[1].0))).collect();
    let mut covered = vec![0.0f64; bounds.len()];
    let mut any_v = false;
    for r in rules {
        let (rw, rh) = (r.x1 - r.x0, r.y1 - r.y0);
        if !(rw.is_finite() && rh.is_finite()) {
            continue;
        }
        if rw >= rh {
            // a horizontal rule (or a box's top and bottom edges) across most of the width
            if pmin(r.x1, x1) - pmax(r.x0, x0) >= 0.8 * w {
                for (k, y) in [y0, y1].into_iter().enumerate() {
                    edges[k] |= (r.y0 - y).abs() <= 3.0 || (r.y1 - y).abs() <= 3.0;
                }
            }
        }
        if rh > rw && r.x0 > x0 + 2.0 && r.x1 < x1 - 2.0 && r.y1 > y0 && r.y0 < y1 {
            any_v = true;
            let x = (r.x0 + r.x1) / 2.0;
            // the boundaries are ordered: the ones within 2 points of x, by binary search
            let from = bounds.partition_point(|&(_, b)| b + 2.0 < x);
            for k in from..bounds.len() {
                if bounds[k].0 - 2.0 > x {
                    break;
                }
                covered[k] += pmin(r.y1, y1) - pmax(r.y0, y0);
            }
        }
    }
    let edge = edges.iter().filter(|&&e| e).count() as f64 / 2.0;
    let columns = (any_v && !bounds.is_empty())
        .then(|| covered.iter().filter(|&&c| c >= 0.5 * h).count() as f64 / bounds.len() as f64);
    (edge, columns)
}

/// The quality of one placed table, or `None` past the caps or for a table with no columns.
pub(crate) fn assess(
    page: &Page,
    index: &mut LineIndex,
    table: &Table,
    ruled: bool,
    bbox: (f64, f64, f64, f64),
) -> Option<Quality> {
    let cols = &table.cols;
    // (ordered columns only, as every table finder makes them)
    let ordered = cols.iter().all(|&(a, b)| a.is_finite() && b.is_finite() && a <= b)
        && cols.windows(2).all(|w| w[0].1 <= w[1].0);
    if cols.is_empty() || table.rows.is_empty() || cols.len() > 4096 || !ordered {
        return None;
    }
    let (x0, y0, x1, y1) = bbox;
    let lines = index.within(x0, y0, x1, y1)?;
    // the rules are visited once per ruled table
    if ruled {
        index.visited = index.visited.saturating_add(page.rules.len());
        if index.visited > MAX_PAGE_WORDS {
            return None;
        }
    }
    let (fill_ratio, row_consistency) = cells(table);
    let (column_alignment, gutter, _) = geometry(&lines, cols);
    let grid_support = if ruled {
        let (edge, columns) = rule_support(&page.rules, cols, bbox);
        0.5 * edge + 0.5 * columns.unwrap_or(gutter)
    } else {
        gutter
    };
    Some(Quality { grid_support, column_alignment, fill_ratio, row_consistency })
}
