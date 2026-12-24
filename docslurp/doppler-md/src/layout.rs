//! Region-first reading order (bands and column gutters).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::model::Line;
use crate::params::Params;
use crate::pyc::{fcmp, median, pmax, pmin, strip};
use crate::tables::{bullet, numbered};

/// A positioned page line or table payload. The default payload preserves the standalone
/// geometry helpers; page layout carries the table itself instead of a second index space.
#[derive(Clone, Copy, Debug)]
pub struct Elem<T = usize> {
    pub line: Option<usize>,
    pub table: T,
    pub x0: f64,
    pub x1: f64,
    pub y0: f64,
    pub y1: f64,
}

/// Python caps region recursion here.
pub const MAX_DEPTH: usize = 6;

fn sort_yx<T>(es: &mut [Elem<T>]) {
    es.sort_by(|a, b| fcmp(a.y0, b.y0).then(fcmp(a.x0, b.x0)));
}

/// x intervals no element crosses, at least column_gutter x body wide, with text on both sides.
pub fn gutters_of<T>(elements: &[Elem<T>], body: f64, p: &Params) -> Vec<(f64, f64)> {
    if elements.len() < 2 {
        return Vec::new();
    }
    let mut spans: Vec<(f64, f64)> = elements.iter().map(|e| (e.x0, e.x1)).collect();
    spans.sort_by(|a, b| fcmp(a.0, b.0).then(fcmp(a.1, b.1)));
    let mut out = Vec::new();
    let mut reach = spans[0].1;
    for &(x0, x1) in &spans[1..] {
        if x0 - reach >= p.column_gutter * body {
            out.push((reach, x0));
        }
        reach = pmax(reach, x1);
    }
    out
}

/// Whether two bands sit side by side, at least `gap` apart horizontally (either order).
fn side_by_side<T>(a: &[Elem<T>], b: &[Elem<T>], gap: f64) -> bool {
    let extent = |band: &[Elem<T>]| {
        band.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(x0, x1), e| (pmin(x0, e.x0), pmax(x1, e.x1)))
    };
    let ((a0, a1), (b0, b1)) = (extent(a), extent(b));
    !a.is_empty() && !b.is_empty() && (b0 - a1 >= gap || a0 - b1 >= gap)
}

/// Split elements at y positions no element overlaps (boxes shrunk by 20% to ignore ascender overlap).
pub fn bands<T: Clone>(elements: &[Elem<T>]) -> Vec<Vec<Elem<T>>> {
    let mut es = elements.to_vec();
    sort_yx(&mut es);
    let mut out: Vec<Vec<Elem<T>>> = Vec::new();
    let mut reach = 0.0;
    for e in es {
        let h = 0.2 * (e.y1 - e.y0);
        match out.last_mut() {
            Some(last) if e.y0 + h < reach => {
                reach = pmax(reach, e.y1 - h);
                last.push(e);
            }
            _ => {
                reach = e.y1 - h;
                out.push(vec![e]);
            }
        }
    }
    out
}

/// Narrow columns can share a baseline grid even though their paragraphs start
/// independently. Look for sustained multiword blocks on both sides, with
/// different vertical boundaries. A table of wrapped cells tends to start its
/// blocks together, even when one cell has many more lines than its neighbour.
fn independent_columns(left: &[&Line], right: &[&Line], p: &Params) -> bool {
    if left.len() < 12 || right.len() < 12 {
        return false;
    }
    fn starts<'a>(side: &[&'a Line]) -> Option<Vec<&'a Line>> {
        // Most gutters on a page of short cells stop here, before anything is hashed.
        if side.iter().filter(|l| l.words.len() >= 2).count() * 2 < side.len() {
            return None;
        }
        let mut blocks = HashMap::new();
        let mut numeric = 0;
        for &line in side {
            // Bound the scan per line even when the same gutter is tested repeatedly.
            numeric += usize::from(line.text().bytes().take(64).any(|c| c.is_ascii_digit()));
            let entry = blocks.entry(line.block).or_insert((line, 0usize));
            if line.y0 < entry.0.y0 {
                entry.0 = line;
            }
            entry.1 += usize::from(line.words.len() >= 2);
        }
        // Preserve the table interpretation for columns dominated by figures.
        if numeric * 3 >= side.len() * 2 {
            return None;
        }
        let mut covered = 0;
        let mut starts = Vec::new();
        for (first, count) in blocks.into_values() {
            if count >= 3 {
                covered += count;
                starts.push(first);
            }
        }
        (covered * 2 >= side.len()).then_some(starts)
    }
    let (Some(a), Some(b)) = (starts(left), starts(right)) else {
        return false;
    };
    let (ab, ba) = (aligned_count(&a, &b, p), aligned_count(&b, &a, p));
    if ab * 2 >= b.len() && ba * 2 >= a.len() {
        return false;
    }
    // Differing starts alone also describe a table whose heading row or blank cell sits in
    // one column only (labels beside values). Ask for a second sign that each side is its
    // own text: lines that continue a sentence on both sides, or at least two paragraphs
    // on each side that start where the other side has none.
    let wraps = |side: &[&Line]| {
        let lower = side
            .iter()
            .filter(|l| l.text().chars().take(64).find(|c| c.is_alphabetic()).is_some_and(char::is_lowercase))
            .count();
        lower * 16 >= side.len()
    };
    if (wraps(left) && wraps(right)) || (a.len() >= ba + 2 && b.len() >= ab + 2) {
        return true;
    }
    // Columns of one page grid repeat at one pitch: the wider side is a whole number of
    // the narrower side's columns. Labels beside their values rarely are.
    let span = |side: &[&Line]| {
        side.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), l| (pmin(lo, l.x0), pmax(hi, l.x1)))
    };
    let ((l0, l1), (r0, r1)) = (span(left), span(right));
    let gap = pmax(r0 - l1, 0.0);
    let (narrow, wide) = (pmin(l1 - l0, r1 - r0) + gap, pmax(l1 - l0, r1 - r0) + gap);
    if narrow <= 0.0 {
        return false;
    }
    let ratio = wide / narrow;
    ratio < 6.5 && (ratio - ratio.round()).abs() <= 0.1
}

/// A gutter inside a table (short cells sharing baselines) or after a column of list markers.
pub fn table_like<T>(left: &[Elem<T>], right: &[Elem<T>], lines: &[Rc<Line>], p: &Params) -> bool {
    let left: Vec<&Line> = left.iter().filter_map(|e| e.line.map(|i| &*lines[i])).collect();
    let right: Vec<&Line> = right.iter().filter_map(|e| e.line.map(|i| &*lines[i])).collect();
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left.iter().all(|l| {
        let t = strip(l.text());
        numbered(t) || bullet(t)
    }) {
        return true;
    }
    let words = |ls: &[&Line]| median(ls.iter().map(|l| l.words.len() as f64).collect());
    if words(&left) > p.table_cell_words && words(&right) > p.table_cell_words {
        return false;
    }
    if independent_columns(&left, &right, p) {
        return false;
    }
    let aligned = aligned_count(&left, &right, p);
    if aligned as f64 >= p.table_align * right.len() as f64 {
        return true;
    }
    // short cells on the right that wrap: a line under a line of its cell (same left edge,
    // at most a line pitch and a half below) continues that cell's row
    if words(&right) <= p.table_cell_words && right.len() <= 400 {
        let mut bases: Vec<f64> = left.iter().map(|l| l.base()).collect();
        bases.sort_by(|a, b| fcmp(*a, *b));
        let mut rs: Vec<&Line> = right.clone();
        rs.sort_by(|a, b| fcmp(a.base(), b.base()));
        let mut row = vec![false; rs.len()];
        for i in 0..rs.len() {
            let l = rs[i];
            let tol = p.row_tol * pmax(l.size(), 1.0);
            // a continuation is alone on its baseline among the right lines (a row of several
            // cells there is a row of its own, not a wrapped line)
            let alone = || !rs.iter().enumerate().any(|(k, o)| k != i && (o.base() - l.base()).abs() <= tol);
            row[i] = near_any(&bases, l.base(), tol)
                || alone()
                    && (0..i).rev().take(32).any(|j| {
                        let o = rs[j];
                        row[j]
                            && (o.x0 - l.x0).abs() <= 1.0
                            && l.base() - o.base() > tol
                            && l.base() - o.base() <= 1.6 * pmax(l.size(), 1.0)
                    });
        }
        let n = row.iter().filter(|&&r| r).count();
        if aligned >= 2 && n as f64 >= p.table_align * rs.len() as f64 {
            return true;
        }
    }
    // a sparse first column (row labels that span several rows, such as a region beside its
    // cities): every label shares a baseline with a row on the right, both sides are short
    // cells, and the right side is itself rows of several cells (not prose or margin notes
    // beside a column of labels)
    left.len() >= 2
        && right.len() <= 400
        && words(&left) <= p.table_cell_words
        && words(&right) <= p.table_cell_words
        && aligned_count(&right, &left, p) == left.len()
        && {
            let shared = right
                .iter()
                .enumerate()
                .filter(|&(i, l)| {
                    l.x1 - l.x0 > 1.0
                        && (crate::tables::segment_count(l, p) >= 2
                            || right.iter().enumerate().any(|(j, o)| {
                                i != j
                                    && o.x1 - o.x0 > 1.0
                                    && (o.base() - l.base()).abs() <= p.row_tol * pmax(l.size(), 1.0)
                                    && (o.x0 >= l.x1 || o.x1 <= l.x0)
                            }))
                })
                .count();
            2 * shared >= right.len()
        }
}

/// Right-side lines sharing a baseline (within `row_tol`) with a left-side line.
fn aligned_count(left: &[&Line], right: &[&Line], p: &Params) -> usize {
    let mut bases: Vec<f64> = left.iter().map(|l| l.base()).collect();
    bases.sort_by(|a, b| fcmp(*a, *b));
    // right-side baselines in ascending order too, so the neighbour search is one merge pass
    let mut queries: Vec<(f64, f64)> = right.iter().map(|l| (l.base(), p.row_tol * pmax(l.size(), 1.0))).collect();
    queries.sort_by(|a, b| fcmp(a.0, b.0));
    let nan = bases.first().is_some_and(|b| b.is_nan()) || bases.last().is_some_and(|b| b.is_nan());
    let mut k = 0;
    let mut aligned = 0usize;
    for (x, tol) in queries {
        if nan || !x.is_finite() {
            aligned += near_any(&bases, x, tol) as usize;
            continue;
        }
        // k = bases.partition_point(|&b| b < x), monotone in x
        while k < bases.len() && bases[k] < x {
            k += 1;
        }
        let hit = bases.get(k).is_some_and(|&b| (x - b).abs() <= tol) || (k > 0 && (x - bases[k - 1]).abs() <= tol);
        aligned += hit as usize;
    }
    aligned
}

/// A gutter inside a borderless table whose rows wrap (`wrapped_rows`): [`table_like`]'s test
/// with the right side's wrapped lines left out, since only a row's first line shares a
/// baseline across the gutter. The lines on both sides must fold into rows
/// ([`crate::tables::fold_wraps`]), the rows that have wrapped lines a median of three cells or
/// more (two columns of short labels beside paragraphs read as a page layout, not a table), and
/// the sides must not both be prose (`table_cell_words`). `None` once the budget runs out.
pub fn wrapped_table_like<T>(
    left: &[Elem<T>],
    right: &[Elem<T>],
    lines: &[Rc<Line>],
    p: &Params,
    budget: &mut Budget,
) -> Option<bool> {
    let left_ids: Vec<usize> = left.iter().filter_map(|e| e.line).collect();
    let right_ids: Vec<usize> = right.iter().filter_map(|e| e.line).collect();
    if left_ids.is_empty() || right_ids.is_empty() {
        return Some(false);
    }
    let words = |ids: &[usize]| median(ids.iter().map(|&i| lines[i].words.len() as f64).collect());
    if words(&left_ids) > p.table_cell_words && words(&right_ids) > p.table_cell_words {
        return Some(false);
    }
    let ids: Vec<usize> = left_ids.iter().chain(&right_ids).copied().collect();
    let rows = crate::tables::fold_wraps(crate::tables::visual_rows_of(lines, &ids, p), p, budget)?;
    let mut wrapped = HashSet::new();
    let mut cells = Vec::new();
    for r in rows.iter().filter(|r| !r.wraps.is_empty()) {
        cells.push(r.cells.len() as f64);
        // the row's lines below its first baseline
        wrapped.extend(r.ids.iter().copied().filter(|&i| {
            let l = &lines[i];
            (l.base() - r.base).abs() > p.row_tol * pmax(l.size(), 1.0)
        }));
    }
    if cells.is_empty() || median(cells) < 3.0 {
        return Some(false);
    }
    let left: Vec<&Line> = left_ids.iter().map(|&i| &*lines[i]).collect();
    let right: Vec<&Line> = right_ids.iter().filter(|i| !wrapped.contains(i)).map(|&i| &*lines[i]).collect();
    Some(!right.is_empty() && aligned_count(&left, &right, p) as f64 >= p.table_align * right.len() as f64)
}

/// `any(abs(x - b) <= tol for b in sorted)` for `sorted` in ascending `fcmp` order, in
/// O(log n): for a finite `x` the closest values are its two neighbours in sorted order
/// (floating-point subtraction is monotonic), and the predicate only depends on the distance.
/// A non-finite `x` (only reachable through overflowing medians) takes the linear scan.
pub fn near_any(sorted: &[f64], x: f64, tol: f64) -> bool {
    // total_cmp order puts any NaN first (negative sign) or last
    let nan = sorted.first().is_some_and(|b| b.is_nan()) || sorted.last().is_some_and(|b| b.is_nan());
    if !x.is_finite() || nan {
        return sorted.iter().any(|&b| (x - b).abs() <= tol);
    }
    let k = sorted.partition_point(|&b| b < x);
    sorted.get(k).is_some_and(|&b| (x - b).abs() <= tol) || (k > 0 && (x - sorted[k - 1]).abs() <= tol)
}

/// `any(abs(x - b) <= tol for b in sorted without one copy of x)`: [`near_any`] over the
/// other values, for an `x` taken from `sorted` itself.
pub fn near_other(sorted: &[f64], x: f64, tol: f64) -> bool {
    let nan = sorted.first().is_some_and(|b| b.is_nan()) || sorted.last().is_some_and(|b| b.is_nan());
    if !x.is_finite() || nan {
        let mut skipped = false;
        return sorted.iter().any(|&b| {
            if !skipped && b == x {
                skipped = true;
                return false;
            }
            (x - b).abs() <= tol
        });
    }
    let lo = sorted.partition_point(|&b| b < x);
    let hi = sorted.partition_point(|&b| b <= x);
    (hi - lo >= 2 && 0.0 <= tol)
        || sorted.get(hi).is_some_and(|&b| (x - b).abs() <= tol)
        || (lo > 0 && (x - sorted[lo - 1]).abs() <= tol)
}

/// A work allowance for a page's layout. One unit is one element visited: each [`regions_within`]
/// call charges its element count, each band a gutter is followed through charges the band's
/// elements, each gutter that reaches the column test charges its member count, and each
/// same-baseline merge in [`crate::prose::paragraphs_within`] charges the merged word count.
/// `doppler_md.py` charges the same units in the same places. Gutter-table detection
/// ([`crate::tables::find_tables_within`]) also charges twice the words of each run that
/// reaches column detection, the ruled-table search the lines, rules and rows it visits (scans
/// at [`SCAN_PER_UNIT`] elements a unit), and every page layout [`LINE_UNITS`] a line and
/// [`WORD_UNITS`] a word up front; Python charges none of these, so its pages stop later. The
/// weights keep a unit at about the same CPU on every measured pattern (PERF-ALGO.md).
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub used: u64,
    pub limit: f64,
}

impl Budget {
    pub fn new(limit: f64) -> Budget {
        Budget { used: 0, limit }
    }

    /// Charge `n` units; false once the total is over the limit.
    pub(crate) fn spend(&mut self, n: usize) -> bool {
        self.used = self.used.saturating_add(n as u64);
        self.used as f64 <= self.limit
    }

    /// Charge a scan of `n` elements that each cost one or two comparisons (a filter over rule
    /// or row coordinates): [`SCAN_PER_UNIT`] of them are one unit, and a scan is at least one.
    pub(crate) fn scan(&mut self, n: usize) -> bool {
        self.spend(n.div_ceil(SCAN_PER_UNIT).max(1))
    }
}

/// Elements of a plain comparison scan per work unit. A unit is otherwise one element visited
/// by a step that does real work on it (a gutter followed, a word placed), which costs about
/// as much CPU as eight bare coordinate comparisons (PERF-ALGO.md, "Units and CPU").
pub(crate) const SCAN_PER_UNIT: usize = 8;

/// Units charged up front for each line a page layout reads, and for each of its words: the
/// linear work every line goes through (grouping into rows and paragraphs, style runs, list and
/// heading tests, rendering), about 1 microsecond a line and 0.1 a word (PERF-ALGO.md).
pub(crate) const LINE_UNITS: usize = 40;
pub(crate) const WORD_UNITS: usize = 4;

/// Layout regions in reading order. Runs of bands sharing a non-table vertical gutter are read
/// column by column.
pub fn regions<T: Clone>(
    elements: &[Elem<T>],
    lines: &[Rc<Line>],
    body: f64,
    p: &Params,
    depth: usize,
) -> Vec<Vec<Elem<T>>> {
    regions_within(elements, lines, body, p, depth, &mut Budget::new(f64::INFINITY)).unwrap_or_default()
}

/// [`regions`] within a work budget: `None` once the budget runs out (the region search is
/// superlinear on hostile pages, e.g. a grid of one-cell lines re-follows every gutter through
/// every later band).
pub fn regions_within<T: Clone>(
    elements: &[Elem<T>],
    lines: &[Rc<Line>],
    body: f64,
    p: &Params,
    depth: usize,
    budget: &mut Budget,
) -> Option<Vec<Vec<Elem<T>>>> {
    if !budget.spend(elements.len()) {
        return None;
    }
    let mut elements = elements.to_vec();
    sort_yx(&mut elements);
    if elements.len() < 3 || depth > MAX_DEPTH {
        return Some(if elements.is_empty() { Vec::new() } else { vec![elements] });
    }
    let bs = bands(&elements);
    // each band's own gutters, once: the start candidates for band i and the `multi` test of
    // every band a gutter is followed through
    let band_gutters: Vec<Vec<(f64, f64)>> = bs.iter().map(|b| gutters_of(b, body, p)).collect();
    let mut out: Vec<Vec<Elem<T>>> = Vec::new();
    let mut pending: Vec<Elem<T>> = Vec::new();
    // bands up to here belong to a table whose rows wrap (`wrapped_table_like`)
    let mut held = 0usize;
    let mut i = 0;
    // NaN and negative windows turn the search off; a huge one is clamped (no overflow below)
    let window = p.column_stagger_window.clamp(0.0, 1e6) as usize;
    // bands up to here were followed by a staggered search that found no columns: no new
    // search starts inside them (each rejected run is walked once, not once per band)
    let mut stagger_until = 0usize;
    while i < bs.len() {
        let mut split = None;
        let mut gs = band_gutters[i].clone();
        // staggered columns: a band of one line has no gutter of its own, but the bands below it
        // may (two columns whose lines never share a band, such as a definition list whose
        // columns start half a line apart). Only tried when neither this band nor the next offers
        // one and the two sit side by side (a gutter apart), so ordinary pages pay nothing for it.
        let staggered = gs.is_empty()
            && window >= 2
            && i >= stagger_until
            && i + 1 < bs.len()
            && band_gutters[i + 1].is_empty()
            && side_by_side(&bs[i], &bs[i + 1], p.column_gutter * body);
        if staggered {
            let run: Vec<Elem<T>> = bs[i..i.saturating_add(window).min(bs.len())].iter().flatten().cloned().collect();
            if !budget.spend(run.len()) {
                return None;
            }
            gs = gutters_of(&run, body, p);
        }
        gs.sort_by(|g, h| fcmp(g.0 - g.1, h.0 - h.1));
        for (mut a, mut b) in gs {
            // follow the gutter down; elements reaching into it from one side narrow it
            let mut j = i;
            let mut multi = 0usize;
            // bands wholly left or wholly right of the gutter (the staggered count), and whether
            // the run ran into a band with text on both sides (rows across the gutter)
            let (mut lefts, mut rights) = (0usize, 0usize);
            let mut into_rows = false;
            // side switches between consecutive bands, and those whose lines overlap in height:
            // columns on their own line grids overlap at most switches, while rows alternating
            // sides (a form's label then value, a chat, a timeline) sit apart
            let (mut switches, mut overlapping) = (0usize, 0usize);
            let mut last_left = None;
            while j < bs.len() {
                let band = &bs[j];
                if !budget.spend(band.len()) {
                    return None;
                }
                let mut overlaps = false;
                if staggered && j > i {
                    let top = band.iter().map(|e| e.y0).fold(f64::INFINITY, pmin);
                    let bottom = bs[j - 1].iter().map(|e| e.y1).fold(f64::NEG_INFINITY, pmax);
                    if top - bottom > p.column_stagger_gap * body {
                        break;
                    }
                    overlaps = top < bottom;
                }
                let (mut na, mut nb) = (a, b);
                for e in band {
                    if e.x0 < nb - 1.0 && e.x1 > na + 1.0 {
                        if (e.x0 + e.x1) / 2.0 < (a + b) / 2.0 && e.x0 < a + 1.0 {
                            na = pmax(na, e.x1);
                        } else if e.x1 > b - 1.0 {
                            nb = pmin(nb, e.x0);
                        } else {
                            nb = na; // an element inside the gutter
                        }
                    }
                }
                if nb - na < p.column_gutter * body {
                    break;
                }
                if staggered {
                    let left = band.iter().filter(|e| e.x1 <= na + 1.0).count();
                    let right = band.iter().filter(|e| e.x0 >= nb - 1.0).count();
                    if left > 0 && right > 0 {
                        // staggered lines that run into rows sharing bands across the gutter are
                        // a table's staggered header (a label column beside column heads), not
                        // two columns of text
                        into_rows = true;
                        break;
                    }
                    lefts += (left > 0) as usize;
                    rights += (right > 0) as usize;
                    if left > 0 || right > 0 {
                        let side = left > 0;
                        if last_left.is_some_and(|l| l != side) {
                            switches += 1;
                            overlapping += overlaps as usize;
                        }
                        last_left = Some(side);
                    }
                }
                a = na;
                b = nb;
                multi += !band_gutters[j].is_empty() as usize;
                j += 1;
            }
            // the members are bands i..j; nothing below depends on them unless enough bands
            // carry a gutter (each band start used to copy every member, O(n^2) on tall pages)
            if staggered {
                stagger_until = stagger_until.max(j);
            }
            let enough = if staggered {
                !into_rows
                    && p.column_stagger_min_bands > 0.0
                    && lefts as f64 >= p.column_stagger_min_bands
                    && rights as f64 >= p.column_stagger_min_bands
                    && overlapping as f64 >= p.column_stagger_overlap * switches as f64
            } else {
                multi as f64 >= p.column_min_bands
            };
            if !enough {
                continue;
            }
            if !budget.spend(bs[i..j].iter().map(Vec::len).sum()) {
                return None;
            }
            let members = bs[i..j].iter().flatten();
            let left: Vec<Elem<T>> = members.clone().filter(|&e| e.x1 <= a + 1.0).cloned().collect();
            let right: Vec<Elem<T>> = members.filter(|&e| e.x0 >= b - 1.0).cloned().collect();
            if left.len() >= 2 && right.len() >= 2 && !table_like(&left, &right, lines, p) {
                // bands already read as one wrapped table stay together: their last rows alone
                // are too few to show the row padding again
                let wrapped = p.wrapped_rows
                    && (i < held || {
                        let w = wrapped_table_like(&left, &right, lines, p, budget)?;
                        if w {
                            held = held.max(j);
                        }
                        w
                    });
                if !wrapped {
                    split = Some((j, left, right));
                    break;
                }
            }
        }
        let Some((j, left, right)) = split else {
            pending.extend_from_slice(&bs[i]);
            i += 1;
            continue;
        };
        if !pending.is_empty() {
            out.push(std::mem::take(&mut pending));
        }
        out.extend(regions_within(&left, lines, body, p, depth + 1, budget)?);
        out.extend(regions_within(&right, lines, body, p, depth + 1, budget)?);
        i = j;
    }
    if !pending.is_empty() {
        out.push(pending);
    }
    Some(out)
}
