//! Gutter tables and ruled tables (the `tables` section of doppler_md.py).

use crate::TableFormat;
use crate::layout::{Budget, SCAN_PER_UNIT, near_any};
use crate::model::{Line, Page, Rule, Word, is_ltr, is_rtl};
use crate::params::Params;
use crate::pyc::{self, char_len, fcmp, median, pmax, pmin, round0, round1, split_count, strip};
use std::rc::Rc;

/// `NUMBERED_RE.match(s)`
pub fn numbered(s: &str) -> bool {
    crate::patterns::numbered(s)
}

pub fn is_bullet_char(c: char) -> bool {
    matches!(
        c,
        '•' | '●'
            | '▪'
            | '■'
            | '◦'
            | '‣'
            | '⁃'
            | '∙'
            | '·'
            | '–'
            | '-'
            | '*'
            | '➢'
            | '✓'
            | '✔'
            | '►'
            | '▸'
    )
}

/// `BULLET_RE.match(s)`: one bullet character (optionally followed by a final newline).
pub fn bullet(s: &str) -> bool {
    let s = s.strip_suffix('\n').unwrap_or(s);
    let mut it = s.chars();
    matches!((it.next(), it.next()), (Some(c), None) if is_bullet_char(c))
}

/// `bool(NUMERIC_RE.match(text.strip()))`
pub fn numeric(text: &str) -> bool {
    crate::patterns::numeric_match(strip(text))
}

/// A visual row: lines sharing a baseline.
#[derive(Clone, Debug)]
pub struct Row {
    pub base: f64,
    pub ids: Vec<usize>,
    /// a line that does not split is its own (shared) cell
    pub cells: Vec<Rc<Line>>,
    pub size: f64,
    pub multi: bool,
    /// the baseline of the row's last line: `base`, or that of its last wrapped line
    pub last: f64,
    /// wrapped lines folded into the row by [`fold_wraps`], top to bottom: (the index in
    /// `cells` of the cell each continues, the continuation)
    pub wraps: Vec<(usize, Rc<Line>)>,
    /// the x extent of printed leader dots dropped from the row; the gap they filled looks like a
    /// column gutter
    pub leader: Option<(f64, f64)>,
}

impl Row {
    /// The words of the row's cells, then of its wrapped lines.
    fn all_words(&self) -> impl Iterator<Item = &Word> + Clone {
        self.cells.iter().chain(self.wraps.iter().map(|(_, c)| c)).flat_map(|c| c.words.iter())
    }
}

/// Whether the gap after word `a` (before `b`) splits a line into cells.
fn cell_break(a: &Word, b: &Word, p: &Params) -> bool {
    let sz = if a.size != 0.0 { a.size } else { a.y1 - a.y0 };
    b.x0 - a.x1 > p.cell_gap * pmax(sz, 1.0)
}

/// `len(segments(line))` without building the cells.
pub fn segment_count(line: &Line, p: &Params) -> usize {
    1 + line.words.windows(2).filter(|w| cell_break(&w[0], &w[1], p)).count()
}

/// [`segments`] sharing the line itself when it has no cell gap (the common case): the cell
/// Python builds from all of a line's words equals the line.
pub fn segments_rc(line: &Rc<Line>, p: &Params) -> Vec<Rc<Line>> {
    if line.words.windows(2).all(|w| !cell_break(&w[0], &w[1], p)) {
        return vec![line.clone()];
    }
    segments(line, p).into_iter().map(Rc::new).collect()
}

/// Split a line into cells at gaps wider than cell_gap x font size.
pub fn segments(line: &Line, p: &Params) -> Vec<Line> {
    let mut out: Vec<Vec<Word>> = Vec::new();
    let mut cur: Vec<Word> = line.words.first().cloned().into_iter().collect();
    for w in line.words.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if cell_break(a, b, p) {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(b.clone());
    }
    out.push(cur);
    out.into_iter().map(|ws| Line::new(ws, line.block, line.flow)).collect()
}

/// Group lines (by id) into visual rows sharing a baseline, sorted top to bottom.
pub fn visual_rows(page: &Page, ids: &[usize], p: &Params) -> Vec<Row> {
    visual_rows_of(&page.lines, ids, p)
}

/// [`visual_rows`] of page lines given as a slice.
pub fn visual_rows_of(lines: &[Rc<Line>], ids: &[usize], p: &Params) -> Vec<Row> {
    grouped_rows(lines, ids, p, false)
}

/// [`visual_rows`] with printed leader dots dropped from the rows.
pub(crate) fn rows_with_leaders(lines: &[Rc<Line>], ids: &[usize], p: &Params) -> Vec<Row> {
    grouped_rows(lines, ids, p, true)
}

fn grouped_rows(lines: &[Rc<Line>], ids: &[usize], p: &Params, infer_gutters: bool) -> Vec<Row> {
    let mut sorted: Vec<usize> = ids.to_vec();
    sorted.sort_by(|&a, &b| fcmp(lines[a].base(), lines[b].base()));
    let mut groups: Vec<(f64, Vec<usize>)> = Vec::new();
    for i in sorted {
        let line = &lines[i];
        match groups.last_mut() {
            Some(g) if (g.0 - line.base()).abs() <= p.row_tol * pmax(line.size(), 1.0) => g.1.push(i),
            _ => groups.push((line.base(), vec![i])),
        }
    }
    // x extents of the longer leaders (five or more dots) of the page's rows: a four-dot leader
    // counts only where they sit (a contents page), not as the not-available mark of a value
    let mut long: Vec<(f64, f64)> = Vec::new();
    if infer_gutters {
        for (_, ids) in &mut groups {
            ids.sort_by(|&a, &b| fcmp(lines[a].x0, lines[b].x0));
            if let Some(r) = leader_range(lines, ids, 5) {
                long.push(leader_span(lines, ids, &r));
            }
        }
    }
    groups.into_iter().map(|(base, ids)| make_row(lines, base, ids, p, infer_gutters, &long)).collect()
}

/// The x extent of the words in `range` of a row's words.
fn leader_span(lines: &[Rc<Line>], ids: &[usize], range: &std::ops::Range<usize>) -> (f64, f64) {
    let mut words = ids.iter().flat_map(|&id| &lines[id].words).skip(range.start);
    let first = words.next().map_or(0.0, |w| w.x0);
    let last = words.nth(range.len().saturating_sub(2)).map_or(first, |w| w.x1);
    (first, last)
}

/// Closely spaced periods between a label and an amount are printed leaders.
/// Leaving them in the row makes their gaps look like real column gutters.
fn leader_range(lines: &[Rc<Line>], ids: &[usize], min_dots: usize) -> Option<std::ops::Range<usize>> {
    if !ids.iter().flat_map(|&id| &lines[id].words).any(|w| w.text.starts_with('.')) {
        return None;
    }
    let mut start = 0;
    let mut dots = 0;
    let mut right = 0.0;
    let mut label = false;
    for (i, w) in ids.iter().flat_map(|&id| &lines[id].words).enumerate() {
        if w.text.starts_with('.') && w.text.bytes().all(|b| b == b'.') && label {
            if dots == 0 || w.x0 < right - 1.0 || w.x0 - right > w.size.max(1.0) {
                start = i;
                dots = 0;
            }
            dots += w.text.len();
            right = w.x1;
        } else {
            // A dotted token has no internal word gaps to seed false columns.
            // Its width can anchor a genuine text column.
            if dots >= min_dots
                && i - start >= 2
                && w.x0 >= right - 1.0
                && (numeric(&w.text) || matches!(&*w.text, "$" | "€" | "£" | "¥"))
            {
                return Some(start..i);
            }
            dots = 0;
            label = label || w.text.chars().any(char::is_alphabetic);
        }
    }
    None
}

/// One visual row from its lines in baseline order.
fn make_row(
    lines: &[Rc<Line>],
    base: f64,
    mut ids: Vec<usize>,
    p: &Params,
    infer_gutters: bool,
    long: &[(f64, f64)],
) -> Row {
    ids.sort_by(|&a, &b| fcmp(lines[a].x0, lines[b].x0));
    let mut leader_dropped = None;
    let found = if infer_gutters {
        leader_range(lines, &ids, 5).or_else(|| {
            let r = leader_range(lines, &ids, 4)?;
            let (a, b) = leader_span(lines, &ids, &r);
            long.iter().any(|&(x0, x1)| a >= x0 - 1.0 && b <= x1 + 1.0).then_some(r)
        })
    } else {
        None
    };
    let cells: Vec<Rc<Line>> = if let Some(leader) = found {
        leader_dropped = Some(leader_span(lines, &ids, &leader));
        let mut cells = Vec::new();
        let mut offset = 0;
        for &id in &ids {
            let line = &lines[id];
            let end = offset + line.words.len();
            if end <= leader.start || offset >= leader.end {
                cells.extend(segments_rc(line, p));
            } else {
                let before = leader.start.saturating_sub(offset);
                let after = leader.end.saturating_sub(offset).min(line.words.len());
                for part in [&line.words[..before], &line.words[after..]] {
                    if !part.is_empty() {
                        cells.extend(segments_rc(&Rc::new(Line::new(part.to_vec(), line.block, line.flow)), p));
                    }
                }
            }
            offset = end;
        }
        cells
    } else {
        ids.iter().flat_map(|&i| segments_rc(&lines[i], p)).collect()
    };
    let size = median(cells.iter().map(|c| c.size()).collect());
    let long = cells.iter().filter(|c| c.words.len() as f64 >= p.long_cell_words).count();
    let multi = cells.len() >= 2 && long < 2;
    Row { base, ids, cells, size, multi, last: base, wraps: Vec::new(), leader: leader_dropped }
}

/// Positions a [`RowWindow`] walks over non-kept lines or along a baseline chain before it
/// gives up and the caller builds every row instead.
const ROW_WINDOW_STEPS: usize = 256;

/// `visual_rows` of the kept lines of `order` (line ids already stably sorted by baseline, all
/// finite), built only around the baselines a caller asks for.
///
/// visual_rows starts a row at a line whose baseline is more than its tolerance from the row's
/// first line. Baselines ascend, so a line further than its tolerance from the previous kept line
/// starts a row whatever came before: grouping can restart there and gives the same rows.
struct RowWindow<'a, F: Fn(usize) -> bool> {
    lines: &'a [Rc<Line>],
    order: &'a [usize],
    keep: F,
    p: &'a Params,
    /// positions walked so far (the caller charges them)
    walked: std::cell::Cell<usize>,
}

impl<F: Fn(usize) -> bool> RowWindow<'_, F> {
    fn tol(&self, i: usize) -> f64 {
        self.p.row_tol * pmax(self.lines[i].size(), 1.0)
    }

    /// The kept position at or before `pos`, then back to the position that starts its row;
    /// None when the walk is too long.
    fn row_start_at_or_before(&self, pos: usize) -> Option<Option<usize>> {
        let mut steps = 0;
        let out = self.row_start_steps(pos, &mut steps);
        self.walked.set(self.walked.get() + steps + 1);
        out
    }

    fn row_start_steps(&self, pos: usize, steps: &mut usize) -> Option<Option<usize>> {
        let mut k = pos;
        loop {
            if (self.keep)(self.order[k]) {
                break;
            }
            *steps += 1;
            if k == 0 {
                return Some(None);
            }
            if *steps > ROW_WINDOW_STEPS {
                return None;
            }
            k -= 1;
        }
        // k is kept: walk back until a kept line far enough from its kept predecessor
        loop {
            let mut j = k;
            let prev = loop {
                if j == 0 {
                    break None;
                }
                j -= 1;
                *steps += 1;
                if *steps > ROW_WINDOW_STEPS {
                    return None;
                }
                if (self.keep)(self.order[j]) {
                    break Some(j);
                }
            };
            let Some(j) = prev else { return Some(Some(k)) };
            let (bk, bj) = (self.lines[self.order[k]].base(), self.lines[self.order[j]].base());
            if bk - bj > self.tol(self.order[k]) {
                return Some(Some(k));
            }
            k = j;
        }
    }

    /// The next row starting at the first kept position at or after `*pos` (which must start a
    /// row, or be followed only by non-kept lines before one).
    fn next_row(&self, pos: &mut usize) -> Option<Row> {
        let start = *pos;
        let out = self.next_row_from(pos);
        self.walked.set(self.walked.get() + (*pos - start) + 1);
        out
    }

    fn next_row_from(&self, pos: &mut usize) -> Option<Row> {
        let order = self.order;
        while *pos < order.len() && !(self.keep)(order[*pos]) {
            *pos += 1;
        }
        let &first = order.get(*pos)?;
        *pos += 1;
        let base = self.lines[first].base();
        let mut ids = vec![first];
        while let Some(&k) = order.get(*pos) {
            if (self.keep)(k) {
                if (base - self.lines[k].base()).abs() > self.tol(k) {
                    break;
                }
                ids.push(k);
            }
            *pos += 1;
        }
        Some(make_row(self.lines, base, ids, self.p, false, &[]))
    }
}

/// Python's `int(x)` (truncation toward zero). Clamped to +-1e30 so the coverage arithmetic
/// below cannot overflow; Python would need a list of more than 1e30 slots (MemoryError) long
/// before such a coordinate could change its output.
fn trunc(x: f64) -> i128 {
    x.clamp(-1e30, 1e30).trunc() as i128
}

/// Column intervals separated by x gaps that (almost) no multi-cell row covers with a word.
///
/// Python fills a coverage array one slot per integer x between the leftmost and rightmost word
/// and scans it slot by slot. This computes the same array as run lengths from interval events,
/// so memory and time follow the number of words rather than the coordinate range (a hostile
/// xMax=1e9 cannot allocate gigabytes); within a run of equal coverage every slot after the first
/// is a no-op in Python's scan, so scanning runs gives identical columns.
pub fn gutter_columns(rows: &[Row], p: &Params) -> Vec<(f64, f64)> {
    let multi: Vec<&Row> = rows.iter().filter(|r| r.multi).collect();
    let words: Vec<&Word> = multi.iter().flat_map(|r| r.cells.iter().flat_map(|c| c.words.iter())).collect();
    let Some(first) = words.first() else {
        return Vec::new(); // Python: min() of an empty sequence raises
    };
    let (mut minx, mut maxx) = (first.x0, first.x1);
    for w in &words[1..] {
        minx = pmin(minx, w.x0);
        maxx = pmax(maxx, w.x1);
    }
    let lo = trunc(minx);
    let hi = trunc(maxx).saturating_add(2);
    let len = hi.saturating_sub(lo).saturating_add(1).max(0);
    // coverage events: +1 at the start of each row's covered run, -1 after its end
    let mut events: Vec<(i128, i64)> = Vec::new();
    for r in &multi {
        let mut iv: Vec<(i128, i128)> = r
            .cells
            .iter()
            .flat_map(|c| c.words.iter())
            .map(|w| (trunc(w.x0) - lo, trunc(w.x1) - lo))
            .filter(|(a, b)| b >= a)
            .collect();
        iv.sort();
        let mut cur: Option<(i128, i128)> = None;
        for (a, b) in iv {
            match cur {
                Some((ca, cb)) if a <= cb.saturating_add(1) => cur = Some((ca, cb.max(b))),
                Some(c) => {
                    events.push((c.0, 1));
                    events.push((c.1 + 1, -1));
                    cur = Some((a, b));
                }
                None => cur = Some((a, b)),
            }
        }
        if let Some(c) = cur {
            events.push((c.0, 1));
            events.push((c.1 + 1, -1));
        }
    }
    events.sort();
    let allowed = p.gutter_tol * multi.len() as f64;
    let size = median(multi.iter().map(|r| r.size).collect());
    // each row's word starts and ends, sorted once, built on the first narrow gap
    let mut edges: Option<Vec<(Vec<f64>, Vec<f64>)>> = None;
    let mut aligned = |a: i128, b: i128| {
        // narrow gap: most rows have a word starting right after it or ending right before it
        let (fa, fb) = ((a + lo) as f64, (b + lo) as f64);
        let edges = edges.get_or_insert_with(|| {
            multi
                .iter()
                .map(|r| {
                    let ws = r.cells.iter().flat_map(|c| c.words.iter());
                    let mut x0s: Vec<f64> = ws.clone().map(|w| w.x0).collect();
                    let mut x1s: Vec<f64> = ws.map(|w| w.x1).collect();
                    x0s.sort_by(|a, b| fcmp(*a, *b));
                    x1s.sort_by(|a, b| fcmp(*a, *b));
                    (x0s, x1s)
                })
                .collect()
        });
        let hits = edges.iter().filter(|(x0s, x1s)| near_any(x0s, fb, 1.5) || near_any(x1s, fa, 1.5)).count();
        hits as f64 >= p.narrow_align * multi.len() as f64
    };
    let mut cols: Vec<(i128, i128)> = Vec::new();
    let (mut start, mut gap_start): (Option<i128>, Option<i128>) = (None, None);
    let mut n: i64 = 0;
    let mut k = 0;
    let mut x: i128 = 0;
    while x < len {
        while k < events.len() && events[k].0 <= x {
            n += events[k].1;
            k += 1;
        }
        let next = if k < events.len() { events[k].0.min(len) } else { len };
        if n as f64 > allowed {
            match (start, gap_start) {
                (None, _) => start = Some(x),
                (Some(s), Some(g)) => {
                    let width = (x - g) as f64;
                    if width >= p.min_gutter * size || (width >= p.narrow_gutter * size - 1.0 && aligned(g - 1, x)) {
                        cols.push((s, g - 1));
                        start = Some(x);
                    }
                }
                _ => {}
            }
            gap_start = None;
        } else if start.is_some() && gap_start.is_none() {
            gap_start = Some(x);
        }
        x = next;
    }
    if let Some(s) = start {
        cols.push((s, gap_start.unwrap_or(len) - 1));
    }
    let cols: Vec<(f64, f64)> = cols.into_iter().map(|(a, b)| ((a + lo) as f64, (b + lo) as f64)).collect();
    if multi.iter().any(|r| !r.wraps.is_empty()) {
        join_wrapped(cols, &multi, allowed, p.min_gutter * size)
    } else {
        cols
    }
}

/// A header cell of several words wider than its column (`Temp (C)` over `18.4`) leaves a
/// word space that no row crosses, and the gutters split it into two columns that only the
/// header fills. A column whose only text is in the first row, a word space or less from the
/// header text of the column beside it, is that header cell's other half: join them.
fn join_split_header_words(t: &mut Table, size: f64, p: &Params) {
    if !t.head.is_empty() {
        return;
    }
    // only a rectangular grid with one interval per column
    if t.rows.len() < 3 || t.rows.iter().any(|r| r.len() != t.cols.len()) {
        return;
    }
    // a few joins per table (each moves the cells after it)
    let (mut k, mut joins) = (0, 0);
    while k + 1 < t.cols.len() && joins < 16 {
        let only_header = |c: usize| !t.rows[0][c].is_empty() && t.rows[1..].iter().all(|r| r[c].is_empty());
        let gap = t.cols[k + 1].0 - t.cols[k].1;
        let both = !t.rows[0][k].is_empty() && !t.rows[0][k + 1].is_empty();
        if both && gap < p.min_gutter * pmax(size, 1.0) && (only_header(k) || only_header(k + 1)) {
            let right = std::mem::take(&mut t.rows[0][k + 1]);
            t.rows[0][k] = format!("{} {}", t.rows[0][k], right);
            for r in t.rows[1..].iter_mut() {
                if r[k].is_empty() {
                    r[k] = std::mem::take(&mut r[k + 1]);
                }
                r.remove(k + 1);
            }
            t.rows[0].remove(k + 1);
            t.cols[k].1 = t.cols[k + 1].1;
            t.cols.remove(k + 1);
            joins += 1;
            continue;
        }
        k += 1;
    }
}

/// A header cell of several words spanning two columns (`Harvest (t)` over `2025 | 2026`)
/// is cut by the column gutter under it: its words land in both columns. In the first two
/// rows, the words of one cell that fall in several columns go back together, in the first.
fn join_spanning_header_cells(t: &mut Table, run: &[Row]) {
    if !t.head.is_empty() {
        return;
    }
    if t.cols.len() < 2 || t.rows.len() < 3 || t.rows.iter().any(|r| r.len() != t.cols.len()) {
        return;
    }
    // columns are ordered and disjoint: the first whose end (plus slack) reaches x
    let cols = t.cols.clone();
    let column = |x: f64| {
        let k = cols.partition_point(|&(_, b)| b + 1.0 < x);
        cols.get(k).filter(|&&(a, b)| a - 1.0 <= x && x <= b + 1.0).map(|_| k)
    };
    for (ri, r) in run.iter().take(2).enumerate() {
        if ri >= t.rows.len() || r.cells.len() > t.cols.len() {
            break;
        }
        for c in &r.cells {
            let (Some(first), Some(last)) = (c.words.first(), c.words.last()) else { continue };
            let (Some(j0), Some(j1)) = (column((first.x0 + first.x1) / 2.0), column((last.x0 + last.x1) / 2.0)) else {
                continue;
            };
            if j1 <= j0 || j1 - j0 > 3 {
                continue;
            }
            let row = &mut t.rows[ri];
            // only when those columns hold nothing but this cell's words
            // the grid row must be this visual row (rows merged above it shift the mapping):
            // the cell's first word starts column j0's text and its last word column j1's
            if !strip(&row[j1]).starts_with(strip(&last.text)) || !strip(&row[j0]).contains(strip(&first.text)) {
                continue;
            }
            let text: Vec<String> = (j0..=j1).map(|j| std::mem::take(&mut row[j])).filter(|x| !x.is_empty()).collect();
            row[j0] = text.join(" ");
        }
    }
}

/// The columns of a table whose header has a cell spanning several columns (`Headcount` over
/// `2026 | 2027`): that cell crosses the gutter between the columns it spans, so the gutters of
/// all rows join them. When the rows below the first one or two multi-cell rows (at least
/// three) have gutters that refine the table's (every gutter of the table is still one of
/// theirs) and each header word crossing a new gutter reaches into the columns on both sides
/// of it, the finer columns are kept, widened to the header's extent. The spanning cell then
/// sits in the first column it covers, with the others empty, as a colspan is written.
fn under_spanning_header(run: &[Row], cols: Vec<(f64, f64)>, p: &Params) -> Vec<(f64, f64)> {
    let multi: Vec<usize> = run.iter().enumerate().filter(|(_, r)| r.multi).map(|(i, _)| i).collect();
    if multi.len() < 4 || cols.len() < 2 {
        return cols;
    }
    let gaps = |c: &[(f64, f64)]| c.windows(2).map(|w| (w[0].1, w[1].0)).collect::<Vec<_>>();
    let old = gaps(&cols);
    for skip in 1..=2usize {
        let body = &run[multi[skip - 1] + 1..];
        if body.iter().filter(|r| r.multi).count() < 3 {
            break;
        }
        let finer = gutter_columns(body, p);
        // (a header spans a few columns: wide grids keep their columns, which also bounds the
        // per-gutter header checks below)
        if finer.len() <= cols.len() || finer.len() > 256 {
            continue;
        }
        // per finer column, the body rows with a word in it (once, by binary search)
        let body_rows: Vec<&Row> = body.iter().filter(|r| r.multi).collect();
        let mut fill = vec![0usize; finer.len()];
        let mut seen = vec![usize::MAX; finer.len()];
        for (ri, r) in body_rows.iter().enumerate() {
            for w in r.all_words() {
                let from = finer.partition_point(|c| c.1 <= w.x0);
                for k in from..finer.len() {
                    if finer[k].0 >= w.x1 {
                        break;
                    }
                    if seen[k] != ri {
                        seen[k] = ri;
                        fill[k] += 1;
                    }
                }
            }
        }
        let new = gaps(&finer);
        let meets = |a: (f64, f64), b: (f64, f64)| a.0 < b.1 + 1.0 && b.0 < a.1 + 1.0;
        if !old.iter().all(|&g| new.iter().any(|&h| meets(g, h))) {
            continue;
        }
        let header = &run[..multi[skip - 1] + 1];
        let size = pmax(median(body.iter().filter(|r| r.multi).map(|r| r.size).collect()), 1.0);
        let words: Vec<&Word> = header.iter().flat_map(|r| r.all_words()).collect();
        let mut ok = true;
        for (k, &h) in new.iter().enumerate() {
            if old.iter().any(|&g| meets(g, h)) {
                continue;
            }
            // a new gutter is a full one (word-space gutters accepted for their aligned edges,
            // such as `=` before a number, are not column breaks a header can span), and the
            // header words crossing it span the columns on both sides of it
            if h.1 - h.0 < p.min_gutter * size {
                ok = false;
                break;
            }
            let (left, right) = (finer[k], finer[k + 1]);
            // both columns it separates are filled in most body rows (a word set apart in one
            // row is not a column under a spanning header)
            let filled = |k: usize| fill[k] * 2 >= body_rows.len();
            if !filled(k) || !filled(k + 1) {
                ok = false;
                break;
            }
            // each header cell crossing it reaches past the middle of both columns (a cell
            // spanning them, not a long first-row cell running into the next column)
            let mid = |(a, b): (f64, f64)| (a + b) / 2.0;
            let mut crossed = false;
            for c in header.iter().flat_map(|r| r.cells.iter()).filter(|c| c.x0 < h.1 && c.x1 > h.0) {
                crossed = true;
                if !(c.x0 < mid(left) && c.x1 > mid(right)) {
                    ok = false;
                }
            }
            if !crossed {
                ok = false;
            }
            // a range cut in two ("16 -" | "19"): most of the left column's body cells end with
            // a dash or "to", so the gutter is inside one value
            let (mut ends, mut cells) = (0usize, 0usize);
            for r in &body_rows {
                if let Some(w) = r.all_words().filter(|w| w.x1 > left.0 && w.x0 < left.1).last() {
                    cells += 1;
                    let t = strip(&w.text);
                    ends += (t.ends_with(['-', '–', '—', '~']) || t == "to") as usize;
                }
            }
            if cells > 0 && ends * 2 >= cells {
                ok = false;
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }
        let mut out = finer;
        // a spanning cell goes to the first column it covers: that column reaches across the
        // new gutter (its words' midpoints fall there)
        for (k, &h) in new.iter().enumerate() {
            if !old.iter().any(|&g| meets(g, h)) {
                out[k].1 = pmax(out[k].1, out[k + 1].0 - 1.5);
            }
        }
        let x0 = words.iter().map(|w| w.x0).fold(out[0].0, pmin);
        let x1 = words.iter().map(|w| w.x1).fold(out[out.len() - 1].1, pmax);
        out[0].0 = x0;
        let last = out.len() - 1;
        out[last].1 = x1;
        return out;
    }
    cols
}

/// A cell of a row that is a number set apart (`2.3 · 10^19`, `-0.06`, `41.29`): digits and no
/// letter.
fn numeric_segment(c: &Line) -> bool {
    let mut digit = false;
    for w in &c.words {
        for ch in w.text.chars() {
            if ch.is_alphabetic() {
                return false;
            }
            digit |= ch.is_ascii_digit();
        }
    }
    digit
}

/// Columns that each hold two numbers in many rows (`2.3 · 10^19   1.4 · 10^20` under one header
/// spanning both): the rows' gutters missed the gap between them, because a value centred
/// across both (a multi-column cell) or a header crosses it. A column is split at the gap that
/// the rows with two numbers in it share (at least `narrow_gutter` font sizes wide) when at
/// least three rows, and a third of the rows with a number there, have two, and at most a
/// quarter of those (or one) cross the gap. Linear in the rows' cells; at most 16 splits a table.
fn split_numeric_columns(rows: &[Row], cols: Vec<(f64, f64)>, p: &Params) -> Vec<(f64, f64)> {
    if !p.numeric_column_split || cols.is_empty() || cols.len() > 256 {
        return cols;
    }
    let lookup = ColumnLookup::new(&cols);
    if lookup.centers.is_none() {
        return cols;
    }
    let n = cols.len();
    // per column: rows with a number there, rows with two (and the gap they share), and the
    // extents of the numbers of the rows with one
    let mut numbered = vec![0usize; n];
    let mut pairs = vec![0usize; n];
    let mut gap = vec![(f64::NEG_INFINITY, f64::INFINITY); n];
    let mut singles: Vec<Vec<(f64, f64)>> = vec![Vec::new(); n];
    // per column: the extents of the cells of words in it, for the text that crosses a split
    let mut texts: Vec<Vec<(f64, f64)>> = vec![Vec::new(); n];
    let mut sizes: Vec<f64> = Vec::new();
    let multi = rows.iter().filter(|r| r.multi).count();
    for r in rows.iter().filter(|r| r.multi) {
        sizes.push(r.size);
        let mut per: Vec<Vec<&Line>> = vec![Vec::new(); n];
        for c in &r.cells {
            let k = lookup.column((c.x0 + c.x1) / 2.0);
            if numeric_segment(c) {
                per[k].push(c);
            } else {
                texts[k].push((c.x0, c.x1));
            }
        }
        for (k, segs) in per.iter().enumerate() {
            match segs.len() {
                0 => {}
                1 => {
                    numbered[k] += 1;
                    singles[k].push((segs[0].x0, segs[0].x1));
                }
                2 => {
                    numbered[k] += 1;
                    pairs[k] += 1;
                    gap[k] = (pmax(gap[k].0, segs[0].x1), pmin(gap[k].1, segs[1].x0));
                }
                _ => numbered[k] += 1,
            }
        }
    }
    let size = pmax(median(sizes), 1.0);
    let mut out = Vec::with_capacity(n + 16);
    let mut splits = 0;
    for (k, &(c0, c1)) in cols.iter().enumerate() {
        let (g0, g1) = gap[k];
        let ok = splits < 16
            && pairs[k] >= 3
            && pairs[k] * 3 >= numbered[k]
            && g1 - g0 >= p.narrow_gutter * size
            && singles[k].iter().filter(|&&(a, b)| a < g1 && b > g0).count() <= 1.max(numbered[k] / 4)
            // and at most two rows of text (a header spanning both) cross it, or 15% of the rows
            && texts[k].iter().filter(|&&(a, b)| a < g1 && b > g0).count() as f64 <= pmax(2.0, 0.15 * multi as f64);
        if ok {
            // the halves meet at the gap's middle: a header word centred over both goes to the
            // half its middle is in, never into a gap
            let m = (g0 + g1) / 2.0;
            out.push((c0, m));
            out.push((m, c1));
            splits += 1;
        } else {
            out.push((c0, c1));
        }
    }
    out
}

/// One number in scientific notation set as words: `3.3 · 10` or `3.3·10` and its raised
/// exponent, `1.2 × 10 5`: two to four words, one multiplication sign (a word of its own or
/// between digits in one), the rest digits.
fn scientific(c: &Line) -> bool {
    let sign = |ch: char| matches!(ch, '\u{b7}' | '\u{d7}' | '\u{22c5}');
    // (a raised exponent may come as superscript digits)
    let digits = |t: &str| {
        !t.is_empty()
            && t.chars().all(|c| {
                c.is_ascii_digit()
                    || matches!(c, '.' | ',' | '\u{2070}' | '\u{b9}' | '\u{b2}' | '\u{b3}' | '\u{2074}'..='\u{2079}')
            })
    };
    let times = |t: &str| t.chars().count() == 1 && t.chars().all(sign);
    let joined = |t: &str| t.split(sign).count() == 2 && t.split(sign).all(digits);
    let signs = c.words.iter().filter(|w| times(strip(&w.text)) || joined(strip(&w.text))).count();
    (2..=4).contains(&c.words.len())
        && signs == 1
        && c.words.iter().all(|w| {
            let t = strip(&w.text);
            times(t) || joined(t) || digits(t)
        })
}

/// A bracketed citation (`[39]`, `[3, 4]`, `[12-15]`): it stays in the cell of the name before it.
fn citation(t: &str) -> bool {
    let t = strip(t);
    let Some(inner) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) else { return false };
    !inner.is_empty()
        && inner.len() <= 16
        && inner.chars().any(|c| c.is_ascii_digit())
        && inner.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | '-' | '\u{2013}' | ' '))
}

/// Join two columns across a narrow gutter (under `narrow` slots, accepted because the rows'
/// word edges line up on it) that the wrapped lines of more than `allowed` rows (and of two rows
/// or more: one wrapped header line is not evidence) cross, or that
/// the word spaces of their wrapping cells cover ([`word_spaces`]): there the rows' first lines
/// happen to break at the same place inside one cell's text, as rows that start with the same
/// words do. Wider gutters stay: a cell that spans columns (a header) may wrap across them.
fn join_wrapped(cols: Vec<(f64, f64)>, multi: &[&Row], allowed: f64, narrow: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(cols.len());
    for c in cols {
        if let Some(last) = out.last_mut() {
            let (a, b) = (last.1, c.0);
            if b - a - 1.0 < narrow {
                let inside = |(x0, x1): (f64, f64)| trunc(x0) < trunc(b) && trunc(x1) > trunc(a);
                let crossing = multi
                    .iter()
                    .filter(|r| {
                        r.wraps.iter().flat_map(|(_, w)| w.words.iter()).any(|w| inside((w.x0, w.x1)))
                            || word_spaces(r).any(inside)
                    })
                    .count();
                if crossing >= 2 && crossing as f64 > allowed {
                    last.1 = c.1;
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

/// The word spaces of a row's cells that wrap: in such a cell of four words or more, the gaps
/// between words no wider than 1.5 times the cell's median gap (and half a font size) are spaces
/// of its text, never a column gutter, even where
/// the rows' words happen to line up across them. Wider gaps (a price set off from its dish
/// name in one line) stay open. Nothing for a row without wrapped lines.
fn word_spaces(r: &Row) -> impl Iterator<Item = (f64, f64)> + '_ {
    let mut cells: Vec<usize> = r.wraps.iter().map(|&(k, _)| k).collect();
    cells.sort_unstable();
    cells.dedup();
    cells.into_iter().flat_map(move |k| {
        let ws = &r.cells[k].words;
        let gaps: Vec<f64> = ws.windows(2).map(|w| w[1].x0 - w[0].x1).collect();
        // too few gaps to tell a word space from a narrow column gap
        let space = if gaps.len() < 3 { f64::NEG_INFINITY } else { pmin(1.5 * median(gaps), 0.5 * r.size) };
        ws.windows(2).filter(move |w| w[1].x0 - w[0].x1 <= space).map(|w| (w[0].x1, w[1].x0)).collect::<Vec<_>>()
    })
}

pub(crate) fn line_text(ws: Vec<Word>) -> String {
    if ws.is_empty() {
        return String::new();
    }
    strip(Line::new(ws, 0, 0).text()).to_string()
}

pub type Grid = Vec<Vec<String>>;

/// Table rows with the x interval of each kept column (Python's `Grid` list subclass).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub rows: Grid,
    pub spans: Option<String>,
    pub cols: Vec<(f64, f64)>,
    /// found by the wide-spaced (sparse) borderless pass: a title above it becomes its header
    /// only when the title's words split into its columns
    pub sparse: bool,
    /// the first row is a header assembled from several stacked lines of header text
    pub header_row: bool,
    /// a multi-level header (upper cells spanning several columns or header rows), top level
    /// first; `rows[0]` is then its compound row (see [`compound_header`]). Empty otherwise
    pub head: Vec<Vec<HeadCell>>,
    /// a short ruled table (three bands at most, six rows at most) whose first row holds no
    /// number: a header the table's body (read from its gutters) may follow right under its
    /// lower rule
    pub band_header: bool,
    /// not a table: columns of running text, read column by column as these paragraphs
    /// ([`prose_columns`]); the layout writes them in the table's place
    pub prose: Vec<String>,
    /// HTML output may read evenly dividing header spans from the grid ([`infer_header_levels`])
    pub even_spans: bool,
}

/// One cell of a multi-level table header: its text, its first column and header row, and how
/// many columns and header rows it covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeadCell {
    pub text: String,
    pub col: usize,
    pub colspan: usize,
    pub rowspan: usize,
}

/// The separator between the levels of a compound header cell (`Accidental Deaths / Rate`).
pub const HEADER_LEVEL_SEP: &str = " / ";

/// The one-row form of a multi-level header for a pipe table, which has no spans: each column
/// gets the text of every header cell over it, top level first, joined by
/// [`HEADER_LEVEL_SEP`]. A cell spanning several columns is repeated over each of them; a cell
/// spanning header rows counts once.
pub fn compound_header(head: &[Vec<HeadCell>], ncols: usize) -> Vec<String> {
    let mut out: Vec<Vec<&str>> = vec![Vec::new(); ncols];
    for level in head {
        for c in level {
            if c.text.is_empty() {
                continue;
            }
            for slot in out.iter_mut().skip(c.col).take(c.colspan) {
                slot.push(&c.text);
            }
        }
    }
    out.into_iter().map(|parts| parts.join(HEADER_LEVEL_SEP)).collect()
}

/// An HTML table whose header is a multi-level `head` (`<th>` with `colspan` and `rowspan`),
/// then the body rows, in the style of [`grid_html`].
pub fn head_html(head: &[Vec<HeadCell>], rows: &Grid) -> String {
    // the direction of the header's text and the body's, as the other table writers judge it
    let labels: Vec<String> = head.iter().flatten().map(|c| c.text.clone()).collect();
    let rtl = rows_rtl(std::iter::once(labels.as_slice()).chain(rows.iter().map(Vec::as_slice)));
    let esc = |x: &str| x.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let mut lines = vec![if rtl { "<table dir=\"rtl\">".to_string() } else { "<table>".to_string() }];
    let mut thead = String::from("<thead>");
    for level in head {
        let mut cells: Vec<String> = level
            .iter()
            .map(|c| {
                let mut tag = String::from("<th");
                if c.rowspan > 1 {
                    tag.push_str(&format!(" rowspan=\"{}\"", c.rowspan));
                }
                if c.colspan > 1 {
                    tag.push_str(&format!(" colspan=\"{}\"", c.colspan));
                }
                format!("{tag}>{}</th>", esc(&c.text))
            })
            .collect();
        if rtl {
            cells.reverse();
        }
        thead.push_str(&format!("<tr>{}</tr>", cells.concat()));
    }
    thead.push_str("</thead>");
    lines.push(thead);
    if !rows.is_empty() {
        lines.push("<tbody>".to_string());
        for r in rows {
            let cells: Vec<String> = r.iter().map(|c| format!("<td>{}</td>", esc(c))).collect();
            let cells = if rtl { cells.into_iter().rev().collect::<Vec<_>>() } else { cells };
            lines.push(format!("<tr>{}</tr>", cells.concat()));
        }
        lines.push("</tbody>".to_string());
    }
    lines.push("</table>".to_string());
    lines.join("\n")
}

/// (member line ids, table, bbox x0 y0 x1 y1)
pub type RuledTable = (Vec<usize>, Table, (f64, f64, f64, f64));

/// Characters without width or ink that some producers set around a sign or an amount.
const ZERO_WIDTH: [char; 5] = ['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}'];

/// A currency sign standing alone in its cell, before an amount in the next column.
fn sign_cell(t: &str) -> bool {
    matches!(strip(t).trim_matches(ZERO_WIDTH), "$" | "\u{20ac}" | "\u{a3}" | "\u{a5}" | "US$" | "C$" | "A$")
}

/// A column of nothing but currency signs (`$` set flush left in its cell, a gutter before the
/// amount it belongs to) goes into the amounts of the column after it, `$591`; the column is
/// left empty (and dropped with the other empty columns). Rows whose sign has no amount after it
/// keep the sign.
fn fold_sign_columns(grid: &mut Grid) {
    let n = grid.first().map_or(0, Vec::len);
    if grid.iter().any(|r| r.len() != n) {
        return;
    }
    for k in 0..n.saturating_sub(1) {
        let mut any = false;
        let only_signs = grid.iter().all(|r| {
            let t = strip(&r[k]);
            if t.is_empty() {
                return true;
            }
            any = true;
            sign_cell(t)
        });
        if !any || !only_signs || grid.iter().any(|r| !r[k].is_empty() && !marked_value(&r[k + 1])) {
            continue;
        }
        for r in grid.iter_mut() {
            if !r[k].is_empty() {
                let sign = std::mem::take(&mut r[k]);
                r[k + 1] = format!("{}{}", strip(&sign), strip(&r[k + 1]));
            }
        }
    }
}

/// The header levels of a grid whose cells are not drawn, from its text alone, for HTML output.
/// The rows above the first row of values are the header. Its row with the most labels names
/// the columns; a row with fewer labels spans them when its labels divide those columns evenly,
/// each label standing over its own share (`2009 | 2008` over `High | Low | High | Low`), and
/// a unit note cut by the gutters (`(In | thousands)`) is one cell over them all. A column of
/// currency signs is first folded into the amounts after it. Nothing changes unless a label
/// spans; rows whose labels neither match the columns nor divide them leave the grid as it was.
pub(crate) fn infer_header_levels(t: &mut Table, display: &mut Option<Grid>) {
    const MAX_HEADER: usize = 5;
    if t.spans.is_some() || !t.prose.is_empty() || t.rows.is_empty() {
        return;
    }
    let mut rows = t.rows.clone();
    // the cells as they will be shown: every change decided on `rows` is made to them too
    let mut shown = display.clone();
    match t.head.len() {
        0 if t.header_row => return,
        0 => {}
        // one level read by another path: its cells once each, the levels under it still in the body
        1 => {
            // several labels, one already spanning: that reading had the rules to go by
            if t.head[0].iter().filter(|c| !c.text.is_empty()).count() >= 2 && t.head[0].iter().any(|c| c.colspan >= 2)
            {
                return;
            }
            let mut top = vec![String::new(); rows[0].len()];
            for c in &t.head[0] {
                if let Some(slot) = top.get_mut(c.col) {
                    *slot = c.text.clone();
                }
            }
            if let Some(d) = &mut shown {
                d[0] = top.clone();
            }
            rows[0] = top;
        }
        _ => return,
    }
    let n = rows[0].len();
    if !(3..=64).contains(&n) || rows.len() < 4 || rows.iter().any(|r| r.len() != n) || t.cols.len() != n {
        return;
    }
    let value = |c: &String| numeric(c) && !year_label(c) && !c.contains('/');
    let data = |r: &Vec<String>| r[1..].iter().any(value);
    let Some(mut b) = rows.iter().position(data) else { return };
    // a label alone in the first column under the header's first row opens the body
    if let Some(section) = (1..b).find(|&i| !rows[i][0].is_empty() && rows[i][1..].iter().all(String::is_empty)) {
        b = section;
    }
    if !(2..=MAX_HEADER).contains(&b) || rows.len() < b + 2 {
        return;
    }
    // a unit note the gutters cut into several cells
    let mut note = vec![false; b];
    for (i, r) in rows[..b].iter_mut().enumerate() {
        let at: Vec<usize> = (1..n).filter(|&k| !r[k].is_empty()).collect();
        if at.len() < 2 {
            continue;
        }
        let text = at.iter().map(|&k| strip(&r[k])).collect::<Vec<_>>().join(" ");
        if text.starts_with('(')
            && text.ends_with(')')
            && text.matches('(').count() == 1
            && text.matches(')').count() == 1
        {
            for &k in &at[1..] {
                r[k].clear();
            }
            r[at[0]] = text;
            note[i] = true;
            if let Some(d) = &mut shown {
                let text = at.iter().map(|&k| strip(&d[i][k])).collect::<Vec<_>>().join(" ");
                for &k in &at[1..] {
                    d[i][k].clear();
                }
                d[i][at[0]] = text;
            }
        }
    }
    let mut cols = t.cols.clone();
    // currency signs in a column of their own, judged on the body alone
    let mut k = 1;
    while k + 1 < rows[0].len() {
        let body = &rows[b..];
        let signs = body.iter().filter(|r| sign_cell(&r[k])).count();
        let fold = signs > 0
            && body.iter().all(|r| r[k].is_empty() || (sign_cell(&r[k]) && marked_value(&r[k + 1])))
            && rows[..b].iter().all(|r| r[k].is_empty() || r[k + 1].is_empty());
        if fold {
            for grid in [Some(&mut rows), shown.as_mut()].into_iter().flatten() {
                for (i, r) in grid.iter_mut().enumerate() {
                    let cell = r.remove(k);
                    if i < b {
                        if !cell.is_empty() {
                            r[k] = cell;
                        }
                    } else if !cell.is_empty() {
                        r[k] = format!("{}{}", strip(&cell), strip(&r[k]));
                    }
                }
            }
            cols[k + 1].0 = cols[k].0;
            cols.remove(k);
        } else {
            k += 1;
        }
    }
    let n = cols.len();
    if n < 3 {
        {
            return;
        }
    }
    let filled = |r: &Vec<String>| (1..n).filter(|&k| !r[k].is_empty()).collect::<Vec<usize>>();
    let Some(leaf) = (0..b).filter(|&i| !note[i]).max_by_key(|&i| (filled(&rows[i]).len(), i)) else { return };
    let names = filled(&rows[leaf]);
    if names.len() < 2 {
        {
            return;
        }
    }
    let (first, last) = (names[0], names[names.len() - 1]);
    let lone_spans_all = t.head.len() == 1 || rows[leaf][0].is_empty();
    let mut head: Vec<Vec<HeadCell>> = Vec::new();
    let mut spanning = false;
    for (i, r) in rows[..b].iter().enumerate() {
        let at = filled(r);
        let one = |k: usize| HeadCell { text: r[k].clone(), col: k, colspan: 1, rowspan: 1 };
        let mut level = vec![one(0)];
        let even = at.len() >= 2 && names.len() % at.len() == 0 && names.len() / at.len() >= 2;
        if i == leaf || at.is_empty() || (at.len() == names.len() && !note[i]) {
            level.extend((1..n).map(one));
        } else if (note[i] || at.len() == 1)
            && (first..=last).contains(&at[0])
            // a lone label over columns that also name the first column may cover only some of them
            && (note[i] || lone_spans_all)
        {
            level.extend((1..first).map(one));
            level.push(HeadCell { text: r[at[0]].clone(), col: first, colspan: last - first + 1, rowspan: 1 });
            level.extend((last + 1..n).map(one));
            spanning = true;
        } else if even && i < leaf {
            let g = names.len() / at.len();
            if !at.iter().enumerate().all(|(j, k)| (names[j * g]..=names[(j + 1) * g - 1]).contains(k)) {
                {
                    return;
                }
            }
            level.extend((1..first).map(one));
            for (j, &k) in at.iter().enumerate() {
                // each share runs up to the next one's first column
                let start = names[j * g];
                let end = if j + 1 < at.len() { names[(j + 1) * g] } else { last + 1 };
                level.push(HeadCell { text: r[k].clone(), col: start, colspan: end - start, rowspan: 1 });
            }
            level.extend((last + 1..n).map(one));
            spanning = true;
        } else {
            {
                return;
            }
        }
        head.push(level);
    }
    if !spanning {
        {
            return;
        }
    }
    let mut grid = vec![compound_header(&head, n)];
    grid.extend(rows.drain(b..));
    t.rows = grid;
    t.cols = cols;
    if let Some(mut d) = shown {
        // the same cells, with the text as shown: each level's cells start at their own columns,
        // but a spanning label was read from the column it stood in
        for (i, level) in head.iter_mut().enumerate() {
            for c in level.iter_mut() {
                let from = (c.col..c.col + c.colspan).find(|&k| !d[i][k].is_empty()).unwrap_or(c.col);
                c.text = d[i][from].clone();
            }
        }
        let mut grid = vec![compound_header(&head, n)];
        grid.extend(d.drain(b..));
        *display = Some(grid);
    }
    t.head = head;
    t.header_row = true;
}

/// One cell of a drawn grid: its first and last row, then its first and last column.
pub(crate) type CellRect = (usize, usize, usize, usize);

/// Fold the mark columns of a drawn grid. A currency sign, or the `%` or `)` closing an amount,
/// drawn in a cell of its own beside the amount (rows without the mark draw one cell over both):
/// the two columns are one. A drawn column with no marks retains its own geometry,
/// even beside numeric cells. Cells, texts (and `display`, their decorated copies) and the column count are
/// updated; returns the column edges removed, each an index among the edges left at that step
/// (edge `c` opens column `c`). `None` when the budget runs out.
pub(crate) fn fold_mark_tracks(
    rects: &mut Vec<CellRect>,
    texts: &mut Vec<String>,
    mut display: Option<&mut Vec<String>>,
    nc: &mut usize,
    nr: usize,
    budget: &mut Budget,
) -> Option<Vec<usize>> {
    let mut removed = Vec::new();
    while *nc > 2 {
        let n = *nc;
        if !budget.spend(rects.len().saturating_mul(2 * n) + n * nr) {
            return None;
        }
        let mut owner = vec![usize::MAX; n * nr];
        for (i, q) in rects.iter().enumerate() {
            for r in q.0..=q.1 {
                for c in q.2..=q.3 {
                    owner[r * n + c] = i;
                }
            }
        }
        let mut fold: Option<(usize, bool, Vec<(usize, usize)>)> = None;
        'tracks: for c in 0..n {
            for after in [true, false] {
                if (after && c + 1 >= n) || (!after && c == 0) {
                    continue;
                }
                let beside = if after { c + 1 } else { c - 1 };
                let (mut marks, mut pairs, mut ok) = (0, Vec::new(), true);
                for (i, q) in rects.iter().enumerate() {
                    if q.2 > c || q.3 < c {
                        continue;
                    }
                    if q.2 < c || q.3 > c {
                        // a cell over this column reaches over the one beside it too
                        ok &= q.2 <= beside && q.3 >= beside;
                    } else {
                        let t = strip(&texts[i]);
                        let mark = if after { sign_cell(t) } else { closing_cell(t) };
                        let j = owner[q.0 * n + beside];
                        ok &= j != usize::MAX && (t.is_empty() || mark) && {
                            let w = rects[j];
                            w.0 == q.0
                                && w.1 == q.1
                                && (if after { w.2 == beside } else { w.3 == beside })
                                && !(mark && !marked_value(&texts[j]))
                        };
                        marks += usize::from(mark);
                        pairs.push((i, j));
                    }
                    if !ok {
                        break;
                    }
                }
                if ok && marks > 0 {
                    fold = Some((c, after, pairs));
                    break 'tracks;
                }
            }
        }
        let Some((c, after, pairs)) = fold else { break };
        let mut dead = vec![false; rects.len()];
        for (i, j) in pairs {
            dead[i] = true;
            for grid in [Some(&mut *texts), display.as_deref_mut()].into_iter().flatten() {
                let mark = std::mem::take(&mut grid[i]);
                grid[j] = if after { format!("{mark}{}", grid[j]) } else { format!("{}{mark}", grid[j]) };
            }
        }
        let shift = |t: usize| if t > c || (!after && t == c) { t - 1 } else { t };
        let mut keep = dead.iter().map(|d| !d);
        rects.retain(|_| keep.next().unwrap());
        for grid in [Some(&mut *texts), display.as_deref_mut()].into_iter().flatten() {
            let mut keep = dead.iter().map(|d| !d);
            grid.retain(|_| keep.next().unwrap());
        }
        for q in rects.iter_mut() {
            *q = (q.0, q.1, shift(q.2), shift(q.3));
        }
        removed.push(if after { c + 1 } else { c });
        *nc -= 1;
    }
    Some(removed)
}

/// An amount, a percentage or a dash standing for none: a table value, not a label or a year.
fn amount_cell(t: &str) -> bool {
    let t = strip(t);
    if matches!(t, "-" | "\u{2014}" | "\u{2013}") {
        return true;
    }
    let mut digits = 0;
    let plain = t.chars().all(|c| {
        digits += usize::from(c.is_ascii_digit());
        c.is_ascii_digit()
            || matches!(
                c,
                '$' | '%'
                    | '('
                    | ')'
                    | ','
                    | '.'
                    | '-'
                    | ' '
                    | '\u{2014}'
                    | '\u{2013}'
                    | '\u{20ac}'
                    | '\u{a3}'
                    | '\u{a5}'
            )
    });
    plain && digits > 0 && !year_label(t)
}

/// What a currency sign or a closing mark in a cell of its own belongs to: digits, or a dash
/// standing for none. A sign beside words (`$ | Canada`) is a cell of its own.
fn marked_value(t: &str) -> bool {
    let t = strip(t);
    // A dash standing for zero can share its cell with the next currency sign.
    let mut parts = t.split_whitespace();
    (matches!(parts.next(), Some("-" | "—" | "–"))
        && parts.all(|part| sign_cell(part) || matches!(part, "-" | "—" | "–")))
        || (t.bytes().any(|b| b.is_ascii_digit()) && !t.chars().any(char::is_alphabetic))
}

/// A mark closing an amount from a cell of its own: `%`, or the `)` of a negative.
fn closing_cell(t: &str) -> bool {
    matches!(strip(t), "%" | ")" | "%)" | ")%")
}

/// An amount printed with its currency sign, bracket or `%` set apart from its digits (`$ 43,006`,
/// `18 %`, `( 1,033 )`, `\u{2014} %`), as one token; `None` for anything else, or already tight.
fn tight_amount(t: &str) -> Option<String> {
    let t = strip(t);
    let opens = |c: char| matches!(c, '$' | '(' | '\u{20ac}' | '\u{a3}' | '\u{a5}');
    let (mut value, mut gap) = (false, false);
    for c in t.chars() {
        value |= c.is_ascii_digit() || matches!(c, '\u{2014}' | '\u{2013}');
        gap |= c == ' ';
        if !(c.is_ascii_digit() || opens(c) || matches!(c, '%' | ')' | ',' | '.' | '-' | ' ' | '\u{2014}' | '\u{2013}'))
        {
            return None;
        }
    }
    if !value || !gap {
        return None;
    }
    let chars: Vec<char> = t.chars().collect();
    let mut out = String::with_capacity(t.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' && (chars[..i].last().is_some_and(|&a| opens(a)) || matches!(chars.get(i + 1), Some('%' | ')'))) {
            continue;
        }
        out.push(c);
    }
    // two numbers in one cell are left as printed
    (!out.contains(' ')).then_some(out)
}

/// Close up the amounts of a grid's value columns for HTML output: a sign or a `%` set apart
/// from its digits inside the cell goes against them, as `tidy_amount_columns` joins the ones
/// the gutters cut off. The cells shown change with the plain ones.
pub(crate) fn tighten_amounts(t: &mut Table, header: &mut Option<Vec<String>>, display: &mut Option<Grid>) {
    if !t.prose.is_empty() {
        return;
    }
    for (i, row) in t.rows.iter_mut().enumerate() {
        for (k, cell) in row.iter_mut().enumerate().skip(1) {
            // (zero-width characters set around a sign or an amount are no part of it)
            let bare = strip(cell).trim_matches(ZERO_WIDTH);
            if bare.len() != cell.len() && (sign_cell(bare) || amount_cell(bare)) {
                let bare = bare.to_string();
                if let Some(shown) = display.as_mut().and_then(|d| d.get_mut(i)).and_then(|r| r.get_mut(k))
                    && *shown == *cell
                {
                    *shown = bare.clone();
                }
                *cell = bare;
            }
            let Some(tight) = tight_amount(cell) else { continue };
            if let Some(shown) = display.as_mut().and_then(|d| d.get_mut(i)).and_then(|r| r.get_mut(k))
                && let Some(same) = tight_amount(shown)
            {
                *shown = same;
            }
            *cell = tight;
        }
    }
    for cell in header.iter_mut().flatten().skip(1) {
        if let Some(tight) = tight_amount(cell) {
            *cell = tight;
        }
    }
}

/// The columns of a text-read grid as a filing's amounts are meant, for HTML output. A currency
/// sign printed flush left of its column and a `%` or `)` printed after its amount are cut off by
/// the gutters, and a row without the sign may put its amount in the sign's column: such a
/// column goes into the amounts beside it (`$6,188`, `21.0%`). Two neighbouring columns of
/// amounts that no row fills both of are one column. Columns left empty are dropped. Only columns
/// after the first are touched, and only where every row agrees.
pub(crate) fn tidy_amount_columns(t: &mut Table, header: &mut Option<Vec<String>>, display: &mut Option<Grid>) {
    // every pass below reads each cell of each column: wide or long grids are left as they are
    const MAX_COLS: usize = 48;
    const MAX_CELLS: usize = 40_000;
    if t.spans.is_some() || !t.prose.is_empty() || !t.head.is_empty() || t.rows.len() < 2 {
        return;
    }
    let n = t.rows[0].len();
    if !(3..=MAX_COLS).contains(&n)
        || t.rows.len().saturating_mul(n) > MAX_CELLS
        || t.rows.iter().any(|r| r.len() != n)
        || header.as_ref().is_some_and(|h| h.len() != n)
    {
        return;
    }
    let titled = header.is_some();
    let mut rows = t.rows.clone();
    // the cells as they will be shown: every fold decided on `rows` is made to them too
    let mut shown = display.clone();
    if let Some(h) = header.take() {
        if let Some(d) = &mut shown {
            d.insert(0, h.clone());
        }
        rows.insert(0, h);
    }
    let mut cols = (t.cols.len() == n).then(|| t.cols.clone());
    let empty = |c: &String| strip(c).is_empty();
    let mut changed = false;
    loop {
        let n = rows[0].len();
        if n < 3 {
            break;
        }
        // (the column removed, the column its cells went into)
        let mut fold: Option<(usize, usize)> = None;
        for k in 1..n {
            // a sign before its amount, or the amount itself where the row has no sign
            if k + 1 < n
                && rows.iter().any(|r| sign_cell(&r[k]))
                && rows.iter().all(|r| {
                    empty(&r[k])
                        || (sign_cell(&r[k]) && marked_value(&r[k + 1]))
                        || (!sign_cell(&r[k]) && empty(&r[k + 1]))
                })
            {
                fold = Some((k, k + 1));
                break;
            }
            if k >= 2
                && rows.iter().any(|r| closing_cell(&r[k]))
                && rows.iter().all(|r| {
                    empty(&r[k])
                        || (closing_cell(&r[k]) && marked_value(&r[k - 1]))
                        || (!closing_cell(&r[k]) && empty(&r[k - 1]))
                })
            {
                fold = Some((k, k - 1));
                break;
            }
            // one column for the rows that carry the sign, one for those that do not
            let signed = |j: usize| {
                let mut cells = rows.iter().map(|r| strip(&r[j])).filter(|c| amount_cell(c)).peekable();
                cells.peek().is_some() && cells.all(|c| c.chars().next().is_some_and(|c| sign_cell(&c.to_string())))
            };
            let unsigned = |j: usize| {
                let mut cells = rows.iter().map(|r| strip(&r[j])).filter(|c| amount_cell(c)).peekable();
                cells.peek().is_some() && cells.all(|c| !c.chars().next().is_some_and(|c| sign_cell(&c.to_string())))
            };
            // or one for the dashes that stand for none, centred, beside the right-aligned amounts
            let dash = |c: &str| matches!(c, "-" | "\u{2014}" | "\u{2013}");
            let dashes = |j: usize, want: bool| {
                let mut cells = rows.iter().map(|r| strip(&r[j])).filter(|c| amount_cell(c)).peekable();
                cells.peek().is_some() && cells.all(|c| dash(c) == want)
            };
            if k + 1 < n
                && rows.iter().all(|r| empty(&r[k]) || empty(&r[k + 1]))
                && ((signed(k) && unsigned(k + 1))
                    || (unsigned(k) && signed(k + 1))
                    || (dashes(k, true) && dashes(k + 1, false))
                    || (dashes(k, false) && dashes(k + 1, true)))
            {
                fold = Some((k, k + 1));
                break;
            }
            if rows.iter().all(|r| empty(&r[k])) {
                fold = Some((k, if k + 1 < n { k + 1 } else { k - 1 }));
                break;
            }
        }
        let Some((k, into)) = fold else { break };
        for r in rows.iter_mut().chain(shown.iter_mut().flatten()) {
            let cell = r.remove(k);
            let j = if into > k { into - 1 } else { into };
            let cell = strip(&cell);
            if cell.is_empty() {
                continue;
            }
            let other = strip(&r[j]).to_string();
            r[j] = if other.is_empty() {
                cell.to_string()
            } else if into > k {
                format!("{cell}{other}")
            } else {
                format!("{other}{cell}")
            };
        }
        if let Some(cols) = &mut cols {
            let (a, b) = cols[k];
            let j = if into > k { into - 1 } else { into };
            cols.remove(k);
            cols[j] = (cols[j].0.min(a), cols[j].1.max(b));
        }
        changed = true;
    }
    if titled {
        *header = Some(rows.remove(0));
        if let Some(d) = &mut shown {
            d.remove(0);
        }
    }
    if changed {
        *display = shown;
        t.rows = rows;
        if let Some(cols) = cols {
            t.cols = cols;
        } else {
            t.cols.clear();
        }
    }
}

/// Two columns of amounts under one header label that no row fills both of are one column, for
/// HTML output: an amount in brackets or with a `%` hangs past the others' edge, and the gutters
/// gave it a column of its own (`2006` over `6,740.9 |` and `| (58.8)`). The header's levels
/// and the cells shown change with the plain ones.
pub(crate) fn merge_split_amount_columns(t: &mut Table, display: &mut Option<Grid>) {
    if t.spans.is_some() || !t.prose.is_empty() || t.head.is_empty() || !t.header_row || t.rows.len() < 3 {
        return;
    }
    let mut k = 1;
    loop {
        let n = t.rows[0].len();
        if !(3..=48).contains(&n) || k + 1 >= n || t.rows.iter().any(|r| r.len() != n) || t.cols.len() != n {
            return;
        }
        let cells = || t.head.iter().flatten();
        let body = &t.rows[1..];
        let filled = |j: usize| body.iter().filter(|r| !strip(&r[j]).is_empty()).count();
        // Sparse debit and credit columns can alternate too. Require a nearby track
        // and a closing mark that could have shifted the right edge.
        let (left, right) = (t.cols[k], t.cols[k + 1]);
        // Statement tracks touch even across wide gutters. Compare their right
        // edges directly, allowing up to two typical printed marks (18 pt).
        let merge = (right.1 - left.1).abs() <= 18.0
            && cells().any(|c| c.col == k && c.colspan == 2 && !c.text.is_empty())
            && body.iter().any(|r| r[k..=k + 1].iter().any(|v| strip(v).ends_with([')', '%'])))
            && !cells().any(|c| c.col == k + 1)
            && !cells().any(|c| c.col == k && c.colspan == 1 && !c.text.is_empty())
            && filled(k) > 0
            && filled(k + 1) > 0
            && body.iter().all(|r| {
                let (a, b) = (strip(&r[k]), strip(&r[k + 1]));
                (a.is_empty() || b.is_empty()) && [a, b].iter().all(|c| c.is_empty() || amount_cell(c))
            });
        if !merge {
            k += 1;
            continue;
        }
        for level in t.head.iter_mut() {
            level.retain(|c| !(c.col == k && c.colspan == 1));
            for c in level.iter_mut() {
                if c.col <= k && k < c.col + c.colspan {
                    c.colspan -= 1;
                } else if c.col > k {
                    c.col -= 1;
                }
            }
        }
        for grid in [Some(&mut t.rows), display.as_mut()].into_iter().flatten() {
            for r in grid.iter_mut().skip(1) {
                let cell = r.remove(k);
                if !strip(&cell).is_empty() {
                    r[k] = cell;
                }
            }
            if let Some(top) = grid.first_mut() {
                *top = compound_header(&t.head, n - 1);
            }
        }
        let (a, _) = t.cols.remove(k);
        t.cols[k].0 = t.cols[k].0.min(a);
    }
}

/// Join a row label that wraps above its amounts into its row: a row holding only a label of
/// three words or more, right above a row whose label starts in lower case and that has amounts
/// (`Amortization losses recognized as a component of` over `income tax expense | (1,033)`).
/// Words of the label the gutters carried into the next columns come back into it.
pub(crate) fn fold_label_wraps(t: &mut Table, titled: bool, display: &mut Option<Grid>) {
    if t.spans.is_some() || !t.prose.is_empty() || !t.head.is_empty() || t.rows.len() < 3 {
        return;
    }
    let n = t.rows[0].len();
    if n < 2 || t.rows.iter().any(|r| r.len() != n) {
        return;
    }
    let lower = |c: &str| strip(c).chars().next().is_some_and(|c| c.is_lowercase());
    // the body starts at the first row with an amount. A row above it that names other columns is
    // the header, or may be (`Item | Count | Cost` over `widgets | 2 | 10`): no row takes it in
    let Some(first) = t.rows.iter().position(|r| r[1..].iter().any(|c| amount_cell(c))) else { return };
    let header = usize::from(t.header_row && !titled);
    let join = |above: &[String], row: &[String]| {
        let label: Vec<&str> = above.iter().map(|c| strip(c)).filter(|c| !c.is_empty()).collect();
        format!("{} {}", label.join(" "), strip(&row[0]))
    };
    let mut i = t.rows.len() - 1;
    while i > header {
        let (above, row) = (&t.rows[i - 1], &t.rows[i]);
        let label: Vec<&str> = above.iter().map(|c| strip(c)).filter(|c| !c.is_empty()).collect();
        let text = label.join(" ");
        let wraps = !strip(&above[0]).is_empty()
            && label.len() < n
            && (i > first + 1 || above[1..].iter().all(|c| strip(c).is_empty()))
            && lower(&row[0])
            && !lower(&above[0])
            && row[1..].iter().any(|c| amount_cell(c))
            && !above[1..].iter().any(|c| c.bytes().any(|b| b.is_ascii_digit()))
            && text.split_whitespace().count() >= 3
            && !text.ends_with(':')
            && !text.ends_with('.');
        if wraps {
            if let Some(d) = display {
                d[i][0] = join(&d[i - 1], &d[i]);
                d[i - 1].clear();
            }
            t.rows[i][0] = join(&t.rows[i - 1], &t.rows[i]);
            // Mark the consumed row and skip it. A joined label starts with the
            // non-lowercase prefix, so it cannot take a second prefix.
            t.rows[i - 1].clear();
            i = i.saturating_sub(2);
        } else {
            i -= 1;
        }
    }
    // All input rows had n >= 2 cells. Compact both grids once.
    t.rows.retain(|r| !r.is_empty());
    if let Some(d) = display {
        d.retain(|r| !r.is_empty());
    }
}

/// The header of a text-read grid whose labels are stacked on several lines (`December 31,` over
/// `2025`), for HTML output: the rows above the first row of amounts, two to five of them, at most
/// one naming the first column, become one header row, each column's lines joined top to bottom.
/// A label alone in the first column under the first row opens the body. Grids that already have
/// a header are left alone.
pub(crate) fn stack_header(t: &mut Table, display: &mut Option<Grid>) {
    if t.spans.is_some() || !t.prose.is_empty() || !t.head.is_empty() || t.header_row || t.rows.len() < 4 {
        return;
    }
    let n = t.rows[0].len();
    if n < 2 || t.rows.iter().any(|r| r.len() != n) {
        return;
    }
    let Some(mut b) = t.rows.iter().position(|r| r[1..].iter().any(|c| amount_cell(c))) else { return };
    if let Some(section) = (1..b).find(|&i| !t.rows[i][0].is_empty() && t.rows[i][1..].iter().all(String::is_empty)) {
        b = section;
    }
    if !(2..=5).contains(&b) || t.rows.len() < b + 2 {
        return;
    }
    let head = &t.rows[..b];
    if head.iter().filter(|r| !strip(&r[0]).is_empty()).count() > 1
        || head.iter().flatten().any(|c| char_len(c) > 60)
        || head.iter().any(|r| r[1..].iter().all(|c| strip(c).is_empty()) && strip(&r[0]).is_empty())
    {
        return;
    }
    let merge = |head: &[Vec<String>]| -> Vec<String> {
        (0..n)
            .map(|k| head.iter().map(|r| strip(&r[k])).filter(|c| !c.is_empty()).collect::<Vec<_>>().join(" "))
            .collect()
    };
    let merged = merge(head);
    // every value column named, by its own lines: labels that repeat stand under labels
    // spanning them, which the text alone does not place
    let repeats = |r: &[String]| {
        let mut seen = std::collections::HashSet::new();
        r.iter().map(|c| strip(c)).filter(|c| !c.is_empty()).any(|c| !seen.insert(c))
    };
    if merged[1..].iter().any(String::is_empty) || repeats(&merged[1..]) || repeats(&head[b - 1][1..]) {
        return;
    }
    if let Some(d) = display {
        let shown = merge(&d[..b]);
        d.splice(..b, [shown]);
    }
    t.rows.splice(..b, [merged]);
    t.header_row = true;
}

/// Drop the columns no row fills, keeping the intervals of the others.
pub(crate) fn keep_filled(mut grid: Grid, cols: &[(f64, f64)], header_row: bool) -> Table {
    fold_sign_columns(&mut grid);
    let keep: Vec<usize> = (0..cols.len()).filter(|&i| grid.iter().any(|row| !row[i].is_empty())).collect();
    let rows = grid.into_iter().map(|row| keep.iter().map(|&i| row[i].clone()).collect()).collect();
    Table {
        rows,
        spans: None,
        cols: keep.iter().map(|&i| cols[i]).collect(),
        sparse: false,
        header_row,
        head: Vec::new(),
        band_header: false,
        prose: Vec::new(),
        even_spans: false,
    }
}

/// The column of a word's midpoint, as `build_grid` has always chosen it: the first column
/// whose interval (1 point of slack each side) holds it, else the first column with the nearest
/// centre. Columns from `gutter_columns` and ruled tables are finite and ordered (each ends
/// where or before the next starts), so both are binary searches; any other column list takes
/// the linear scans.
struct ColumnLookup<'a> {
    cols: &'a [(f64, f64)],
    centers: Option<Vec<f64>>,
}

impl<'a> ColumnLookup<'a> {
    fn new(cols: &'a [(f64, f64)]) -> Self {
        let ordered = cols.iter().all(|&(a, b)| a.is_finite() && b.is_finite() && a <= b)
            && cols.windows(2).all(|w| w[0].1 <= w[1].0);
        let centers = ordered.then(|| cols.iter().map(|&(a, b)| (a + b) / 2.0).collect());
        ColumnLookup { cols, centers }
    }

    fn column(&self, mid: f64) -> usize {
        let cols = self.cols;
        let Some(centers) = &self.centers else {
            if let Some(k) = cols.iter().position(|&(a, b)| a - 1.0 <= mid && mid <= b + 1.0) {
                return k;
            }
            let d = |i: usize| ((cols[i].0 + cols[i].1) / 2.0 - mid).abs();
            let mut best = 0;
            for i in 1..cols.len() {
                if d(i) < d(best) {
                    best = i;
                }
            }
            return best;
        };
        // b + 1 ascends, so the first column that can hold mid is the first with mid <= b + 1;
        // if that one starts after mid, every later one does too
        let k = cols.partition_point(|&(_, b)| b + 1.0 < mid);
        if k < cols.len() && cols[k].0 - 1.0 <= mid {
            return k;
        }
        // centres ascend: the nearest is just below or at/above mid; ties go to the left (lower
        // index), and right of mid the first is the nearest
        let j = centers.partition_point(|&c| c < mid);
        let right = (j < centers.len()).then(|| (j, (centers[j] - mid).abs()));
        // left of mid the distance never grows toward mid (rounded subtraction is monotonic), so
        // the columns as near as the nearest form one block ending at j - 1: take its first,
        // as the linear scan does (far from the columns, many distances round to one value)
        let left = (j > 0).then(|| {
            let dl = (centers[j - 1] - mid).abs();
            (centers[..j].partition_point(|&c| (c - mid).abs() > dl), dl)
        });
        match (left, right) {
            (Some((l, dl)), Some((r, dr))) => {
                if dr < dl {
                    r
                } else {
                    l
                }
            }
            (Some((l, _)), None) => l,
            (None, Some((r, _))) => r,
            (None, None) => 0,
        }
    }
}

pub fn build_grid(rows: &[Row], cols: &[(f64, f64)], p: &Params) -> Table {
    if cols.is_empty() {
        return Table::default();
    }
    if p.gutter_header_spans
        && let Some(t) = spanned_header_grid(rows, cols, p)
    {
        return t;
    }
    let (grid, header_row) = build_grid_full(rows, cols, p);
    keep_filled(grid, cols, header_row)
}

/// A year standing as a column label (`2025`, `2025⁽¹⁾`), not a value.
fn year_label(t: &str) -> bool {
    let d: String = strip(t).chars().take_while(char::is_ascii_digit).collect();
    d.len() == 4 && (d.starts_with("19") || d.starts_with("20")) && strip(t).len() <= d.len() + 6
}

/// A gutter table whose header has labels set over several columns (`Women` over
/// `Number | %`): the header as levels, upper labels spanning the columns whose own labels
/// stand under them, and the body read from the rows below. A label spans the columns it is
/// the nearest label of in its row, that have a label of their own in the header rows below
/// and none in its row, trimmed until it is centred over them. `None` when no label spans
/// (the grid is then built as before), when the header cannot be told from the body, or when
/// a line as wide as the table (a title) stands in the header.
fn spanned_header_grid(rows: &[Row], cols: &[(f64, f64)], p: &Params) -> Option<Table> {
    const MAX_HEADER: usize = 5;
    let n = cols.len();
    // each label is weighed against each column and each other label of its row
    if !(3..=64).contains(&n) || rows.len() < 4 {
        {
            return None;
        }
    }
    let lookup = ColumnLookup::new(cols);
    let mid = |c: &Line| (c.x0 + c.x1) / 2.0;
    let centre = |a: usize, b: usize| (cols[a].0 + cols[b].1) / 2.0;
    let data =
        |r: &Row| r.cells.iter().any(|c| lookup.column(mid(c)) >= 1 && numeric(c.text()) && !year_label(c.text()));
    let first_data = rows.iter().position(data);
    let limit = first_data.unwrap_or(rows.len() - 2).min(MAX_HEADER).min(rows.len() - 2);
    if limit < 2 {
        {
            return None;
        }
    }
    let width = cols[n - 1].1 - cols[0].0;
    // Each header fragment is compared with its siblings, even if several share a column.
    if rows[..limit].iter().any(|r| r.cells.len() > 128) {
        return None;
    }
    // (row, first column, columns, text)
    let mut spanners: Vec<(usize, usize, usize, String)> = Vec::new();
    let home: Vec<Vec<usize>> =
        rows[..limit].iter().map(|r| r.cells.iter().map(|c| lookup.column(mid(c))).collect()).collect();
    for i in 0..limit {
        let r = &rows[i];
        // a title or a sentence across the table is not a header level
        if r.cells.len() == 1 && r.cells[0].x1 - r.cells[0].x0 > 0.8 * width {
            {
                return None;
            }
        }
        // the header rows a label's columns keep their own labels in
        let below = if first_data.is_some() { i + 1..limit.min(i + 3) } else { i + 1..limit.min(i + 2) };
        let leaf = |k: usize| below.clone().any(|j| home[j].contains(&k));
        for (ci, c) in r.cells.iter().enumerate() {
            let m = mid(c);
            let mine = |k: usize| {
                let x = centre(k, k);
                let d = (x - m).abs();
                leaf(k)
                    && !home[i].iter().enumerate().any(|(cj, &kj)| cj != ci && kj == k)
                    && !r.cells.iter().enumerate().any(|(cj, o)| cj != ci && (x - mid(o)).abs() < d)
            };
            let k0 = home[i][ci];
            // a line of a column's own label: inside the column and set as its text is
            let (ca, cb) = cols[k0];
            if c.x0 >= ca - 1.0
                && c.x1 <= cb + 1.0
                && ((c.x0 - ca).abs() <= 2.0 || (c.x1 - cb).abs() <= 2.0 || (m - centre(k0, k0)).abs() <= 2.0)
            {
                continue;
            }
            let Some(anchor) =
                [Some(k0), k0.checked_sub(1), (k0 + 1 < n).then_some(k0 + 1)].into_iter().flatten().find(|&k| mine(k))
            else {
                continue;
            };
            let (mut a, mut b) = (anchor, anchor);
            while a > 0 && mine(a - 1) {
                a -= 1;
            }
            while b + 1 < n && mine(b + 1) {
                b += 1;
            }
            // trim the far end until the label is centred over what is left
            while b > a {
                let w = cols[b].1 - cols[a].0;
                let off = m - centre(a, b);
                if off.abs() <= pmax(4.0, 0.08 * w) {
                    break;
                }
                if off > 0.0 {
                    a += 1;
                } else {
                    b -= 1;
                }
            }
            if b > a && !r.wraps.iter().any(|(slot, _)| *slot == ci) {
                spanners.push((i, a, b - a + 1, strip(c.text()).to_string()));
            }
        }
    }
    let last = spanners.iter().map(|s| s.0).max()?;
    let b = match first_data {
        Some(d) if d <= last + 4 => d,
        Some(_) => return None,
        None => last + 2,
    };
    if b > MAX_HEADER || b + 2 > rows.len() || spanners.iter().any(|s| s.0 + 1 >= b) {
        {
            return None;
        }
    }
    // the labels of the columns themselves: the header rows without the spanning cells
    let mut own: Vec<Row> = Vec::new();
    for (i, r) in rows[..b].iter().enumerate() {
        let drop: Vec<usize> = (0..r.cells.len())
            .filter(|&ci| {
                spanners
                    .iter()
                    .any(|s| s.0 == i && home[i][ci] >= s.1.saturating_sub(1) && strip(r.cells[ci].text()) == s.3)
            })
            .collect();
        if drop.is_empty() {
            own.push(r.clone());
            continue;
        }
        if !r.wraps.is_empty() {
            {
                return None;
            }
        }
        let mut r = r.clone();
        r.cells = r.cells.iter().enumerate().filter(|(ci, _)| !drop.contains(ci)).map(|(_, c)| c.clone()).collect();
        if !r.cells.is_empty() {
            own.push(r);
        }
    }
    let (labels, _) = build_grid_full(&own, cols, p);
    let label: Vec<String> = (0..n)
        .map(|k| labels.iter().map(|r| strip(&r[k])).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
        .collect();
    // every spanning label keeps at least two labelled columns under it
    if spanners.iter().any(|s| (s.1..s.1 + s.2).filter(|&k| !label[k].is_empty()).count() < 2) {
        {
            return None;
        }
    }
    let mut levels: Vec<usize> = spanners.iter().map(|s| s.0).collect();
    levels.sort_unstable();
    levels.dedup();
    let nlev = levels.len() + 1;
    let cover = |l: usize, k: usize| spanners.iter().find(|s| s.0 == levels[l] && (s.1..s.1 + s.2).contains(&k));
    // the first level a column's own label can stand at: under its deepest spanning label
    let top = |k: usize| (0..levels.len()).rfind(|&l| cover(l, k).is_some()).map_or(0, |l| l + 1);
    let mut head: Vec<Vec<HeadCell>> = vec![Vec::new(); nlev];
    for (l, level) in head.iter_mut().enumerate() {
        let mut k = 0;
        while k < n {
            if l < levels.len()
                && let Some(s) = cover(l, k)
            {
                level.push(HeadCell { text: s.3.clone(), col: s.1, colspan: s.2, rowspan: 1 });
                k = s.1 + s.2;
                continue;
            }
            if top(k) == l {
                level.push(HeadCell { text: label[k].clone(), col: k, colspan: 1, rowspan: nlev - l });
            } else if top(k) > l {
                level.push(HeadCell { text: String::new(), col: k, colspan: 1, rowspan: 1 });
            }
            k += 1;
        }
    }
    let (body, _) = build_grid_full(&rows[b..], cols, p);
    if body.len() < 2 {
        {
            return None;
        }
    }
    let mut grid = vec![compound_header(&head, n)];
    grid.extend(body);
    fold_sign_columns(&mut grid);
    let keep: Vec<usize> = (0..n).filter(|&i| grid.iter().any(|r| !r[i].is_empty())).collect();
    if keep.len() < n && spanners.iter().any(|s| keep.iter().filter(|k| (s.1..s.1 + s.2).contains(k)).count() < 2) {
        {
            return None;
        }
    }
    let mut t = keep_filled(grid, cols, true);
    if t.cols.len() != keep.len() {
        {
            return None;
        }
    }
    t.head = keep_head(head, &keep);
    Some(t)
}

/// [`build_grid`] before its empty columns are dropped: the grid over every column, and whether
/// its first row is a stacked header.
fn build_grid_full(rows: &[Row], cols: &[(f64, f64)], p: &Params) -> (Grid, bool) {
    let lookup = ColumnLookup::new(cols);
    let column = |w: &Word| lookup.column((w.x0 + w.x1) / 2.0);
    let multi: Vec<&Row> = rows.iter().filter(|r| r.multi).collect();
    // from the last line of a row (its baseline unless lines were folded into it)
    let pitches: Vec<f64> = multi.windows(2).map(|w| w[1].base - w[0].last).collect();
    let pitch = if pitches.is_empty() { None } else { Some(median(pitches)) };
    let mut grid: Grid = Vec::new();
    // per grid row: the baselines of its first and last visual rows, and its size
    let mut spans: Vec<(f64, f64, f64)> = Vec::new();
    let mut prev: Option<&Row> = None;
    for r in rows {
        let mut cells: Vec<Vec<Word>> = vec![Vec::new(); cols.len()];
        for c in &r.cells {
            let mut prev: Option<usize> = None;
            // a number in scientific notation (`3.3 · 10^18`, centred across two columns) stays
            // together, in the column of its middle
            let whole = (p.numeric_column_split && scientific(c)).then(|| lookup.column((c.x0 + c.x1) / 2.0));
            for w in &c.words {
                // a citation after a name in the same cell stays with the name
                let k = match prev {
                    _ if whole.is_some() => whole.unwrap_or(0),
                    Some(k) if p.numeric_column_split && citation(&w.text) => k,
                    _ => column(w),
                };
                cells[k].push(w.clone());
                prev = Some(k);
            }
        }
        let math_cells: Vec<bool> = cells.iter().map(|ws| !ws.is_empty() && ws.iter().all(|w| w.math_font)).collect();
        let mut texts: Vec<String> = cells.into_iter().map(line_text).collect();
        // wrapped lines folded into the row: each line's words in a column go on after the
        // column's text, as the lines of a paragraph do
        for (slot, c) in &r.wraps {
            let mut parts: Vec<Vec<Word>> = vec![Vec::new(); cols.len()];
            // a word between columns stays in the column of the cell it continues
            let home = r.cells[*slot].words.first().map_or(0, column);
            for w in &c.words {
                let mid = (w.x0 + w.x1) / 2.0;
                let k = lookup.column(mid);
                let k = if cols[k].0 - 1.0 <= mid && mid <= cols[k].1 + 1.0 { k } else { home };
                parts[k].push(w.clone());
            }
            for (k, ws) in parts.into_iter().enumerate() {
                if !ws.is_empty() {
                    crate::prose::append_line(&mut texts[k], &line_text(ws), p);
                }
            }
        }
        let filled = texts.iter().filter(|x| !x.is_empty()).count();
        if let (Some(last), Some(pr)) = (grid.last_mut(), prev) {
            let close = pitch.is_some_and(|pt| pt != 0.0 && r.base - pr.last < p.wrap_pitch * pt);
            let fewer = filled < last.iter().filter(|x| !x.is_empty()).count();
            // A number under a number can start a row with a carried label.
            // Numerals set entirely in a math font can instead be stacked parts of one cell.
            let numbers =
                texts.iter().zip(last.iter()).zip(&math_cells).any(|((t, l), math)| !math && numeric(t) && numeric(l));
            if (close && fewer && !numbers) || (filled == 1 && texts[0].is_empty() && !r.multi) {
                for (k, t) in texts.iter().enumerate() {
                    if !t.is_empty() {
                        last[k] = strip(&format!("{} {}", last[k], t)).to_string(); // wrapped cell continuation
                    }
                }
                if let Some(s) = spans.last_mut() {
                    s.1 = r.last;
                }
                prev = Some(r);
                continue;
            }
        }
        grid.push(texts);
        spans.push((r.base, r.last, r.size));
        prev = Some(r);
    }
    let header_row = p.merge_header_rows && merge_stacked_header(&mut grid, &spans, p);
    (grid, header_row)
}

/// A header printed on several stacked lines (a cell's words centred in a tall header, or a
/// label broken over lines) comes out of the row grouping as several sparse rows. When the
/// first rows are tighter than the rows of the body, hold no number, and their words fall
/// in different columns' cells, they are one header row: join each column's cells from the top.
/// Returns whether it did.
fn merge_stacked_header(grid: &mut Grid, spans: &[(f64, f64, f64)], p: &Params) -> bool {
    const MAX_STACK: usize = 5;
    if grid.len() < 4 {
        return false;
    }
    let gap = |i: usize| spans[i].0 - spans[i - 1].1;
    // the gaps inside the header are close to one line pitch; the body's are looser
    let body_gaps: Vec<f64> = (MAX_STACK.min(grid.len() - 1)..grid.len()).map(gap).filter(|g| *g > 0.0).collect();
    if body_gaps.len() < 2 {
        return false;
    }
    let body = median(body_gaps);
    let data = |row: &Vec<String>| row.iter().any(|c| numeric(strip(c)));
    let mut stack = 1;
    let mut tight: f64 = 0.0;
    while stack < MAX_STACK.min(grid.len() - 2) {
        let g = gap(stack);
        if g <= 0.0 || g > p.header_stack_gap * pmax(spans[stack].2, 1.0) || data(&grid[stack]) || data(&grid[0]) {
            break;
        }
        tight = tight.max(g);
        stack += 1;
    }
    // the stack ends where the spacing opens up: that gap is the header's bottom edge
    if stack < 2
        || body < p.header_stack_open * tight
        || stack >= grid.len() - 1
        || gap(stack) < p.header_stack_open * tight
    {
        return false;
    }
    let merged: Vec<String> = (0..grid[0].len())
        .map(|k| {
            strip(&grid[..stack].iter().map(|r| r[k].as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" "))
                .to_string()
        })
        .collect();
    grid.splice(..stack, [merged]);
    true
}

/// Aligned content that is not a table even though its cells line up, from cell text: a
/// bulleted list with amounts set flush right (every first-column cell a bullet), or a form
/// whose filled cells are mostly labels ending in a colon. Math is never judged from cell text
/// (signs, letters, brackets and math alphanumerics all occur in data tables), and nothing
/// vetoes a matrix: without `--math` a matrix may come out as a table, never a table as prose.
pub(crate) fn not_table_content(grid: &Grid) -> bool {
    let cells: Vec<&str> =
        grid.iter().flat_map(|r| r.iter().map(|c| strip(c))).filter(|c| !c.is_empty()).take(100_000).collect();
    if cells.len() < 2 {
        return false;
    }
    let keys: Vec<&str> = grid.iter().filter_map(|r| r.first()).map(|k| strip(k)).filter(|k| !k.is_empty()).collect();
    if keys.len() >= 2 && keys.iter().all(|k| bullet(k)) {
        return true;
    }
    let colons = cells.iter().filter(|c| c.ends_with(':')).count();
    colons >= 3 && colons * 5 >= cells.len() * 4
}

/// A caption line: "Table 3", "TABLE II", "Tab. 2" or "Figure 1" (with a number) opening it.
pub(crate) fn caption_line(t: &str) -> bool {
    let mut it = strip(t).split_whitespace();
    let (Some(a), Some(b)) = (it.next(), it.next()) else { return false };
    let word = matches!(a.trim_end_matches('.'), "Table" | "TABLE" | "Tab" | "Figure" | "FIGURE" | "Fig");
    // a caption puts a mark after its number ("Table 3." "Table 3:" "TABLE 3 |"); prose that
    // mentions a table ("Table 6 presents ...") does not
    let num = b.trim_end_matches(['.', ':', '|']);
    word && !num.is_empty()
        && num.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && (num.chars().any(|c| c.is_ascii_digit()) || num.chars().all(|c| matches!(c, 'I' | 'V' | 'X' | 'L')))
}

/// Two columns: list numbers on the left, prose on the right.
pub fn numbered_list(grid: &Grid, p: &Params) -> bool {
    if grid.first().is_none_or(|r| r.len() != 2) {
        return false;
    }
    let keys: Vec<&String> = grid.iter().map(|r| &r[0]).filter(|k| !k.is_empty()).collect();
    let vals: Vec<&String> = grid.iter().map(|r| &r[1]).filter(|v| !v.is_empty()).collect();
    !keys.is_empty()
        && keys.iter().filter(|k| numbered(k)).count() as f64 >= 0.8 * keys.len() as f64
        && median(vals.iter().map(|v| split_count(v) as f64).collect()) >= p.list_value_words
}

/// Columns of running text read side by side (a newspaper's narrow columns): two or three
/// columns, every one prose, not data. At least three rows; no column of numbers (a third of its cells or
/// more); every column holds three cells or more, of four words or more (median; of two
/// columns, one may be a caption beside the text, one or two cells); the first column is not a
/// column of labels (half its cells ending in a colon); and the text runs on from row to row:
/// a sixth of the cells or more end in a hyphen broken word, or seven in ten end without
/// sentence punctuation and three in ten start in lower case. Key/value tables, numbered and
/// bulleted lists and tables of short cells are not affected.
pub(crate) fn prose_columns(grid: &Grid) -> bool {
    let ncols = grid.first().map_or(0, |r| r.len());
    // narrow columns: two or three side by side
    if grid.len() < 3 || !(2..=3).contains(&ncols) || grid.iter().any(|r| r.len() != ncols) {
        return false;
    }
    let (mut cells, mut hyphen, mut open, mut lower, mut prose) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for k in 0..ncols {
        let vals: Vec<&str> = grid.iter().map(|r| strip(&r[k])).filter(|v| !v.is_empty()).take(10_000).collect();
        if vals.iter().any(|v| numeric(v)) && vals.iter().filter(|v| numeric(v)).count() * 3 >= vals.len() {
            return false;
        }
        // a column with one or two cells (a caption beside the text) is judged by the others
        if vals.len() < 3 {
            continue;
        }
        prose += 1;
        if median(vals.iter().map(|v| split_count(v) as f64).collect()) < 4.0 {
            return false;
        }
        if k == 0 && vals.iter().filter(|v| v.ends_with(':')).count() * 2 >= vals.len() {
            return false;
        }
        for v in &vals {
            cells += 1;
            let mut rev = v.chars().rev();
            let (last, before) = (rev.next(), rev.next());
            hyphen += (matches!(last, Some('-' | '\u{ad}')) && before.is_some_and(char::is_alphabetic)) as usize;
            open += !last.is_some_and(|c| matches!(c, '.' | '!' | '?' | ':' | ';' | '»' | '"' | '”' | ')')) as usize;
            lower += v.chars().next().is_some_and(crate::pyc::is_lower) as usize;
        }
    }
    // every column prose, or two columns of which one is a caption beside the other
    (prose == ncols || (ncols == 2 && prose == 1))
        && (hyphen * 6 >= cells || (open * 10 >= cells * 7 && lower * 10 >= cells * 3))
}

/// Whether every column is wide enough to hold running text: at least [`MIN_PROSE_COLUMN`]
/// times the rows' median font size. A gutter found between the words of full-width lines
/// (a display equation's pieces, justified spaces lining up) bounds a column a few points
/// wide; reading such "columns" one after the other interleaves the lines of one paragraph.
fn wide_columns(cols: &[(f64, f64)], run: &[Row]) -> bool {
    let size = pmax(median(run.iter().map(|r| r.size).collect()), 1.0);
    cols.iter().all(|&(x0, x1)| x1 - x0 >= MIN_PROSE_COLUMN * size)
}

/// The narrowest column of running text, in font sizes (a newspaper column holds about 25
/// characters, some 12 font sizes).
const MIN_PROSE_COLUMN: f64 = 6.0;

/// The text of a run of rows read as columns of running text ([`prose_columns`]): each column
/// top to bottom, its lines joined as a paragraph's are (a word broken by a hyphen made
/// whole). A column's paragraph ends at a row where the column is empty, after a gap between
/// rows of one and a half times their median pitch, and where a line after an end of sentence
/// starts indented (a font size or more right of the column's left edge).
fn column_paragraphs(run: &[Row], cols: &[(f64, f64)], p: &Params) -> Vec<String> {
    let lookup = ColumnLookup::new(cols);
    let n = cols.len();
    // a gap between rows wider than one and a half times their median pitch ends every column's
    // paragraph (a blank line between paragraphs)
    let pitches: Vec<f64> = run.windows(2).map(|w| w[1].base - w[0].last).filter(|d| *d > 0.0).collect();
    let pitch = if pitches.is_empty() { f64::INFINITY } else { median(pitches) };
    let gap_before: Vec<bool> = (0..run.len()).map(|i| i > 0 && run[i].base - run[i - 1].last > 1.5 * pitch).collect();
    // per row and column: (left edge, text)
    let mut cells: Vec<Vec<Option<(f64, String)>>> = Vec::with_capacity(run.len());
    for r in run {
        let mut words: Vec<Vec<Word>> = vec![Vec::new(); n];
        for w in r.all_words() {
            words[lookup.column((w.x0 + w.x1) / 2.0)].push(w.clone());
        }
        cells.push(
            words
                .into_iter()
                .map(|ws| {
                    let x0 = ws.iter().map(|w| w.x0).fold(f64::INFINITY, pmin);
                    let t = line_text(ws);
                    (!t.is_empty()).then_some((x0, t))
                })
                .collect(),
        );
    }
    let size = pmax(median(run.iter().map(|r| r.size).collect()), 1.0);
    let mut out = Vec::new();
    for k in 0..n {
        let left = cells.iter().filter_map(|r| r[k].as_ref().map(|c| c.0)).fold(f64::INFINITY, pmin);
        let mut cur = String::new();
        for (i, row) in cells.iter().enumerate() {
            if gap_before[i] && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            match &row[k] {
                None => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                Some((x0, t)) => {
                    let ended = rstrip_sentence(&cur);
                    if !cur.is_empty() && ended && *x0 >= left + size {
                        out.push(std::mem::take(&mut cur));
                    }
                    crate::prose::append_line(&mut cur, t, p);
                }
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// Whether text ends a sentence (`.`, `!`, `?`, or one of those before a closing quote).
fn rstrip_sentence(t: &str) -> bool {
    let t = t.trim_end().trim_end_matches(['"', '\u{201d}', '\u{bb}', '\u{2019}', ')']);
    t.ends_with(['.', '!', '?', ':'])
}

pub fn plausible(grid: &Grid, p: &Params) -> bool {
    if grid.len() < 2 || grid[0].len() < 2 || numbered_list(grid, p) || not_table_content(grid) {
        return false;
    }
    if p.prose_column_guard && prose_columns(grid) {
        return false;
    }
    let full = grid.iter().filter(|row| row.iter().filter(|x| !x.is_empty()).count() >= 2).count();
    if (full as f64) < p.table_min_rows {
        return false;
    }
    if grid[0].len() == 2 {
        let body = &grid[1..];
        for k in 0..2 {
            let vals: Vec<&String> = body.iter().map(|r| &r[k]).filter(|v| !v.is_empty()).collect();
            if !vals.is_empty()
                && vals.iter().filter(|v| numeric(v)).count() as f64 / vals.len() as f64 >= p.two_col_numeric
            {
                return true;
            }
        }
        // key/value table: short labels on the left, values that are not long prose on the right
        let keys: Vec<&String> = grid.iter().map(|r| &r[0]).filter(|k| !k.is_empty()).collect();
        let vals: Vec<&String> = grid.iter().map(|r| &r[1]).filter(|v| !v.is_empty()).collect();
        return keys.len() as f64 >= p.kv_min_rows
            && median(keys.iter().map(|k| char_len(k) as f64).collect()) <= p.kv_key_chars
            && median(vals.iter().map(|v| split_count(v) as f64).collect()) <= p.kv_value_words;
    }
    true
}

/// A larger-font row, or a bold row starting at the table's left edge, ends the table.
fn section_label(row: &Row, run: &[Row], body: f64, p: &Params) -> bool {
    let Some(cell) = row.cells.first() else { return false };
    if body != 0.0 && cell.size() / body >= p.heading_ratio {
        return true;
    }
    let mut xs = run.iter().flat_map(|r| r.cells.iter().map(|c| c.x0));
    let Some(first) = xs.next() else { return false };
    let left = xs.fold(first, pmin);
    cell.words.iter().all(|w| w.bold)
        && (cell.x0 - left).abs() <= pmax(cell.size(), 1.0)
        && !run.last().into_iter().flat_map(|r| r.cells.iter().flat_map(|c| c.words.iter())).all(|w| w.bold)
}

/// [(row ids, grid)] for runs of aligned multi-cell rows.
pub fn find_tables(page: &Page, ids: &[usize], p: &Params, body: f64) -> Vec<(Vec<usize>, Table)> {
    find_tables_within(page, ids, p, body, &mut Budget::new(f64::INFINITY)).unwrap_or_default()
}

/// Lines and their words: the work units of grouping the lines into visual rows (a sort by
/// baseline, then each line's cells).
fn lines_work(lines: &[Rc<Line>], ids: &[usize]) -> usize {
    ids.iter().map(|&i| 1 + lines[i].words.len()).sum()
}

/// Words in rows: the work units of building their columns and grid.
fn row_words(rows: &[Row]) -> usize {
    rows.iter().map(|r| r.all_words().count()).sum()
}

/// [`find_tables`] within a work budget: each run that reaches column detection charges its
/// words twice (columns, then grid; grouping the rows is linear and is not charged, like
/// parsing). `None` once the budget runs out.
pub fn find_tables_within(
    page: &Page,
    ids: &[usize],
    p: &Params,
    body: f64,
    budget: &mut Budget,
) -> Option<Vec<(Vec<usize>, Table)>> {
    let before = budget.used;
    let (mut found, rejected) = find_tables_pass(page, ids, p, body, budget, true)?;
    if rejected.is_empty() {
        return Some(found);
    }
    // the pass below redoes this one's work with the leaders in place, as the code before
    // leader handling did: the page is charged for one of them
    budget.used = before;

    // Runs whose leader-free gutters cut through running text were prose with leaders (a worksheet
    // line, a wrapped contents entry), not tables: read those lines with their leaders in place.
    let (plain, _) = find_tables_pass(page, ids, p, body, budget, false)?;
    let touches = |t: &(Vec<usize>, Table)| rejected.iter().any(|r| t.0.iter().any(|i| r.contains(i)));
    found.retain(|t| !touches(t));
    // the plain tables replace what they overlap, so no line is in two tables
    let plain: Vec<_> = plain.into_iter().filter(|t| touches(t)).collect();
    found.retain(|t| !plain.iter().any(|q| q.0.iter().any(|i| t.0.contains(i))));
    found.extend(plain);
    found.sort_by_key(|t| t.0.first().copied());
    Some(found)
}

/// Whether the leader-free column gutters of `run` are cut by running text: the gutter is only
/// where removed leader dots were, so lines with words standing in it belong to one entry whose
/// last line carries the leader, not to two columns. A few such lines are tolerated (a wrapped
/// label or a bullet beside a table); when there are as many as rows with leaders, the run is prose.
fn leader_gutter_crossed(run: &[Row], cols: &[(f64, f64)]) -> bool {
    if !run.iter().any(|r| r.leader.is_some()) {
        return false;
    }
    // rows led to their amounts by dots: dropped runs of dots, or one printed dotted word
    let leaders = run
        .iter()
        .filter(|r| r.leader.is_some() || r.all_words().any(|w| w.text.len() >= 5 && w.text.bytes().all(|b| b == b'.')))
        .count();
    // only the wide gutters where leader dots were: the ones between numeric columns are real, and
    // a narrow one is just the space between a label and its amount
    let wide = 3.0 * median(run.iter().map(|r| r.size).collect());
    let gutters: Vec<(f64, f64)> = cols
        .windows(2)
        .map(|w| (w[0].1, w[1].0))
        .filter(|&(a, b)| b - a >= wide && run.iter().filter_map(|r| r.leader).any(|(x0, x1)| x0 < b && x1 > a))
        .collect();
    // a line that reaches into a gutter and is followed by another line without leaders: the wrapped
    // lines of one entry, which a column split would read out of order (its tail in the next
    // column, then the entry's next line above it)
    let crossing = run.windows(2).filter(|w| {
        w[1].cells.len() == 1
            && w[1].leader.is_none()
            && gutters.iter().any(|&(a, b)| w[0].all_words().any(|x| x.x0 < b - 1.0 && x.x1 > a + 1.0))
    });
    crossing.count() >= leaders
}

/// A row's leader dots (as in [`Row::leader`]) and the extent of its other words.
type LeaderExtent = (Option<(f64, f64)>, f64, f64);

fn leader_extent(r: &Row) -> LeaderExtent {
    let words = r.cells.iter().flat_map(|c| c.words.iter());
    let (lo, hi) = words.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), w| (pmin(lo, w.x0), pmax(hi, w.x1)));
    (r.leader, lo, hi)
}

/// Whether a one-cell row is a title set over the leader rows around it: it stands wholly within
/// their leader dots and is centred on their extent. Wrapped cell text and column headings do not
/// (they sit at a column edge or over one column), and joining a title to the row's cells reads it
/// as that row's text.
fn title_over_leaders(r: &Row, near: impl Iterator<Item = LeaderExtent>) -> bool {
    let c = &r.cells[0];
    let (mut within, mut lo, mut hi) = (false, f64::INFINITY, f64::NEG_INFINITY);
    for (leader, x0, x1) in near {
        if let Some((d0, d1)) = leader {
            within |= c.x0 >= d0 - 1.0 && c.x1 <= d1 + 1.0;
            lo = pmin(lo, x0);
            hi = pmax(hi, x1);
        }
    }
    within && ((c.x0 + c.x1) - (lo + hi)).abs() <= 4.0 * pmax(c.size(), 1.0)
}

/// The tables of one pass over a region, and the line ids of the runs it rejected as prose.
type TablePass = (Vec<(Vec<usize>, Table)>, Vec<Vec<usize>>);

/// The rows without their currency signs (`$` stands in the gap between two amount columns and
/// hides it from the gutter search).
fn without_currency(run: &[Row]) -> Vec<Row> {
    let sign = |w: &Word| matches!(&*w.text, "$" | "\u{20ac}" | "\u{a3}" | "\u{a5}");
    run.iter()
        .map(|r| {
            let mut r = r.clone();
            r.cells = r
                .cells
                .iter()
                .filter_map(|c| {
                    if !c.words.iter().any(sign) {
                        return Some(c.clone());
                    }
                    let words: Vec<Word> = c.words.iter().filter(|w| !sign(w)).cloned().collect();
                    (!words.is_empty()).then(|| Rc::new(Line::new(words, c.block, c.flow)))
                })
                .collect();
            r
        })
        .collect()
}

/// Columns from the rows' gutters, refined under a spanning header cell and split where a column
/// holds two numbers. A `$` left in its column, a gutter before its right-aligned amount, leaves
/// the gutters between amount columns narrower than the header words over them: when the signs
/// give fewer columns than the rows without them, those columns win, each sign going to the
/// column after it (`currency_gutters`).
fn borderless_columns(rows: &[Row], p: &Params) -> Vec<(f64, f64)> {
    let cols = split_numeric_columns(rows, under_spanning_header(rows, gutter_columns(rows, p), p), p);
    if p.currency_gutters && rows.iter().any(has_currency) {
        let bare = without_currency(rows);
        let alt = split_numeric_columns(&bare, under_spanning_header(&bare, gutter_columns(&bare, p), p), p);
        // columns of nothing but signs are not columns
        let signs_only = cols
            .iter()
            .filter(|&&(a, b)| {
                let mut words = rows.iter().flat_map(|r| r.all_words()).filter(|w| {
                    let mid = (w.x0 + w.x1) / 2.0;
                    a - 1.0 <= mid && mid <= b + 1.0
                });
                let mut any = false;
                words.all(|w| {
                    any = true;
                    currency_sign(w)
                }) && any
            })
            .count();
        if alt.len() >= 2 && alt.len() + signs_only > cols.len() {
            return with_currency_signs(rows, alt);
        }
    }
    cols
}

fn currency_sign(w: &Word) -> bool {
    matches!(&*w.text, "$" | "\u{20ac}" | "\u{a3}" | "\u{a5}")
}

fn has_currency(r: &Row) -> bool {
    r.all_words().any(currency_sign)
}

/// Columns found without the currency signs, each widened left over the signs that stand
/// before it (up to the column before), so a sign joins its amount's cell.
fn with_currency_signs(run: &[Row], mut cols: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    for w in run.iter().flat_map(|r| r.all_words()).filter(|w| currency_sign(w)) {
        let mid = (w.x0 + w.x1) / 2.0;
        let Some(k) = cols.iter().position(|&(a, _)| a > mid) else { continue };
        let floor = if k > 0 { cols[k - 1].1 } else { f64::NEG_INFINITY };
        if w.x0 > floor {
            cols[k].0 = cols[k].0.min(w.x0);
        }
    }
    cols
}

/// Whether a row with amounts has words in a column after the first: columns found between the
/// words of wrapped labels, not between amounts.
fn words_in_amount_columns(grid: &Grid) -> bool {
    let word = |t: &str| t.chars().filter(|c| c.is_alphabetic()).count() >= 3;
    // a data row: a label, then amounts; header rows (no label) may name their columns
    grid.iter().any(|r| {
        r.first().is_some_and(|l| !l.is_empty())
            && r.iter().skip(1).any(|c| numeric(c) && c.bytes().any(|b| b.is_ascii_digit()))
            && r.iter().skip(1).any(|c| word(c))
    })
}

/// Whether a data row has, after its first column, a cell mixing words and digits (`and $3,914
/// 211,430`): the end of a wrapped label that the leader carried into the amounts.
fn label_tail_in_amounts(grid: &Grid) -> bool {
    let amount = |t: &str| numeric(t) && t.bytes().any(|b| b.is_ascii_digit());
    grid.iter().any(|r| {
        r.first().is_some_and(|l| !l.is_empty())
            && r.iter().skip(1).any(|c| {
                // a few words, then two amounts at its end
                let tokens: Vec<&str> = c.split_whitespace().collect();
                tokens.len() <= 6
                    && tokens.first().is_some_and(|t| t.chars().filter(|c| c.is_alphabetic()).count() >= 2)
                    && tokens.len() >= 3
                    && tokens[tokens.len() - 2..].iter().all(|t| amount(t))
            })
    })
}

/// Whether a row with a leader has running text after its first amount: another column of the
/// page (a contents list beside prose) shares the baseline, and its words would join the cells.
fn prose_beside(r: &Row) -> bool {
    let dotted =
        r.cells.iter().flat_map(|c| c.words.iter()).any(|w| w.text.len() >= 5 && w.text.bytes().all(|b| b == b'.'));
    if r.leader.is_none() && !dotted {
        return false;
    }
    let amount = |c: &Line| c.words.iter().any(|w| numeric(&w.text) && w.text.bytes().any(|b| b.is_ascii_digit()));
    let words = |c: &Line| c.words.iter().filter(|w| w.text.chars().filter(|c| c.is_alphabetic()).count() >= 2).count();
    // a label, then an amount, then words: (a section number before the label is not that amount)
    let Some(label) = r.cells.iter().position(|c| words(c) >= 1) else { return false };
    r.cells
        .iter()
        .skip(label + 1)
        .position(|c| amount(c))
        .is_some_and(|first| r.cells.iter().skip(label + 2 + first).any(|c| words(c) >= 2))
}

/// Whether a row has two `label, leader, amount` groups (two tables side by side, which the
/// leader-free reading cannot keep whole). A leader dropped from the row counts as the first; a
/// cell of dots after a label or note that no amount follows is a not-available mark.
fn second_leader(r: &Row) -> bool {
    let mut groups = usize::from(r.leader.is_some());
    let (mut word, mut dots) = (false, 0usize);
    for w in r.cells.iter().flat_map(|c| c.words.iter()) {
        let t = &*w.text;
        if t.contains('.') && t.bytes().all(|b| b == b'.' || b == b' ') {
            dots += t.bytes().filter(|&b| b == b'.').count();
        } else if numeric(t) && t.bytes().any(|b| b.is_ascii_digit()) {
            if word && dots >= 4 {
                groups += 1;
            }
            (word, dots) = (false, 0);
        } else if t.chars().filter(|c| c.is_alphabetic()).count() >= 2 {
            // (a label may carry its dots in the same word: `Perot. . . . .`)
            (word, dots) = (true, t.bytes().filter(|&b| b == b'.').count());
        } else if dots > 0 {
            // a stray mark among the dots (`. .`): the run goes on
        }
    }
    groups >= 2
}

/// Whether a leader-free grid has a cell holding several amounts (`$ 1,998 $`, `1,999 $ 2,005`):
/// columns the leaders hid were not found, and reading the run with its leaders as before is safer.
fn fused_amounts(grid: &Grid) -> bool {
    // the first column may hold a range or a pair of years (`57,000 58,000`) as its label
    grid.iter().flat_map(|r| r.iter().skip(1)).any(|c| {
        let tokens: Vec<&str> = c.split_whitespace().collect();
        // a footnote reference such as `(2)` after a value is not an amount
        let marker =
            |t: &str| t.len() == 3 && t.starts_with('(') && t.ends_with(')') && t.as_bytes()[1].is_ascii_digit();
        let amounts =
            tokens.iter().filter(|t| numeric(t) && !marker(t) && t.bytes().any(|b| b.is_ascii_digit())).count();
        amounts >= 2
            && tokens.iter().all(|t| numeric(t) || matches!(*t, "$" | "%" | "\u{2014}" | "\u{2013}" | "-" | "(" | ")"))
    })
}

fn find_tables_pass(
    page: &Page,
    ids: &[usize],
    p: &Params,
    body: f64,
    budget: &mut Budget,
    infer_gutters: bool,
) -> Option<TablePass> {
    let mut rejected: Vec<Vec<usize>> = Vec::new();
    let mut rows = grouped_rows(&page.lines, ids, p, infer_gutters);
    if p.wrapped_rows {
        rows = fold_wraps(rows, p, budget)?;
    }
    let mut found = Vec::new();
    let mut run: Vec<Row> = Vec::new();
    let extents: Vec<LeaderExtent> = rows.iter().map(leader_extent).collect();
    let mut flush = |run: &mut Vec<Row>, found: &mut Vec<(Vec<usize>, Table)>| -> bool {
        while run.last().is_some_and(|r| !r.multi) {
            run.pop();
        }
        if run.iter().filter(|r| r.multi).count() as f64 >= p.table_min_rows {
            if !budget.spend(2 * row_words(run)) {
                return false;
            }
            let cols = borderless_columns(run, p);
            if cols.len() >= 2 && leader_gutter_crossed(run, &cols) {
                rejected.push(run.iter().flat_map(|r| r.ids.iter().copied()).collect());
            } else if cols.len() >= 2 {
                let mut grid = build_grid(run, &cols, p);
                let size = median(run.iter().filter(|r| r.multi).map(|r| r.size).collect());
                join_split_header_words(&mut grid, size, p);
                join_spanning_header_cells(&mut grid, run);
                let leaders = run.iter().any(|r| r.leader.is_some());
                let mut retried = false;
                if leaders && fused_amounts(&grid.rows) {
                    // amounts the dropped leaders left without a gutter between them: look for the
                    // gutters again without asking the rows to line up on them
                    let mut q = p.clone();
                    q.narrow_align = 0.0;
                    q.gutter_tol = 0.5;
                    let bare = without_currency(run);
                    let cols = under_spanning_header(&bare, gutter_columns(&bare, &q), &q);
                    if cols.len() >= 2 {
                        retried = true;
                        grid = build_grid(run, &cols, &q);
                        join_split_header_words(&mut grid, size, &q);
                        join_spanning_header_cells(&mut grid, run);
                    }
                }
                if leaders
                    && (run.iter().any(|r| second_leader(r) || prose_beside(r))
                        || fused_amounts(&grid.rows)
                        || (retried && words_in_amount_columns(&grid.rows))
                        || label_tail_in_amounts(&grid.rows))
                {
                    rejected.push(run.iter().flat_map(|r| r.ids.iter().copied()).collect());
                } else if p.prose_column_guard
                    && !leaders
                    && wide_columns(&grid.cols, run)
                    && prose_columns(&grid.rows)
                    && !numbered_list(&grid.rows, p)
                    && !not_table_content(&grid.rows)
                {
                    // columns of running text: their lines read column by column
                    let prose = column_paragraphs(run, &grid.cols, p);
                    let t = Table { prose, ..Table::default() };
                    found.push((run.iter().flat_map(|r| r.ids.iter().copied()).collect(), t));
                } else if plausible(&grid.rows, p) {
                    found.push((run.iter().flat_map(|r| r.ids.iter().copied()).collect(), grid));
                } else if leaders {
                    // no table without the leaders, though there was one with them
                    rejected.push(run.iter().flat_map(|r| r.ids.iter().copied()).collect());
                }
            } else if run.iter().any(|r| r.leader.is_some()) {
                rejected.push(run.iter().flat_map(|r| r.ids.iter().copied()).collect());
            }
        }
        run.clear();
        true
    };
    // the sparse pass reads the rows again; copy them only when it runs
    let again = p.sparse_tables.then(|| rows.clone());
    for (k, r) in rows.into_iter().enumerate() {
        let near = run.last().is_some_and(|l| {
            let size = pmax(pmax(r.size, l.size), 1.0);
            let gap = r.base - l.last;
            // tall rows (stacked fractions, big delimiters in cells) are further apart: a row of
            // short cells that line up with an earlier row of the run, cell for cell, still
            // continues it
            gap <= p.table_row_gap * size
                || (r.multi
                    && gap <= 1.5 * p.table_row_gap * size
                    && r.cells.len() >= 3
                    && run.iter().filter(|q| q.multi).count() >= 2
                    && r.cells.iter().all(|c| (c.words.len() as f64) < p.table_cell_words)
                    && run.iter().rev().take(16).any(|q| {
                        q.multi
                            && q.cells.len() == r.cells.len()
                            && q.cells.iter().all(|c| (c.words.len() as f64) < p.table_cell_words)
                            && q.cells
                                .iter()
                                .zip(&r.cells)
                                .all(|(a, b)| (a.x0 - b.x0).abs() <= 0.5 * size || (a.x1 - b.x1).abs() <= 0.5 * size)
                    }))
        });
        if r.multi {
            if !run.is_empty() && !near && !flush(&mut run, &mut found) {
                return None;
            }
            run.push(r);
        } else if !run.is_empty()
            && near
            && r.cells.len() == 1
            && !section_label(&r, &run, body, p)
            && !title_over_leaders(
                &r,
                run.iter()
                    .rev()
                    .take(3)
                    .map(leader_extent)
                    .chain(extents[k + 1..(k + 7).min(extents.len())].iter().copied()),
            )
        {
            run.push(r); // wrapped cell text or a section label inside a table
        } else if !flush(&mut run, &mut found) {
            return None;
        }
    }
    if !flush(&mut run, &mut found) {
        return None;
    }
    if let Some(rows) = again {
        sparse_tables(&rows, &mut found, p, budget)?;
    }
    Some((found, rejected))
}

/// Fold the wrapped lines of borderless table rows into their rows.
///
/// A cell that wraps puts its next lines below the row's first line, at line pitch, with no
/// other cell beside them. Read as visual rows, those lines are rows of fewer cells, which
/// break the column gutters (a wrapped line is not counted where it crosses one) and the even
/// spacing of the rows. A row with fewer cells than the multi-cell row above it is a wrapped
/// line of that row when every one of its cells continues a different cell of that row: it
/// starts after the cell starts (`cell_gap` slack), ends before the next cell starts (less
/// `min_gutter`), lines up with the cell's last line (left edge, right edge or centre within
/// 0.6 font sizes, or indented up to two font sizes under the row's first line), has its font
/// size (within 10%), and sits at most `wrap_lead` font sizes below that line.
///
/// Folding needs visible row padding, around each row and on the whole: the rows next to a
/// folded row (from their last line) are at least `wrap_padding` times its longest wrap step
/// away, and the median gap between multi-cell rows is at least `wrap_padding` times the
/// median wrap step; a step that reaches halfway from that step to that gap is a row of its
/// own (a row with empty cells). Rows without the evidence are returned as they were. Linear in
/// the rows' words; charges twice their count when a multi-cell row has a row below it.
pub(crate) fn fold_wraps(rows: Vec<Row>, p: &Params, budget: &mut Budget) -> Option<Vec<Row>> {
    fold_wraps_in_bands(rows, p, budget, None)
}

fn fold_wraps_in_bands(
    rows: Vec<Row>,
    p: &Params,
    budget: &mut Budget,
    horizontal_rules: Option<&[f64]>,
) -> Option<Vec<Row>> {
    // nothing to fold without a multi-cell row with a row after it
    if !rows.iter().rev().skip(1).any(|r| r.multi) {
        return Some(rows);
    }
    if !budget.spend(2 * row_words(&rows)) {
        return None;
    }
    let (folded, steps) = fold_padded(&rows, p, f64::INFINITY, horizontal_rules);
    if steps.is_empty() {
        return Some(rows);
    }
    let gaps: Vec<f64> = folded
        .windows(2)
        .filter(|w| w[0].multi && w[1].multi)
        .map(|w| (w[1].base - w[0].last, pmax(pmax(w[0].size, w[1].size), 1.0)))
        .filter(|&(g, size)| g > 0.0 && g <= p.sparse_row_gap * size)
        .map(|(g, _)| g)
        .collect();
    if gaps.len() < 2 {
        return Some(rows);
    }
    let longest = steps.iter().copied().fold(f64::NEG_INFINITY, pmax);
    let (step, gap) = (median(steps), median(gaps));
    // (a NaN gap or step gives no evidence either)
    if gap.partial_cmp(&(p.wrap_padding * step)).is_none_or(|o| o.is_lt()) {
        return Some(rows);
    }
    let cut = (step + gap) / 2.0;
    Some(if longest < cut { folded } else { fold_padded(&rows, p, cut, horizontal_rules).0 })
}

/// [`fold_pass`], then unfold each folded row whose neighbours are not clear of it by
/// `wrap_padding` times its longest step: the rows, and the steps of the folds kept.
fn fold_padded(rows: &[Row], p: &Params, cut: f64, horizontal_rules: Option<&[f64]>) -> (Vec<Row>, Vec<f64>) {
    let folded = fold_pass(rows, p, cut, horizontal_rules);
    let mut out = Vec::with_capacity(rows.len());
    let mut steps = Vec::new();
    for (i, (row, range, longest)) in folded.iter().enumerate() {
        if range.len() > 1 {
            let need = p.wrap_padding * longest;
            let above = i.checked_sub(1).is_none_or(|k| row.base - folded[k].0.last >= need);
            let below = folded.get(i + 1).is_none_or(|next| next.0.base - row.last >= need);
            if !(above && below) {
                out.extend(rows[range.clone()].iter().cloned());
                continue;
            }
            let mut prev = rows[range.start].base;
            for r in &rows[range.start + 1..range.end] {
                steps.push(r.base - prev);
                prev = r.base;
            }
        }
        out.push(row.clone());
    }
    (out, steps)
}

/// A cell's last line in a row being folded: its x extent, baseline and font size.
type Slot = (f64, f64, f64, f64);

/// One folding pass with wrap steps under `cut` points: each row, the range of `rows` it was
/// folded from, and its longest wrap step (0 when nothing was folded).
fn fold_pass(
    rows: &[Row],
    p: &Params,
    cut: f64,
    horizontal_rules: Option<&[f64]>,
) -> Vec<(Row, std::ops::Range<usize>, f64)> {
    let mut out = Vec::with_capacity(rows.len());
    // the open row, where it started, its longest step, and for each of its cells the extent,
    // baseline and size of its last line
    let mut open: Option<(Row, usize, f64, Vec<Slot>)> = None;
    for (i, r) in rows.iter().enumerate() {
        if let Some((row, _, longest, slots)) = open.as_mut()
            && let Some(assign) = wrap_slots(row, slots, r, p, cut, horizontal_rules)
        {
            *longest = pmax(*longest, r.base - row.last);
            row.ids.extend_from_slice(&r.ids);
            let mut chunks = r.cells.iter().zip(assign).peekable();
            while let Some((c, k)) = chunks.next() {
                let mut line = c.clone();
                if chunks.peek().is_some_and(|(_, next)| *next == k) {
                    let mut words = c.words.clone();
                    while chunks.peek().is_some_and(|(_, next)| *next == k) {
                        let (part, _) = chunks.next().unwrap();
                        words.extend(part.words.iter().cloned());
                    }
                    line = Rc::new(Line::new(words, c.block, c.flow));
                }
                slots[k] = (line.x0, line.x1, r.base, line.size());
                row.wraps.push((k, line));
            }
            row.last = r.base;
            continue;
        }
        if let Some((row, start, longest, _)) = open.take() {
            out.push((row, start..i, longest));
        }
        if r.multi {
            let slots = r.cells.iter().map(|c| (c.x0, c.x1, r.base, c.size())).collect();
            open = Some((r.clone(), i, 0.0, slots));
        } else {
            out.push((r.clone(), i..i + 1, 0.0));
        }
    }
    if let Some((row, start, longest, _)) = open {
        out.push((row, start..rows.len(), longest));
    }
    out
}

/// The cell of `row` each cell of `r` continues, when `r` is a wrapped line of `row`.
fn wrap_slots(
    row: &Row,
    slots: &[Slot],
    r: &Row,
    p: &Params,
    cut: f64,
    horizontal_rules: Option<&[f64]>,
) -> Option<Vec<usize>> {
    let n = row.cells.len();
    if r.cells.is_empty() || r.cells.len() >= n {
        return None;
    }
    let size = pmax(pmax(r.size, row.size), 1.0);
    let reach = pmin(p.wrap_lead * size, cut);
    let step = r.base - row.last;
    if !(step > 0.0 && step <= reach) {
        return None;
    }
    if horizontal_rules.is_some_and(|ys| {
        let i = ys.partition_point(|&y| y <= row.last);
        ys.get(i).is_some_and(|&y| y <= r.base)
    }) {
        return None;
    }
    let tol = 0.6 * size;
    let mut used = vec![false; n];
    let mut out = Vec::with_capacity(r.cells.len());
    for c in &r.cells {
        // the last cell starting at or before this one (cells are in x order)
        let k = row.cells.iter().rposition(|a| a.x0 - p.cell_gap * size <= c.x0)?;
        if (horizontal_rules.is_none() && used[k])
            || row.cells.get(k + 1).is_some_and(|b| c.x1 > b.x0 - p.min_gutter * size)
        {
            return None;
        }
        let (ax0, ax1, abase, asize) = slots[k];
        let below = r.base - abase;
        // or a hanging indent under the row's first line
        let first = row.cells[k].x0;
        let aligned = (c.x0 - ax0).abs() <= tol
            || (c.x1 - ax1).abs() <= tol
            || ((c.x0 + c.x1) / 2.0 - (ax0 + ax1) / 2.0).abs() <= tol
            || (c.x0 > first && c.x0 - first <= 2.0 * size && (ax0 - first).abs() <= tol);
        if !(below > 0.0 && below <= reach)
            || (!aligned && !used[k])
            || (c.size() - asize).abs() > 0.1 * pmax(asize, 1.0)
        {
            return None;
        }
        used[k] = true;
        out.push(k);
    }
    Some(out)
}

/// Borderless tables whose rows are too far apart for the dense pass (or that it left for any
/// other reason): maximal runs of consecutive multi-cell rows, none in a table already, with
/// evenly spaced baselines at most `sparse_row_gap` font sizes apart. Rows may have different
/// cell counts: the run's columns come from the gutters all its rows share (`gutter_columns`, as
/// in the dense pass) and a row may leave a column empty. A run becomes a table only whole:
/// every word must fall inside a column and no two cells of a row may share one, every row must
/// stay its own grid row, and the grid must not read as a list, line or footnote numbers, or a
/// table of contents. Otherwise its rows stay as they were. A run grows row by row and the next
/// one starts where it stopped, so this is linear in the rows.
fn sparse_tables(rows: &[Row], found: &mut Vec<(Vec<usize>, Table)>, p: &Params, budget: &mut Budget) -> Option<()> {
    let used: std::collections::HashSet<usize> = found.iter().flat_map(|(ids, _)| ids.iter().copied()).collect();
    let free = |r: &Row| r.multi && r.ids.iter().all(|i| !used.contains(i));
    let even = |a: f64, b: f64, ratio: f64| pmax(a, b) <= ratio * pmin(a, b);
    let mut i = 0;
    while i < rows.len() {
        if !free(&rows[i]) {
            i += 1;
            continue;
        }
        let mut gaps: Vec<f64> = Vec::new();
        let mut j = i + 1;
        while j < rows.len() {
            let (prev, r) = (&rows[j - 1], &rows[j]);
            let gap = r.base - prev.last;
            if !free(r) || !(gap > 0.0 && gap <= p.sparse_row_gap * pmax(pmax(prev.size, r.size), 1.0)) {
                break;
            }
            gaps.push(gap);
            j += 1;
        }
        let start = i;
        i = j;
        // evenly spaced as a whole (the first gap, a header, may differ by twice the ratio). A
        // final row after a wider gap (a total, a signature line) does not veto the rows above
        // it: they are judged without it, and it joins only if its cells fit their columns.
        // Unevenness anywhere else leaves the run as it was rather than cut into partial tables.
        let uneven: Vec<usize> = gaps
            .windows(2)
            .enumerate()
            .filter(|&(k, w)| !even(w[0], w[1], if k == 0 { 2.0 * p.sparse_pitch_ratio } else { p.sparse_pitch_ratio }))
            .map(|(k, _)| k)
            .collect();
        let last_only = uneven.len() == 1 && uneven[0] + 2 == gaps.len() && gaps.len() >= 3;
        if !(uneven.is_empty() || last_only) {
            continue;
        }
        let core = &rows[start..if last_only { j - 1 } else { j }];
        if (core.len() as f64) < p.sparse_min_rows {
            continue;
        }
        if !budget.spend(2 * row_words(&rows[start..j])) {
            return None;
        }
        let cols = gutter_columns(core, p);
        if cols.len() < 2 || !whole(core, &cols) {
            continue;
        }
        let end = if last_only && whole(std::slice::from_ref(&rows[j - 1]), &cols) { j } else { start + core.len() };
        let run = &rows[start..end];
        // a multi-cell row next to the run (within twice sparse_row_gap: a table can go on past
        // a gap too wide to chain, e.g. rows of varying height) that fits its columns: the
        // table goes on, and the run alone would be a fragment of it. Rows further away (a
        // page number at the foot) do not count.
        let near = |a: &Row, b: &Row| {
            // from the last line of the upper row (its baseline unless lines were folded into it)
            let (upper, lower) = if a.base <= b.base { (a, b) } else { (b, a) };
            (lower.base - upper.last).abs() <= 2.0 * p.sparse_row_gap * pmax(pmax(a.size, b.size), 1.0)
        };
        let before = start.checked_sub(1).map(|k| (&rows[k], &rows[start]));
        let after = rows.get(end).map(|r| (r, &rows[end - 1]));
        if [before, after]
            .into_iter()
            .flatten()
            .any(|(r, edge)| r.multi && near(r, edge) && whole(std::slice::from_ref(r), &cols))
        {
            continue;
        }
        let mut grid = build_grid(run, &cols, p);
        // every column filled in two rows or more: a column only one row fills is a
        // misaligned header or a stray cell, not a column
        let filled_twice = (0..grid.rows.first().map_or(0, Vec::len))
            .all(|k| grid.rows.iter().filter(|r| !strip(&r[k]).is_empty()).count() >= 2);
        if grid.rows.len() == run.len()
            && filled_twice
            && grid.rows.first().is_some_and(|r| r.len() >= 2)
            && plausible(&grid.rows, p)
            && !marker_column(&grid.rows)
            && !counter_column(&grid.rows)
            && !contents(&grid.rows)
            && !checklist(&grid.rows)
        {
            grid.sparse = true;
            found.push((run.iter().flat_map(|r| r.ids.iter().copied()).collect(), grid));
        }
    }
    Some(())
}

/// Every word of the run inside one of `cols` (1 point of slack), and no column holding words
/// of two different cells of one row (a cell the gutters did not separate).
fn whole(run: &[Row], cols: &[(f64, f64)]) -> bool {
    let lookup = ColumnLookup::new(cols);
    let mut owners: Vec<(usize, usize)> = Vec::new();
    for r in run {
        owners.clear();
        for (ci, cell) in r.cells.iter().enumerate() {
            for w in &cell.words {
                let mid = (w.x0 + w.x1) / 2.0;
                let k = lookup.column(mid);
                if !(cols[k].0 - 1.0 <= mid && mid <= cols[k].1 + 1.0) {
                    return false;
                }
                owners.push((k, ci));
            }
        }
        // a wrapped line belongs to the cell it continues (a word between columns stays there)
        for (slot, cell) in &r.wraps {
            for w in &cell.words {
                let mid = (w.x0 + w.x1) / 2.0;
                let k = lookup.column(mid);
                if cols[k].0 - 1.0 <= mid && mid <= cols[k].1 + 1.0 {
                    owners.push((k, *slot));
                }
            }
        }
        owners.sort_unstable();
        owners.dedup();
        if owners.windows(2).any(|w| w[0].0 == w[1].0) {
            return false;
        }
    }
    true
}

/// A first column that reads as list or note markers: mostly punctuated markers (`1.`, `a)`,
/// `12a.`, bullets) or footnote symbols (`*`, `†`, `‡`, `§`, `¶`), letters counting `a`, `b`, `c`
/// beside cells without numbers, or mostly bare section numbers (`4.1`) beside prose (a median of
/// 3 or more words). Bare codes beside short cells (an exhibit or part number column) stay a
/// table.
fn marker_column(grid: &Grid) -> bool {
    let keys: Vec<&str> = grid.iter().map(|r| strip(&r[0])).filter(|k| !k.is_empty()).collect();
    if keys.is_empty() {
        return false;
    }
    // `1.`, `a)`, `(iv)` (NUMBERED_RE ending in punctuation), or `12a.`: digits, then letters
    let punctuated = |k: &str| {
        let lettered = k.strip_suffix('.').is_some_and(|b| {
            let d = b.bytes().take_while(u8::is_ascii_digit).count();
            (1..=4).contains(&d) && b.len() - d <= 2 && b.bytes().skip(d).all(|c| c.is_ascii_lowercase())
        });
        bullet(k) || (numbered(k) && k.ends_with(['.', ')'])) || lettered
    };
    let symbol = |k: &str| k.chars().count() <= 3 && k.chars().all(|c| matches!(c, '*' | '†' | '‡' | '§' | '¶' | '#'));
    let half = |f: &dyn Fn(&str) -> bool| 2 * keys.iter().filter(|k| f(k)).count() >= keys.len();
    let letters = {
        let v: Option<Vec<u8>> = grid
            .iter()
            .map(|r| match strip(&r[0]).as_bytes() {
                [c] if c.is_ascii_lowercase() => Some(*c),
                _ => None,
            })
            .collect();
        v.is_some_and(|v| v.windows(2).all(|w| w[1] == w[0] + 1)) && !numbers_beside(grid, 0)
    };
    half(&punctuated) || half(&symbol) || letters || (half(&numbered) && grid[0].len() >= 2 && prose_column(grid, 1))
}

/// Column `k` holds prose: a median of 3 or more words.
fn prose_column(grid: &Grid, k: usize) -> bool {
    median(grid.iter().map(|r| split_count(&r[k]) as f64).collect()) >= 3.0
}

/// Any cell outside column `k` is a number.
fn numbers_beside(grid: &Grid, k: usize) -> bool {
    grid.iter().any(|r| r.iter().enumerate().any(|(i, c)| i != k && !strip(c).is_empty() && numeric(c)))
}

/// A bare count of 1 to 4 ASCII digits.
fn small_int(t: &str) -> Option<u32> {
    let t = strip(t);
    (!t.is_empty() && t.len() <= 4 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse().ok()).flatten()
}

/// The first or last column counts 1, 2, 3, ... (each row one more) and no other column holds a
/// number: footnote numbers, verse or pleading line numbers, or a list numbered without
/// punctuation. A ranked table has numbers beside its index column and stays a table.
fn counter_column(grid: &Grid) -> bool {
    let n = grid[0].len();
    [0, n - 1].into_iter().any(|k| {
        let nums: Option<Vec<u32>> = grid.iter().map(|r| small_int(&r[k])).collect();
        nums.is_some_and(|v| v.windows(2).all(|w| w[1] == w[0] + 1)) && !numbers_beside(grid, k)
    })
}

/// A page number, or the first page of a range (`12-15`, `12–15`).
fn page_ref(t: &str) -> Option<u32> {
    let t = strip(t);
    match t.split_once(['-', '–', '—']) {
        Some((a, b)) => small_int(b).and(small_int(a)),
        None => small_int(t),
    }
}

/// A table of contents: every row ends in a page number or range, the pages never decrease,
/// and every other cell is text, apart from a first column of chapter or section numbers. It
/// needs evidence beyond that shape, since a sorted price list or a chronology has it too: the
/// first column of section numbers, or a header row whose last cell is a page word (`Page`).
fn contents(grid: &Grid) -> bool {
    let n = grid[0].len();
    let page_word = |t: &str| {
        let t = pyc::py_lower(strip(t));
        matches!(&*t, "page" | "pages" | "p." | "pp." | "pg." | "seite" | "página" | "pagina")
    };
    let header = page_word(&grid[0][n - 1]);
    let body = if header { &grid[1..] } else { &grid[..] };
    if body.len() < 2 {
        return false;
    }
    let pages: Option<Vec<u32>> = body.iter().map(|r| page_ref(&r[n - 1])).collect();
    let Some(pages) = pages else { return false };
    if pages.windows(2).any(|w| w[1] < w[0]) {
        return false;
    }
    let section =
        |t: &str| small_int(t).is_some() || numbered(t) || strip(t).split('.').all(|x| small_int(x).is_some());
    let first_numbers = n > 2 && body.iter().all(|r| !strip(&r[0]).is_empty() && section(&r[0]));
    let text_from = if first_numbers { 1 } else { 0 };
    let text = body.iter().all(|r| r[text_from..n - 1].iter().all(|c| strip(c).is_empty() || !numeric(c)))
        && body.iter().any(|r| r[text_from..n - 1].iter().any(|c| !strip(c).is_empty()));
    text && (first_numbers || header)
}

/// A checklist laid out in columns, not a table: every column's cells mostly start with a
/// checkbox or tick, or (checkbox widgets are form fields, absent from the text layer) two
/// columns of the same kind of item. Key/value tables differ between their columns: one is
/// mostly numbers, cells carry `label:`, or one column is much longer than the other.
fn checklist(grid: &Grid) -> bool {
    let k = grid.first().map_or(0, Vec::len);
    let column = |c: usize| grid.iter().map(|r| strip(&r[c])).filter(|t| !t.is_empty()).collect::<Vec<&str>>();
    let mostly = |cells: &[&str], f: &dyn Fn(&str) -> bool| {
        !cells.is_empty() && 2 * cells.iter().filter(|t| f(t)).count() >= cells.len()
    };
    let boxed = |t: &str| t.chars().next().is_some_and(is_checkbox_char);
    if k >= 2 && (0..k).all(|c| mostly(&column(c), &boxed)) {
        return true;
    }
    if k != 2 {
        return false;
    }
    let (a, b) = (column(0), column(1));
    let digits = |t: &str| t.chars().any(|ch| ch.is_numeric());
    let label = |t: &str| t.contains([':', '：']);
    if mostly(&a, &digits) || mostly(&b, &digits) || a.iter().chain(&b).any(|t| label(t)) {
        return false;
    }
    let len = |cells: &[&str]| median(cells.iter().map(|t| char_len(t) as f64).collect());
    let (la, lb) = (len(&a), len(&b));
    pmax(la, lb) <= 2.0 * pmin(la, lb)
}

fn is_checkbox_char(c: char) -> bool {
    matches!(c, '☐' | '☑' | '☒' | '□' | '▢' | '◻' | '◼' | '❏' | '❐' | '❑' | '❒' | '✓' | '✔' | '✗' | '✘')
}

/// A table whose text is mostly right-to-left (`grid_rtl`).
fn grid_rtl(grid: &Grid) -> bool {
    rows_rtl(grid.iter().map(Vec::as_slice))
}

pub(crate) fn rows_rtl<'a>(rows: impl Iterator<Item = &'a [String]>) -> bool {
    let (mut r, mut l) = (0usize, 0usize);
    for ch in rows.flatten().flat_map(|c| c.chars()) {
        r += is_rtl(ch) as usize;
        l += is_ltr(ch) as usize;
    }
    r > 0 && r >= l
}

pub fn grid_markdown(grid: &Grid) -> String {
    grid_markdown_with(grid, false)
}

/// Escape a GFM cell whose `$...$` spans are LaTeX written by the math reader: outside them,
/// `\` and `|` as usual; inside, backslashes stay (TeX needs them) and `|` becomes `\vert `,
/// which cannot end the cell.
fn escape_math_cell(x: &str) -> String {
    let mut out = String::with_capacity(x.len() + 8);
    let mut in_math = false;
    let b: Vec<char> = x.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '$' && (i == 0 || b[i - 1] != '\\') {
            in_math = !in_math;
            out.push(c);
            if b.get(i + 1) == Some(&'$') {
                // `$$` is one delimiter
                out.push('$');
                i += 1;
            }
        } else if in_math {
            if c == '|' {
                out.push_str("\\vert ");
            } else {
                out.push(c);
            }
        } else if c == '\\' {
            out.push_str("\\\\");
        } else if c == '|' {
            out.push_str("\\|");
        } else {
            out.push(c);
        }
        i += 1;
    }
    if in_math {
        // an unclosed span: escape it all the usual way
        return x.replace('\\', "\\\\").replace('|', "\\|");
    }
    out
}

/// [`grid_markdown`]; with `math`, cells keep the LaTeX of `$...$` spans intact.
pub fn grid_markdown_with(grid: &Grid, math: bool) -> String {
    let rtl = grid_rtl(grid); // right-to-left table: first column is the rightmost
    // backslash first, so a cell ending in `\` cannot turn the next `|` into a literal
    let esc = |x: &String| {
        if math && x.contains('$') { escape_math_cell(x) } else { x.replace('\\', "\\\\").replace('|', "\\|") }
    };
    let row = |r: &Vec<String>| {
        let cells: Vec<String> = if rtl { r.iter().rev().map(esc).collect() } else { r.iter().map(esc).collect() };
        format!("| {} |", cells.join(" | "))
    };
    let Some(head) = grid.first() else { return String::new() };
    let mut lines = vec![row(head), format!("|{}|", vec![" --- "; head.len()].join("|"))];
    lines.extend(grid[1..].iter().map(row));
    lines.join("\n")
}

/// An HTML `<table>` for a Markdown document: one row per line and no blank lines, so a
/// CommonMark renderer reads the whole table as one HTML block. Cell text is escaped; `<thead>`
/// appears only for a detected `header`; a right-to-left table keeps its columns in reading
/// visual order under `dir="rtl"` (the first cell is the rightmost column, as in GFM).
pub fn grid_html(header: Option<&[String]>, rows: &Grid) -> String {
    let rtl = rows_rtl(header.into_iter().chain(rows.iter().map(Vec::as_slice)));
    let esc = |x: &str| crate::scripts::html_cell(x);
    let row = |r: &[String], tag: &str| {
        // grid columns run left to right; under dir="rtl" the first cell is the rightmost
        let cell = |c: &String| format!("<{tag}>{}</{tag}>", esc(c));
        let cells: Vec<String> = if rtl { r.iter().rev().map(cell).collect() } else { r.iter().map(cell).collect() };
        format!("<tr>{}</tr>", cells.concat())
    };
    if header.is_none() && rows.is_empty() {
        return String::new();
    }
    let mut lines = vec![if rtl { "<table dir=\"rtl\">".to_string() } else { "<table>".to_string() }];
    if let Some(h) = header {
        lines.push(format!("<thead>{}</thead>", row(h, "th")));
    }
    if !rows.is_empty() {
        lines.push("<tbody>".to_string());
        lines.extend(rows.iter().map(|r| row(r, "td")));
        lines.push("</tbody>".to_string());
    }
    lines.push("</table>".to_string());
    lines.join("\n")
}

pub fn luminance(color: &str) -> f64 {
    let ch = |i: usize| pyc::py_hex(pyc::cp_slice(color, i, i + 2));
    match (ch(1), ch(3), ch(5)) {
        (Some(r), Some(g), Some(b)) => {
            0.2126 * (r as f64 / 255.0) + 0.7152 * (g as f64 / 255.0) + 0.0722 * (b as f64 / 255.0)
        }
        _ => 0.0,
    }
}

type VRule = (f64, f64, f64);

/// Column intervals from inner vertical rules, else from word gutters; `Some(None)` if not a
/// table, `None` once the budget runs out.
#[allow(clippy::too_many_arguments)]
fn table_columns(
    rows: &mut [Row],
    v: &[VRule],
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    p: &Params,
    budget: &mut Budget,
) -> Option<Option<Vec<(f64, f64)>>> {
    // v is sorted by x (x is never NaN)
    let v = &v[v.partition_point(|r| r.0 <= x0 + 2.0)..];
    let v = &v[..v.partition_point(|r| r.0 < x1 - 2.0)];
    // the vertical rules in the x range, then the rows' words (gutter columns)
    if !budget.scan(v.len()) || !budget.spend(rows.len() + row_words(rows)) {
        return None;
    }
    let mut vx: Vec<f64> = v
        .iter()
        .filter(|&&(x, ya, yb)| x0 + 2.0 < x && x < x1 - 2.0 && pmin(yb, y1) - pmax(ya, y0) > 0.5 * (y1 - y0))
        .map(|&(x, _, _)| round1(x))
        .collect();
    vx.sort_by(|a, b| fcmp(*a, *b));
    vx.dedup_by(|a, b| a == b);
    let mut merged: Vec<f64> = Vec::new();
    for x in vx {
        if merged.last().is_none_or(|&m| x - m > 2.0) {
            merged.push(x);
        }
    }
    if !merged.is_empty() && p.sparse_vertical_rules {
        // a few inner rules (a border down one column) among more columns the gutters show:
        // the gutters' columns, when no rule runs through one of them
        let cells: Vec<usize> = rows.iter().map(|r| r.cells.len()).collect();
        for r in rows.iter_mut() {
            r.multi = r.cells.len() >= 2;
        }
        if rows.iter().filter(|r| r.multi).count() >= 2 {
            let gutters = borderless_columns(rows, p);
            if !budget.spend(gutters.len() * row_words(rows)) {
                return None;
            }
            // a gutter that is the space between two words of one line (`Sensor 1` in a grid
            // cell, the words' gap under 0.35 of the font size) is no column boundary
            let wide = gutters.windows(2).all(|g| {
                rows.iter().filter(|r| r.multi).flat_map(|r| &r.cells).all(|l| {
                    let size = pmax(l.size(), 1.0);
                    l.words.windows(2).all(|w| {
                        !(w[0].x1 <= g[0].1 + 1.0 && w[1].x0 >= g[1].0 - 1.0) || w[1].x0 - w[0].x1 >= 0.35 * size
                    })
                })
            });
            if gutters.len() > merged.len() + 1
                && wide
                && merged.iter().all(|&x| gutters.iter().all(|&(a, b)| !(a + 1.0 < x && x < b - 1.0)))
            {
                return Some(Some(gutters));
            }
        }
        for (r, n) in rows.iter_mut().zip(cells) {
            r.multi = r.multi && n >= 2;
        }
    }
    if !merged.is_empty() {
        let mut edges = vec![x0];
        edges.extend(merged);
        edges.push(x1);
        return Some(Some(edges.windows(2).map(|e| (e[0], e[1])).collect()));
    }
    for r in rows.iter_mut() {
        r.multi = r.cells.len() >= 2;
    }
    if rows.iter().filter(|r| r.multi).count() < 2 {
        return Some(None);
    }
    // horizontal rules only (booktabs): the gutters, refined under a spanning header cell
    Some(Some(borderless_columns(rows, p)))
}

struct Group {
    x0: f64,
    x1: f64,
    ys: Vec<f64>,
}

/// Column edges that physically continue from a header separator to the next
/// bottom rule. PDF writers sometimes stroke each divider once per body row.
fn body_columns(v: &[VRule], x0: f64, x1: f64, top: f64, bottom: f64, budget: &mut Budget) -> Option<Vec<(f64, f64)>> {
    let start = v.partition_point(|r| r.0 <= x0 + 2.0);
    let end = v.partition_point(|r| r.0 < x1 - 2.0);
    let dividers = &v[start..end.max(start)];
    if !budget.spend(dividers.len()) {
        return None;
    }
    let mut edges = vec![x0];
    let mut rest = dividers;
    while let Some(&(x, _, _)) = rest.first() {
        let n = rest.partition_point(|r| r.0 <= x + 0.5);
        let mut segments: Vec<_> = rest[..n].iter().filter(|r| r.2 > top && r.1 < bottom).collect();
        segments.sort_by(|a, b| fcmp(a.1, b.1));
        let mut reach = top;
        for segment in segments {
            if segment.1 > reach + 1.0 {
                break;
            }
            reach = reach.max(segment.2);
        }
        if reach >= bottom - 1.0 {
            edges.push(x);
        }
        rest = &rest[n..];
    }
    edges.push(x1);
    Some(edges.windows(2).map(|w| (w[0], w[1])).collect())
}

struct RuledBody {
    members: Vec<usize>,
    cols: Vec<(f64, f64)>,
    bottom: f64,
}

fn has_digit(t: &str) -> bool {
    t.bytes().any(|b| b.is_ascii_digit())
}

/// Whether a row's words (sorted by column, then x) hold two numbers spaced apart in one column
/// that are not one value.
fn spaced_numbers(flat: &[(usize, &Word)]) -> bool {
    let joiner = |t: &str| matches!(t, "-" | "\u{2013}" | "\u{2014}" | "\u{2212}" | "to");
    let digits = |t: &str| t.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_string();
    let plain = |t: &str, n: usize| !t.is_empty() && t.len() <= n && t.bytes().all(|c| c.is_ascii_digit());
    // the column, the last value word, and how far right it and its footnote marks reach
    let mut last: Option<(usize, &Word, f64)> = None;
    // the dash or "to" standing between `last` and the next number
    let mut joined: Option<&Word> = None;
    for &(col, w) in flat {
        if !has_digit(&w.text) {
            if joiner(&w.text) {
                joined = Some(w);
            } else if !w.text.chars().all(|c| matches!(c, '$' | '%' | '#' | '\u{20ac}' | '\u{a3}' | '\u{a5}')) {
                last = None;
                joined = None;
            }
            continue;
        }
        let mut is_mark = false;
        if let Some((lcol, l, reach)) = last
            && lcol == col
        {
            let size = pmax(l.size, 1.0);
            let space = 0.4 * size;
            let (a, b) = (digits(&l.text), digits(&w.text));
            // a footnote mark: one or two digits (bare or in brackets), small or raised, and
            // abutting the value; a bracketed amount is the next column's negative number
            let t = w.text.trim();
            let bracketed = t.starts_with(['(', '[']) && t.ends_with([')', ']']);
            let mark = plain(&b, 2)
                && (!bracketed || t.len() <= 4)
                && joined.is_none()
                && w.x0 - reach <= space
                && (w.size < 0.9 * l.size || w.y1 < l.y1 - 1.0);
            is_mark = mark;
            if w.x0 > reach + 1.0 {
                // a range typed as one value: the dash sits close to a number (or abuts one,
                // with the other a column-aligned space away)
                let ranged = joined.is_some_and(|d| {
                    let (before, after) = (d.x0 - reach, w.x0 - d.x1);
                    (before <= 0.4 * size || after <= 0.4 * size) && before <= 1.6 * size && after <= 1.6 * size
                });
                // a thousand grouped by a hair space, no wider than half a word space
                let grouped =
                    joined.is_none() && plain(&a, 3) && b.len() == 3 && plain(&b, 3) && w.x0 - reach <= 0.15 * size;
                if !ranged && !grouped && !mark {
                    return true;
                }
            }
        }
        last = match last {
            Some((lcol, l, _)) if is_mark && lcol == col => Some((col, l, w.x1)),
            _ => Some((col, w, w.x1)),
        };
        joined = None;
    }
    false
}

/// A stacked header can end at a separator well above the table's bottom.
/// Continue only across physical column dividers with repeated numeric rows.
#[allow(clippy::too_many_arguments)]
fn ruled_body_below(
    page: &Page,
    header: &Group,
    strokes: &[(f64, f64, f64)],
    vertical: &[VRule],
    by_mid: &[(f64, usize)],
    used: &[bool],
    body: f64,
    p: &Params,
    budget: &mut Budget,
) -> Option<Option<RuledBody>> {
    if header.ys.len() < 3 || page.rules_truncated == Some(true) {
        return Some(None);
    }
    let top = *header.ys.last()?;
    let (x0, x1) = (header.x0, header.x1);
    let start = strokes.partition_point(|r| r.2 <= top + 1.0);
    let Some(&(left, right, bottom)) = strokes.get(start) else { return Some(None) };
    if (left - x0).abs() > 2.0 || (right - x1).abs() > 2.0 || bottom - top < 2.0 * body {
        return Some(None);
    }
    let cols = body_columns(vertical, x0, x1, top, bottom, budget)?;
    if !(3..=64).contains(&cols.len()) {
        return Some(None);
    }
    let lo = by_mid.partition_point(|&(m, _)| m <= top + 1.0);
    let hi = by_mid.partition_point(|&(m, _)| m < bottom);
    if hi <= lo {
        return Some(None);
    }
    if !budget.scan(hi - lo) {
        return None;
    }
    let mut members = Vec::new();
    for &(_, i) in &by_mid[lo..hi] {
        let l = &page.lines[i];
        let mid = (l.x0 + l.x1) * 0.5;
        if mid < x0 - 2.0 || mid > x1 + 2.0 {
            continue;
        }
        if used[i] || l.x0 < x0 - 2.0 || l.x1 > x1 + 2.0 {
            return Some(None);
        }
        members.push(i);
    }
    // a cheap charge now, so that a declined block stays bounded; the full charge only when the
    // block is taken (the ordinary path pays for the lines of a declined one)
    if !budget.scan(members.len()) {
        return None;
    }
    let rows = visual_rows(page, &members, p);
    let lookup = ColumnLookup::new(&cols);
    let mut numeric_rows = 0;
    let mut spaced_rows = 0usize;
    let mut filled: Vec<u64> = Vec::new();
    for row in &rows {
        let mut numeric_cols = 0u64;
        let mut filled_cols = 0u64;
        // (column, word) of every word of the row, then of its wrapped lines
        let mut flat: Vec<(usize, &Word)> = Vec::new();
        for cell in row.cells.iter().chain(row.wraps.iter().map(|(_, c)| c)) {
            for word in &cell.words {
                let col = lookup.column((word.x0 + word.x1) * 0.5);
                if word.x0 < cols[col].0 - 2.0 || word.x1 > cols[col].1 + 2.0 {
                    return Some(None);
                }
                numeric_cols |= u64::from(has_digit(&word.text)) << col;
                filled_cols |= 1u64 << col;
                flat.push((col, word));
            }
        }
        // Numbers spaced apart inside one ruled column mean the dividers are not the table's
        // columns (whitespace-aligned values between a few rules); taking them would fuse the
        // digits of different cells. Words are compared one by one, not per cell, since cells
        // only split at about a font size. A footnote or parenthesised marker, the pieces of a
        // range or of a space-grouped thousand, and parts that touch (a typeset fraction) are one
        // value. Any other row declines the table: digits of two numbers are never fused.
        flat.sort_by(|a, b| a.0.cmp(&b.0).then(fcmp(a.1.x0, b.1.x0)));
        if spaced_numbers(&flat) {
            spaced_rows += 1;
        }
        numeric_rows += usize::from(numeric_cols.count_ones() >= 2);
        if numeric_cols.count_ones() >= 2 {
            filled.push(filled_cols);
        }
    }
    if spaced_rows > 0 {
        return Some(None);
    }
    // a few rows are no evidence that the dividers continue down the table's whole length
    // (two rows are enough when both leave the same ruled columns empty)
    let enough =
        numeric_rows >= 3 || (numeric_rows == 2 && rows.len() == 2 && filled.len() == 2 && filled[0] == filled[1]);
    if !enough || numeric_rows * 2 < rows.len() {
        return Some(None);
    }
    // Rows that continue beside the table, outside its rules (the labels of a table whose label
    // column is not boxed, or the other half of one table drawn in two ruled blocks), make this
    // block only part of the table: leave it to the whole-row detection.
    let beside = |l: &Line, row: &Row| {
        (l.base() - row.base).abs() <= 0.6 * body
            && ((l.x1 <= x0 + 2.0 && x0 - l.x1 <= 6.0 * body) || (l.x0 >= x1 - 2.0 && l.x0 - x1 <= 6.0 * body))
    };
    let outside: Vec<&Line> = by_mid[lo..hi]
        .iter()
        .map(|&(_, i)| &*page.lines[i])
        .filter(|l| {
            let mid = (l.x0 + l.x1) * 0.5;
            mid < x0 - 2.0 || mid > x1 + 2.0
        })
        .collect();
    if !budget.scan(rows.len().saturating_mul(outside.len()) + outside.len()) {
        return None;
    }
    let beside_rows = rows.iter().filter(|r| outside.iter().any(|l| beside(l, r))).count();
    if beside_rows >= 2 && beside_rows * 4 >= rows.len() {
        return Some(None);
    }
    // numeric rows going on right under the closing rule: the table is longer than the block the
    // rules enclose, and its last rows would be cut off from it
    let mut bases: Vec<f64> = rows.iter().map(|r| r.base).collect();
    bases.sort_by(|a, b| fcmp(*a, *b));
    let pitch = median(bases.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).collect());
    let last = bases.last().copied().unwrap_or(bottom);
    // rows that go on under the closing rule: words on one baseline with numbers in two ruled
    // columns and no word of prose between them (a source or footnote line is not a row)
    let mut under: Vec<(f64, &Word, usize)> = Vec::new();
    let mut below_last = last;
    for &(_, i) in by_mid[hi..].iter().take_while(|&&(m, _)| m < bottom + 3.0 * body) {
        let l = &page.lines[i];
        let mid = (l.x0 + l.x1) * 0.5;
        let step = l.base() - last;
        if mid >= x0 - 2.0 && mid <= x1 + 2.0 && step > 0.0 && step <= 1.5 * pitch {
            below_last = pmax(below_last, l.base());
            under.extend(l.words.iter().map(|w| (l.base(), w, lookup.column((w.x0 + w.x1) * 0.5))));
        }
    }
    under.sort_by(|a, b| fcmp(a.0, b.0).then(fcmp(a.1.x0, b.1.x0)));
    // a long line of prose with numbers (a source or footnote spanning the table) right under the
    // rule: the ordinary reading of the table and its notes is kept
    let mut wide = std::collections::BTreeMap::<i64, (f64, f64, usize)>::new();
    for &(base, w, _) in &under {
        let e = wide.entry((base * 4.0) as i64).or_insert((f64::INFINITY, f64::NEG_INFINITY, 0));
        *e = (pmin(e.0, w.x0), pmax(e.1, w.x1), e.2 + usize::from(has_digit(&w.text)));
    }
    let below_notes = wide.values().filter(|(a, b, n)| *n >= 2 && b - a >= 0.6 * (x1 - x0)).count();
    let mut below = 0usize;
    let mut k = 0;
    while k < under.len() {
        let mut e = k + 1;
        while e < under.len() && (under[e].0 - under[k].0).abs() <= 0.5 * body {
            e += 1;
        }
        let row = &under[k..e];
        let numeric: Vec<usize> = (0..row.len()).filter(|&j| has_digit(&row[j].1.text)).collect();
        let columns: std::collections::BTreeSet<usize> = numeric.iter().map(|&j| row[j].2).collect();
        let prose_between = numeric.first().zip(numeric.last()).is_some_and(|(&f, &l)| {
            row[f..l].iter().any(|(_, w, _)| w.text.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        });
        if columns.len() >= 2 && !prose_between {
            below += 1;
        }
        k = e;
    }
    if !budget.scan(below + 1) {
        return None;
    }
    // (unless the next rule follows them closely: they are the next band of a table ruled in bands)
    let sectioned = strokes[start + 1..].first().is_some_and(|r| r.2 <= below_last + 4.0 * pitch);
    if (below >= 1 || below_notes >= 1) && !sectioned {
        return Some(None);
    }
    if !budget.spend(lines_work(&page.lines, &members)) {
        return None;
    }
    Some(Some(RuledBody { members, cols, bottom }))
}

/// The most header levels (rule bands) read as one multi-level header.
const MAX_HEAD_LEVELS: usize = 4;

/// A multi-level header at the top of a ruled table read band by band: the bands above a rule
/// that does not span the table (it runs under some header cells only), and the band under the
/// last such rule, when the rule under that band spans the table. Each band is cut into the
/// table's columns; two columns of a band are one cell unless a vertical rule crosses the band
/// between them (or, with no vertical rule in the header, unless no text bridges the gap), and a
/// cell goes on into the band below where no rule separates them. The cells must be rectangles.
/// Returns the header's bands that hold text (its levels) and their cells, or `None` when the
/// top is not such a header. Charges the slots, rules and words it visits.
#[allow(clippy::too_many_arguments)]
fn ruled_header(
    rows: &[Row],
    ys: &[f64],
    cols: &[(f64, f64)],
    v: &[VRule],
    hs: &[(f64, f64, f64)],
    x0: f64,
    x1: f64,
    full_divider: bool,
    p: &Params,
    budget: &mut Budget,
) -> Option<Option<(Vec<Vec<HeadCell>>, f64)>> {
    let nc = cols.len();
    if ys.len() < 3 || !(2..=64).contains(&nc) || rows.iter().any(|r| r.base < ys[0] - 1.0) {
        return Some(None);
    }
    let nb = ys.len() - 1;
    // the strokes at y (hs is sorted by y): whether one covers [a, b]
    let covers = |y: f64, a: f64, b: f64, budget: &mut Budget| -> Option<bool> {
        let lo = hs.partition_point(|r| r.2 < y - 1.5);
        let hi = hs.partition_point(|r| r.2 <= y + 1.5).max(lo);
        budget.scan(hi - lo).then(|| hs[lo..hi].iter().any(|r| r.0 <= a + 1.0 && r.1 >= b - 1.0))
    };
    // the share of [x0, x1] the strokes at y cover together (rules drawn cell by cell leave small
    // gaps at the crossings): a rule across the table covers 95% of it
    let across = |y: f64, budget: &mut Budget| -> Option<bool> {
        let lo = hs.partition_point(|r| r.2 < y - 1.5);
        let hi = hs.partition_point(|r| r.2 <= y + 1.5).max(lo);
        if !budget.scan(hi - lo) {
            return None;
        }
        let mut iv: Vec<(f64, f64)> =
            hs[lo..hi].iter().map(|r| (pmax(r.0, x0), pmin(r.1, x1))).filter(|r| r.1 > r.0).collect();
        iv.sort_by(|a, b| fcmp(a.0, b.0));
        let (mut covered, mut end) = (0.0, x0);
        for (a, b) in iv {
            if b > end {
                covered += b - pmax(a, end);
                end = b;
            }
        }
        Some(covered >= 0.95 * (x1 - x0))
    };
    let mut depth = 0;
    for k in 1..=MAX_HEAD_LEVELS.min(nb - 1) {
        if !across(ys[k], budget)? {
            depth = k + 1;
        }
    }
    if full_divider {
        if depth != 0 || !across(ys[0], budget)? {
            return Some(None);
        }
        depth = 2;
    }
    if depth == 0 || depth >= nb || !across(ys[depth], budget)? {
        return Some(None);
    }
    // each row in the first band that holds it, as the band reading places it
    // (the first band whose lower rule is not above the baseline by more than a point: a binary
    // search, as the bands are ordered)
    let band_of = |r: &Row| {
        let k = ys.partition_point(|&y| y + 1.0 < r.base).saturating_sub(1);
        (k < nb && ys[k] - 1.0 <= r.base && r.base <= ys[k + 1] + 1.0).then_some(k)
    };
    let levels: Vec<usize> = (0..depth).filter(|&k| rows.iter().any(|r| band_of(r) == Some(k))).collect();
    let nl = levels.len();
    if nl < 2 || !budget.spend(nl * nc + row_words(rows)) {
        return Some(None);
    }
    let lo = v.partition_point(|r| r.0 <= x0 + 2.0);
    let hi = v.partition_point(|r| r.0 < x1 - 2.0).max(lo);
    let inner = &v[lo..hi];
    if !budget.scan(inner.len()) {
        return None;
    }
    let header_v = inner.iter().any(|&(_, ya, yb)| ya < ys[depth] - 1.0 && yb > ys[0] + 1.0);
    // union-find over the slots (level, column)
    let mut parent: Vec<usize> = (0..nl * nc).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let join = |parent: &mut Vec<usize>, a: usize, b: usize| {
        let (ra, rb) = (root(parent, a), root(parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
        }
    };
    for (li, &k) in levels.iter().enumerate() {
        let mid = (ys[k] + ys[k + 1]) / 2.0;
        // without vertical rules each gutter looks at the band's words
        let level_rows: Vec<&Row> = rows.iter().filter(|r| band_of(r) == Some(k)).collect();
        if !header_v {
            let level_words: usize = level_rows.iter().map(|r| r.all_words().count()).sum();
            if !budget.spend(level_words.saturating_mul(nc)) {
                return None;
            }
        }
        for c in 0..nc - 1 {
            let (a, b) = (cols[c].1, cols[c + 1].0);
            let separated = if header_v {
                // a vertical rule between the two columns' middles (columns split at a numeric
                // gap meet, so the gap alone may be empty)
                let (ca, cb) = ((cols[c].0 + cols[c].1) / 2.0, (cols[c + 1].0 + cols[c + 1].1) / 2.0);
                let from = inner.partition_point(|r| r.0 < pmin(pmin(a, b) - 2.0, ca));
                let to = inner.partition_point(|r| r.0 <= pmax(pmax(a, b) + 2.0, cb)).max(from);
                if !budget.scan(to - from) {
                    return None;
                }
                inner[from..to].iter().any(|&(_, ya, yb)| ya <= mid + 1.0 && yb >= mid - 1.0)
            } else {
                // no vertical rule: a word of this band across the middle of the gap (a cell
                // spanning it; words that merely sit either side of it, as the columns' own
                // headers do, do not)
                // middle; or a rule under the band, not across the table, under both columns
                // (booktabs `\\cmidrule` under a spanning cell)
                let m = (a + b) / 2.0;
                let (ma, mb) = ((cols[c].0 + cols[c].1) / 2.0, (cols[c + 1].0 + cols[c + 1].1) / 2.0);
                let crossed = level_rows.iter().any(|r| r.all_words().any(|w| w.x0 < m && w.x1 > m));
                // the underline joins the columns only under one phrase across the gap: two
                // words of a line either side of its middle, a word space apart (labels that
                // each sit over their own column, `2019` and `2020`, are further apart)
                let phrase = level_rows.iter().any(|r| {
                    r.cells.iter().any(|cell| {
                        cell.words.windows(2).any(|w| {
                            (w[0].x0 + w[0].x1) / 2.0 < m
                                && (w[1].x0 + w[1].x1) / 2.0 > m
                                && w[1].x0 - w[0].x1 <= 0.6 * pmax(w[0].size, 1.0)
                        })
                    })
                });
                // or one label over the underline with nothing over one of the two columns
                // (`Stroke` centred over `no. | Rate | (95% CI)`)
                let in_col = |j: usize| {
                    level_rows.iter().any(|r| {
                        r.all_words().any(|w| {
                            let mid = (w.x0 + w.x1) / 2.0;
                            cols[j].0 - 1.0 <= mid && mid <= cols[j].1 + 1.0
                        })
                    })
                };
                let alone = !in_col(c) || !in_col(c + 1);
                let underlined = (phrase || alone) && !across(ys[k + 1], budget)? && covers(ys[k + 1], ma, mb, budget)?;
                !(crossed || underlined)
            };
            if !separated {
                join(&mut parent, li * nc + c, li * nc + c + 1);
            }
        }
    }
    // a band's cells (its runs of joined columns) go on into the band below where no rule
    // separates them and that band has a cell over exactly the same columns: a wide upper cell
    // never takes in the narrower cells under it
    let mut ends: Vec<Vec<usize>> = Vec::with_capacity(nl);
    for li in 0..nl {
        let mut e = Vec::new();
        for c in 0..nc {
            if c + 1 == nc || root(&mut parent, li * nc + c) != root(&mut parent, li * nc + c + 1) {
                e.push(c);
            }
        }
        ends.push(e);
    }
    // per slot: whether its words hold a letter, and whether it has words and none does (a value)
    let lookup = ColumnLookup::new(cols);
    let mut letters = vec![false; nl * nc];
    let mut words_in = vec![false; nl * nc];
    for r in rows {
        let Some(li) = band_of(r).and_then(|k| levels.iter().position(|&l| l == k)) else { continue };
        for w in r.all_words() {
            let slot = li * nc + lookup.column((w.x0 + w.x1) / 2.0);
            words_in[slot] = true;
            letters[slot] |= w.text.chars().any(char::is_alphabetic);
        }
    }
    let value = |slot: usize| words_in[slot] && !letters[slot];
    for li in 0..nl.saturating_sub(1) {
        let (k, next) = (levels[li], levels[li + 1]);
        let mut start = 0;
        for &end in &ends[li] {
            let same = ends[li + 1].contains(&end) && (start == 0 || ends[li + 1].contains(&(start - 1)));
            // a label over a value in the same columns is a header over a data row: the bands
            // reach into the body
            if same && (start..=end).any(|c| letters[li * nc + c] && value((li + 1) * nc + c)) {
                return Some(None);
            }
            let mut ruled = false;
            if same {
                for c in start..=end {
                    let m = (cols[c].0 + cols[c].1) / 2.0;
                    for &y in &ys[k + 1..=next] {
                        ruled |= covers(y, m - 1.0, m + 1.0, budget)?;
                    }
                }
            }
            if same && !ruled {
                join(&mut parent, li * nc + start, (li + 1) * nc + start);
            }
            start = end + 1;
        }
    }
    // every cell a rectangle: (first level, first column, last level, last column, slots)
    let mut rect: std::collections::BTreeMap<usize, (usize, usize, usize, usize, usize)> = Default::default();
    for slot in 0..nl * nc {
        let r = root(&mut parent, slot);
        let (l, c) = (slot / nc, slot % nc);
        let e = rect.entry(r).or_insert((l, c, l, c, 0));
        *e = (e.0.min(l), e.1.min(c), e.2.max(l), e.3.max(c), e.4 + 1);
    }
    if rect.values().any(|&(l0, c0, l1, c1, n)| (l1 - l0 + 1) * (c1 - c0 + 1) != n) {
        return Some(None);
    }
    // no cell spans columns: an ordinary header (perhaps stacked lines), read as before
    if rect.values().all(|&(_, c0, _, c1, _)| c0 == c1) {
        return Some(None);
    }
    // (checked once the text is known, below: a cell without text spans nothing; open space
    // beside a header is not a header cell)
    // the cells' text: each line of a band in order, its words by column, joined as a
    // paragraph's lines are
    let mut text: std::collections::BTreeMap<usize, String> = Default::default();
    for r in rows {
        let Some(li) = band_of(r).and_then(|k| levels.iter().position(|&l| l == k)) else { continue };
        let mut parts: std::collections::BTreeMap<usize, Vec<Word>> = Default::default();
        for c in &r.cells {
            for w in &c.words {
                let col = lookup.column((w.x0 + w.x1) / 2.0);
                parts.entry(root(&mut parent, li * nc + col)).or_default().push(w.clone());
            }
        }
        for (cell, ws) in parts {
            crate::prose::append_line(text.entry(cell).or_default(), &line_text(ws), p);
        }
    }
    if rect.iter().any(|(r, &(l0, c0, l1, c1, _))| (l1 > l0 || c1 > c0) && text.get(r).is_none_or(|t| t.is_empty())) {
        return Some(None);
    }
    // a header holds labels, years and column numbers, not data: a value with a decimal point or
    // separator, or of five digits or more, means the bands reach into the body
    let data = |t: &str| {
        t.split_whitespace().any(|w| {
            let digits = w.bytes().filter(|b| b.is_ascii_digit()).count();
            digits >= 5 || (digits >= 1 && numeric(w) && w.bytes().any(|b| b == b'.' || b == b','))
        })
    };
    if text.values().any(|t| data(t)) {
        return Some(None);
    }
    // a cell spanning columns is a label: a number in it other than a year or a range of years
    // (`2014-15`) is a data row the header bands reach into
    let year = |w: &str| {
        let d: Vec<&str> = w.split(['-', '\u{2013}', '/']).collect();
        d.iter().all(|x| x.len() >= 2 && x.len() <= 4 && x.bytes().all(|b| b.is_ascii_digit())) && d[0].len() == 4
    };
    let wide_number = rect.iter().any(|(r, &(_, c0, _, c1, _))| {
        c1 > c0
            && text.get(r).is_some_and(|t| {
                t.split_whitespace().any(|w| {
                    let w = w.trim_matches(|c: char| !c.is_alphanumeric());
                    !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit() || b == b'-' || b == b'/') && !year(w)
                })
            })
    });
    if wide_number {
        return Some(None);
    }
    let mut head: Vec<Vec<HeadCell>> = vec![Vec::new(); nl];
    for (r, &(l0, c0, l1, c1, _)) in &rect {
        head[l0].push(HeadCell {
            text: text.get(r).cloned().unwrap_or_default(),
            col: c0,
            colspan: c1 - c0 + 1,
            rowspan: l1 - l0 + 1,
        });
    }
    for level in &mut head {
        level.sort_by_key(|c| c.col);
    }
    Some(Some((head, ys[depth])))
}

/// The cells of a multi-level header over the columns `keep` (in order) of the columns it was
/// built on: spans shrink to the kept columns, and a cell over none is dropped.
fn keep_head(head: Vec<Vec<HeadCell>>, keep: &[usize]) -> Vec<Vec<HeadCell>> {
    head.into_iter()
        .map(|level| {
            level
                .into_iter()
                .filter_map(|c| {
                    let inside = |k: &usize| (c.col..c.col + c.colspan).contains(k);
                    let first = keep.iter().position(|k| inside(k))?;
                    let colspan = keep.iter().filter(|k| inside(k)).count();
                    Some(HeadCell { col: first, colspan, ..c })
                })
                .collect()
        })
        .collect()
}

/// A continuous horizontal divider can separate two header tiers. Require a coarser
/// partition above it and the same finer partition in the leaf and body bands.
/// Check this before individual boxed regions can claim fragments of the body.
fn grouped_grid(
    page: &Page,
    ids: &[usize],
    margin_ids: &[usize],
    g: &Group,
    v: &[VRule],
    hs: &[(f64, f64, f64)],
    p: &Params,
    budget: &mut Budget,
) -> Option<Option<RuledTable>> {
    let ys = &g.ys;
    if ys.len() < 5 || v.is_empty() {
        return Some(None);
    }
    let (x0, x1, y0, y1) = (g.x0, g.x1, ys[0], *ys.last()?);
    let lo = v.partition_point(|r| r.0 < x0 - 1.0);
    let hi = v.partition_point(|r| r.0 <= x1 + 1.0).max(lo);
    let rules = &v[lo..hi];
    if !budget.scan(rules.len().saturating_mul(2)) {
        return None;
    }
    let cuts = |a: f64, b: f64| {
        let mut xs = Vec::new();
        for &(x, top, bottom) in rules {
            if top <= a + 1.0 && bottom >= b - 1.0 && xs.last().is_none_or(|&prev| x - prev > 2.0) {
                xs.push(x);
            }
        }
        xs
    };
    let upper = cuts(y0, ys[1]);
    let edges = cuts(ys[1], ys[2]);
    if page.rules_truncated == Some(true)
        || upper.len() < 3
        || upper.len() >= edges.len()
        || edges.len() > 65
        || upper[0] > x0 + 1.0
        || upper[upper.len() - 1] < x1 - 1.0
        || edges[0] > x0 + 1.0
        || edges[edges.len() - 1] < x1 - 1.0
        || upper.iter().any(|x| !edges.iter().any(|y| (x - y).abs() <= 1.0))
        || (ys.len() - 1) * (edges.len() - 1) > 1024
    {
        return Some(None);
    }
    if !budget.scan(rules.len().saturating_mul(ys.len() - 3)) {
        return None;
    }
    for pair in ys[2..].windows(2) {
        let body = cuts(pair[0], pair[1]);
        if body.len() != edges.len() || body.iter().zip(&edges).any(|(x, y)| (x - y).abs() > 1.0) {
            return Some(None);
        }
    }
    if !budget.scan(ids.len() + margin_ids.len()) {
        return None;
    }
    let members: Vec<_> = ids
        .iter()
        .chain(margin_ids)
        .copied()
        .filter(|&i| {
            let l = &page.lines[i];
            x0 - 1.0 <= l.x0 && l.x1 <= x1 + 1.0 && y0 - 1.0 <= l.y0 && l.y1 <= y1 + 1.0
        })
        .collect();
    if !budget.spend(lines_work(&page.lines, &members)) {
        return None;
    }
    let rows = visual_rows(page, &members, p);
    if rows.len() != ys.len() - 1
        || rows.iter().zip(ys.windows(2)).any(|(r, b)| r.base <= b[0] + 1.0 || r.base >= b[1] - 1.0)
    {
        return Some(None);
    }
    let cols: Vec<_> = edges.windows(2).map(|w| (w[0], w[1])).collect();
    let Some((head, _)) = ruled_header(&rows, ys, &cols, v, hs, x0, x1, true, p, budget)? else { return Some(None) };
    if head.len() != 2
        || head[0].len() != upper.len() - 1
        || head[0].iter().any(|c| c.colspan > 1 && c.text.len() > 128)
        || head[1].len() != cols.len()
        || head.iter().flatten().any(|c| !c.text.chars().any(char::is_alphabetic))
    {
        return Some(None);
    }
    if !budget.spend(rows.len() * cols.len() + row_words(&rows)) {
        return None;
    }
    // A missing stroke between independent labels is not a parent. Require a
    // single centred phrase over each group, without a column-sized word gap.
    let mut phrases = vec![Vec::new(); upper.len() - 1];
    for w in rows[0].all_words() {
        let k = upper.partition_point(|&x| x <= (w.x0 + w.x1) / 2.0).saturating_sub(1);
        if k >= phrases.len() || w.x0 < upper[k] - 1.0 || w.x1 > upper[k + 1] + 1.0 {
            return Some(None);
        }
        phrases[k].push(w);
    }
    for (k, words) in phrases.iter_mut().enumerate() {
        if words.is_empty() {
            return Some(None);
        }
        words.sort_by(|a, b| fcmp(a.x0, b.x0));
        let offset = (words[0].x0 + words.last()?.x1 - upper[k] - upper[k + 1]) / 2.0;
        if head[0][k].colspan > 1
            && (offset.abs() > 0.12 * (upper[k + 1] - upper[k])
                || words.windows(2).any(|w| w[1].x0 - w[0].x1 > w[0].size))
        {
            return Some(None);
        }
    }
    let mut grid = vec![compound_header(&head, cols.len())];
    let lookup = ColumnLookup::new(&cols);
    for r in &rows[2..] {
        let mut cells = vec![Vec::new(); cols.len()];
        for w in r.all_words() {
            let k = lookup.column((w.x0 + w.x1) / 2.0);
            if w.x0 < cols[k].0 - 1.0 || w.x1 > cols[k].1 + 1.0 {
                return Some(None);
            }
            cells[k].push(w.clone());
        }
        grid.push(cells.into_iter().map(line_text).collect());
    }
    let table = Table {
        rows: grid,
        cols,
        head,
        header_row: true,
        spans: None,
        sparse: false,
        band_header: false,
        prose: Vec::new(),
        even_spans: false,
    };
    Some(Some((members, table, (x0, y0, x1, y1))))
}

/// Two complete bands above a sparse grid. Preserve phrases before the
/// gutter reader can join neighbouring unit labels or split a parent.
/// The whitespace between parents must match a leaf gap, in order.
fn spaced_header(rows: &[Row], ys: &[f64]) -> Option<(Vec<Vec<HeadCell>>, Vec<(f64, f64)>)> {
    if !(3..=4).contains(&ys.len())
        || rows.len() < 2
        || rows[0].base <= ys[0]
        || rows[0].base >= ys[1]
        || rows[1].base <= ys[1]
        || rows[1].base >= ys[2]
        || rows.get(2).is_some_and(|r| r.base <= ys[2])
    {
        return None;
    }
    let phrases = |row: &Row| {
        let mut words: Vec<_> = row.all_words().take(129).collect();
        if words.len() > 128 || !row.wraps.is_empty() {
            return None;
        }
        words.sort_by(|a, b| fcmp(a.x0, b.x0));
        let mut spans: Vec<(f64, f64, String)> = Vec::new();
        for (i, &w) in words.iter().enumerate() {
            if w.text.is_empty() || w.text.len() > 96 || has_digit(&w.text) {
                return None;
            }
            // A raised math circle attached to a temperature unit.
            let text_value = if w.text.as_ref() == "◦"
                && words.get(i + 1).is_some_and(|u| {
                    matches!(u.text.as_ref(), "C" | "F") && u.base > w.base && u.x0 - w.x1 < 0.15 * u.size
                }) {
                "°"
            } else {
                &w.text
            };
            if let Some((_, end, text)) = spans.last_mut()
                && w.x0 - *end < 0.65 * row.size
            {
                if w.x0 < *end - 1. {
                    return None;
                }
                if w.x0 - *end > 0.15 * row.size {
                    text.push(' ');
                }
                text.push_str(text_value);
                *end = w.x1;
            } else {
                spans.push((w.x0, w.x1, text_value.to_string()));
            }
        }
        Some(spans)
    };
    let upper = phrases(&rows[0])?;
    let lower = phrases(&rows[1])?;
    let n = lower.len();
    if !(6..=64).contains(&n)
        || upper.len() < 3
        || upper.len() + 2 > n
        || upper.iter().chain(&lower).any(|c| !c.2.chars().any(char::is_alphabetic) || c.2.len() > 96)
    {
        return None;
    }
    // When every parent is centred over its children, their widths need
    // not be similar. Accept this partition only if it covers all leaves.
    // Otherwise use the gaps for right-aligned units.
    let mut first = 0;
    let centered: Option<Vec<usize>> = upper
        .iter()
        .map(|&(a, b, _)| {
            let end = (first..n).find(|&last| ((lower[first].0 + lower[last].1) - (a + b)).abs() <= 2.)? + 1;
            first = end;
            Some(end)
        })
        .collect();
    let centered = centered.filter(|ends| ends.last() == Some(&n));
    let mut start = 0;
    let mut top = Vec::new();
    for (i, (x0, x1, text)) in upper.iter().enumerate() {
        let end = if let Some(next) = upper.get(i + 1) {
            let cut = (x1 + next.0) / 2.;
            let k = if let Some(ends) = &centered {
                ends[i]
            } else {
                (1..n).min_by(|&a, &b| {
                    let d = |j: usize| ((lower[j - 1].1 + lower[j].0) / 2. - cut).abs();
                    fcmp(d(a), d(b))
                })?
            };
            if lower[k - 1].1 > next.0 + 1. || lower[k].0 < x1 - 1. {
                return None;
            }
            k
        } else {
            n
        };
        if end <= start {
            return None;
        }
        if *x1 < lower[start].0 || *x0 > lower[end - 1].1 {
            return None;
        }
        top.push(HeadCell { text: text.clone(), col: start, colspan: end - start, rowspan: 1 });
        start = end;
    }
    if top.iter().filter(|c| c.colspan > 1).count() < 2 {
        return None;
    }
    let cols = lower.iter().map(|c| (c.0, c.1)).collect();
    let leaves = lower
        .into_iter()
        .enumerate()
        .map(|(col, (_, _, text))| HeadCell { col, text, colspan: 1, rowspan: 1 })
        .collect();
    Some((vec![top, leaves], cols))
}

pub(crate) fn tracks_match(labels: &[(f64, f64)], body: &[(f64, f64)]) -> bool {
    labels.len() == body.len() && labels.iter().zip(body).all(|(&(a, b), &(x, y))| a <= y + 1. && b >= x - 1.)
}

/// Tables outlined by vector rules (doppler -rules): [(members, grid, bbox)].
pub fn ruled_tables(
    page: &Page,
    ids: &[usize],
    margin_ids: &[usize],
    body: f64,
    p: &Params,
    format: TableFormat,
    budget: &mut Budget,
) -> Option<Vec<RuledTable>> {
    if page.rules.is_empty() {
        return Some(Vec::new());
    }
    // indexing the lines by middle and by baseline, and classifying, sorting, joining and
    // grouping the rules: a few sorts of the page's lines and rules
    if !budget.spend(2 * (ids.len() + page.rules.len())) {
        return None;
    }
    // Baseline discovery is shared by GFM and HTML; span work is charged separately.
    let lines: &[Rc<Line>] = &page.lines;
    // (vertical middle, id) in ascending order, for the lines inside a y band; every middle is
    // finite or infinite (never NaN: coordinates are finite), so the order is a total one
    let mut by_mid: Vec<(f64, usize)> = ids.iter().map(|&i| ((lines[i].y0 + lines[i].y1) / 2.0, i)).collect();
    by_mid.sort_by(|a, b| fcmp(a.0, b.0));
    let ids_ascending = ids.windows(2).all(|w| w[0] < w[1]);
    let mut h: Vec<(f64, f64, f64)> = Vec::new();
    // the edges of rules drawn as filled bars
    let mut bar_ys: Vec<f64> = Vec::new();
    let mut strokes = Vec::new();
    let mut v: Vec<VRule> = Vec::new();
    for r in &page.rules {
        let (w, hh) = (r.x1 - r.x0, r.y1 - r.y0);
        if r.boxed {
            // shaded rows and headers: their top and bottom edges separate rows; skip page backgrounds
            if w >= 0.5 * body && w < 0.95 * page.width && hh < 0.5 * page.height {
                h.push((r.x0, r.x1, r.y0));
                h.push((r.x0, r.x1, r.y1));
                bar_ys.push(r.y0);
                bar_ys.push(r.y1);
            }
        } else if luminance(&r.color) > p.rule_max_lum {
            continue;
        } else if w >= hh && w >= 0.5 * body {
            let stroke = (r.x0, r.x1, (r.y0 + r.y1) / 2.0);
            h.push(stroke);
            strokes.push(stroke);
        } else if hh > w && hh >= 0.8 * body {
            v.push(((r.x0 + r.x1) / 2.0, r.y0, r.y1));
        }
    }
    // The vertical rules are indexed by x for local boundary searches.
    v.sort_by(|a, b| fcmp(a.0, b.0));
    strokes.sort_by(|a, b| fcmp(a.2, b.2));
    let full_stroke_at = |left: f64, right: f64, y: f64, budget: &mut Budget| -> Option<bool> {
        let start = strokes.partition_point(|r| r.2 < y - 1.0);
        let end = strokes.partition_point(|r| r.2 <= y + 1.0);
        budget
            .scan(end - start)
            .then(|| strokes[start..end].iter().any(|&(a, b, _)| a <= left + 1.0 && b >= right - 1.0))
    };
    let sides_end_at = |left: f64, right: f64, top: f64, bottom: f64, budget: &mut Budget| -> Option<bool> {
        for edge in [left, right] {
            let start = v.partition_point(|r| r.0 < edge - 1.0);
            let end = v.partition_point(|r| r.0 <= edge + 1.0);
            if !budget.scan(2 * (end - start)) {
                return None;
            }
            let mut ends_here = false;
            for &(_, a, b) in &v[start..end] {
                // Cell-by-cell sides can resume just past a horizontal seam.
                // Treat the stroke width as part of the join tolerance.
                if a <= bottom + 1.0 && b > bottom + 1.0 {
                    return Some(false);
                }
                ends_here |= a <= top + 1.0 && (b - bottom).abs() <= 1.0;
            }
            if !ends_here {
                return Some(false);
            }
        }
        Some(true)
    };
    // join collinear segments that touch (cell borders drawn cell by cell)
    let mut edges = bar_ys.clone();
    edges.sort_by(|a, b| fcmp(*a, *b));
    let cell_gap = |y: f64| near_any(&edges, y, 0.01);
    h.sort_by(|a, b| fcmp(round0(a.2), round0(b.2)).then(fcmp(a.0, b.0)));
    let mut joined: Vec<(f64, f64, f64)> = Vec::new();
    for (x0, x1, y) in h {
        match joined.last_mut() {
            // shaded cells set a few points apart (cell spacing) are still one band's edge
            Some(j) if (j.2 - y).abs() <= 1.0 && x0 <= j.1 + if cell_gap(y) { 0.6 * body } else { 2.0 } => {
                *j = (j.0, pmax(j.1, x1), j.2)
            }
            _ => joined.push((x0, x1, y)),
        }
    }
    let mut h: Vec<(f64, f64, f64)> = joined.into_iter().filter(|h| h.1 - h.0 >= p.rule_min_len * body).collect();
    h.sort_by(|a, b| fcmp(a.2, b.2));
    let mut groups: Vec<Group> = Vec::new();
    // the x extent of each rule a group took, in the order of its `ys`
    let mut extents: Vec<Vec<(f64, f64)>> = Vec::new();
    // Groups (in creation order) whose last rule is close enough to take the next one. Rules
    // come in ascending y and a group's last y only moves when it takes a rule, so once
    // `y - last` exceeds the gap it does for every later rule: dropping such groups leaves the
    // first match unchanged without rescanning every group for every rule.
    let mut open: Vec<usize> = Vec::new();
    let gap = p.rule_row_gap * body;
    // the lines between two rules (middles strictly between, centres inside x0..x1) are table
    // rows: some split into cells, none is a long line of prose
    let body_rows = |a: f64, b: f64, x0: f64, x1: f64, budget: &mut Budget| {
        let lo = by_mid.partition_point(|&(m, _)| m <= a);
        let hi = by_mid.partition_point(|&(m, _)| m < b).max(lo);
        if hi - lo > 400 {
            return false;
        }
        let (mut cells, mut any) = (false, false);
        for &(_, i) in &by_mid[lo..hi] {
            let l = &lines[i];
            if !budget.spend(1 + l.words.len()) {
                return false;
            }
            let mx = (l.x0 + l.x1) / 2.0;
            if mx < x0 - 2.0 || mx > x1 + 2.0 {
                continue;
            }
            any = true;
            if l.words.len() >= 6 && l.x1 - l.x0 > 0.6 * (x1 - x0) {
                return false;
            }
            cells |= segment_count(l, p) >= 2;
        }
        // separate lines per cell share baselines with others
        any && (cells || {
            let mut bases: Vec<f64> = by_mid[lo..hi].iter().map(|&(_, i)| lines[i].base()).collect();
            bases.sort_by(|a, b| fcmp(*a, *b));
            bases.windows(2).any(|w| (w[1] - w[0]).abs() <= 1.0)
        })
    };
    bar_ys.sort_by(|a, b| fcmp(*a, *b));
    let bar_edge = |y: f64| near_any(&bar_ys, y, 1.0);
    // whether the lines between two rules are one row of cells whose first cell wraps (one
    // baseline with several cells, the other lines starting where that row starts), and how
    // many rows of cells they hold
    let one_row_band = |a: f64, b: f64, x0: f64, x1: f64, budget: &mut Budget| {
        let lo = by_mid.partition_point(|&(m, _)| m <= a);
        let hi = by_mid.partition_point(|&(m, _)| m < b).max(lo);
        if hi - lo > 200 {
            return Some((false, usize::MAX));
        }
        let ids: Vec<usize> = by_mid[lo..hi]
            .iter()
            .map(|&(_, i)| i)
            .filter(|&i| {
                let mx = (lines[i].x0 + lines[i].x1) / 2.0;
                x0 - 2.0 <= mx && mx <= x1 + 2.0
            })
            .collect();
        // Segment counts are inspected up to five times per candidate.
        for &i in &ids {
            if !budget.spend(5 * lines[i].words.len()) {
                return None;
            }
        }
        // (base, several cells) of each line, by base: each test below is a binary search
        let mut by_base: Vec<(f64, bool)> =
            ids.iter().map(|&i| (lines[i].base(), segment_count(&lines[i], p) >= 2)).collect();
        by_base.sort_by(|x, y| fcmp(x.0, y.0));
        let near = |y: f64| {
            let lo = by_base.partition_point(|e| e.0 < y - 1.0);
            let hi = by_base.partition_point(|e| e.0 <= y + 1.0).max(lo);
            &by_base[lo..hi]
        };
        let bases: Vec<f64> = by_base.iter().map(|e| e.0).collect();
        let mut rows = 0;
        let mut k = 0;
        while k < bases.len() {
            let mut j = k + 1;
            while j < bases.len() && bases[j] - bases[k] <= 1.0 {
                j += 1;
            }
            let multi = j - k >= 2 || near(bases[k]).iter().any(|e| e.1);
            rows += multi as usize;
            k = j;
        }
        // the other lines continue the row's first cell: they start where it starts
        let in_row = |i: usize| segment_count(&lines[i], p) >= 2 || near(lines[i].base()).len() >= 2;
        let first_x = ids.iter().filter(|&&i| in_row(i)).map(|&i| lines[i].x0).fold(f64::INFINITY, pmin);
        let wraps_first = ids.iter().all(|&i| in_row(i) || (lines[i].x0 - first_x).abs() <= 2.0);
        // the row fills its band: wrapped lines under it, and no empty space above or below
        // (a gap between two stacked tables leaves space)
        let top = ids.iter().map(|&i| lines[i].y0).fold(f64::INFINITY, pmin);
        let bottom = ids.iter().map(|&i| lines[i].y1).fold(f64::NEG_INFINITY, pmax);
        let size = ids.iter().map(|&i| lines[i].size()).fold(1.0, pmax);
        let fills = top - a <= 0.8 * size && b - bottom <= 0.8 * size;
        let wrapped = ids.iter().any(|&i| !in_row(i));
        Some((!ids.is_empty() && ids.len() <= 12 && rows == 1 && wraps_first && wrapped && fills, rows))
    };
    // the joined horizontal rules, kept for the booktabs test below (thin stroked rules only:
    // a rule drawn as a filled bar gives two edges, and such groups split as they always did)
    let hs: Vec<(f64, f64, f64)> = h.iter().copied().filter(|r| !bar_edge(r.2)).collect();
    for (x0, x1, y) in h {
        // the open groups (thousands when disjoint rules share a y)
        if !budget.scan(open.len()) {
            return None;
        }
        let mut hit = None;
        // a horizontal-only (booktabs) table: its top, middle and bottom rules span the table
        // and can be far apart around a tall body; a rule of the group's width takes a longer
        // gap when the lines between are short table cells, never prose
        let mut long_gap = |g: &Group, l: f64| {
            let w = g.x1 - g.x0;
            (x0 - g.x0).abs() <= 0.05 * w + 2.0
                && (x1 - g.x1).abs() <= 0.05 * w + 2.0
                && y - l <= 4.0 * gap
                && body_rows(l, y, g.x0, g.x1, budget)
        };
        open.retain(|&gi| {
            let g = &groups[gi];
            if !g.ys.last().is_some_and(|&l| y - l <= gap || long_gap(g, l)) {
                return false;
            }
            if hit.is_none() {
                let ov = pmin(x1, g.x1) - pmax(x0, g.x0);
                if ov >= 0.8 * pmin(x1 - x0, g.x1 - g.x0) {
                    hit = Some(gi);
                }
            }
            true
        });
        if !budget.spend(0) {
            return None;
        }
        match hit.map(|gi| &mut groups[gi]) {
            Some(g) => {
                g.ys.push(y);
                if let Some(index) = hit {
                    extents[index].push((x0, x1));
                }
                g.x0 = pmin(g.x0, x0);
                g.x1 = pmax(g.x1, x1);
                // A complete bottom stroke ends this component even when
                // aligned rules from a second grid follow within the row gap.
                if y > g.ys[0] + 1.0
                    && sides_end_at(g.x0, g.x1, g.ys[0], y, budget)?
                    && full_stroke_at(g.x0, g.x1, y, budget)?
                    && let Some(index) = hit
                {
                    open.retain(|&i| i != index);
                }
            }
            None => {
                open.push(groups.len());
                extents.push(vec![(x0, x1)]);
                groups.push(Group { x0, x1, ys: vec![y] });
            }
        }
    }
    // A rule much wider than every other rule of its group (a divider across the page over a
    // table in one text column) is not the table's edge: the table keeps its own rules' extent.
    for (g, ext) in groups.iter_mut().zip(&extents) {
        if ext.len() < 4 || g.ys.len() != ext.len() {
            continue;
        }
        for outer in [0, ext.len() - 1] {
            let rest = || ext.iter().enumerate().filter(move |(i, _)| *i != outer).map(|(_, e)| *e);
            let (a, b) = rest().fold((f64::INFINITY, f64::NEG_INFINITY), |m, e| (pmin(m.0, e.0), pmax(m.1, e.1)));
            if ext[outer].1 - ext[outer].0 >= 1.4 * (b - a) && rest().all(|e| e.1 - e.0 >= 0.8 * (b - a)) {
                g.ys.remove(outer);
                g.x0 = a;
                g.x1 = b;
                break;
            }
        }
    }
    // split a group where the rule spacing jumps (two tables sharing a width)
    let mut split: Vec<Group> = Vec::new();
    for g in &groups {
        let mut sorted = g.ys.clone();
        sorted.sort_by(|a, b| fcmp(*a, *b));
        let mut ys: Vec<f64> = Vec::new();
        for y in sorted {
            if ys.last().is_none_or(|&l| y - l > 1.5) {
                ys.push(y);
            }
        }
        if let (Some(&top), Some(&bottom)) = (ys.first(), ys.last())
            && sides_end_at(g.x0, g.x1, top, bottom, budget)?
        {
            let mut stroked = Vec::new();
            for &y in &ys {
                if full_stroke_at(g.x0, g.x1, y, budget)? {
                    stroked.push(y);
                }
            }
            // A closed stroked grid determines its own row boundaries. Short
            // interior fills (including data bars) do not add rows to it.
            if stroked.len() >= 3 && stroked.first() == ys.first() && stroked.last() == ys.last() {
                ys = stroked;
            }
        }
        let gaps: Vec<f64> = ys.windows(2).map(|w| w[1] - w[0]).collect();
        let limit = if gaps.is_empty() { 0.0 } else { p.rule_split * median(gaps.clone()) };
        // charges the vertical rules and the lines it visits; None once the budget runs out
        // (`headed`: a band above, among the group's top two, was a header row of side-by-side
        // lines: then a band of side-by-side lines further down is a row of that table too)
        // (returns whether the band is a caption, and whether it is a row of side-by-side lines
        // read as a row by this rule)
        let caption_band = |k: usize, headed: bool, a: f64, b: f64, budget: &mut Budget| -> Option<(bool, bool)> {
            // a band of single-cell text that no vertical rule crosses separates two ruled tables
            let lo = v.partition_point(|r| r.0 < g.x0 - 2.0);
            let near = &v[lo..v[lo..].partition_point(|r| r.0 <= g.x1 + 2.0) + lo];
            let crossing = near.iter().position(|&(x, ya, yb)| {
                g.x0 - 2.0 <= x && x <= g.x1 + 2.0 && pmin(yb, b) - pmax(ya, a) > 0.5 * (b - a)
            });
            if !budget.scan(crossing.map_or(near.len(), |k| k + 1)) {
                return None;
            }
            if crossing.is_some() {
                return Some((false, false));
            }
            if v.is_empty() {
                // horizontal rules only: a caption line ("Table 3 ...") between two rules starts
                // the next table
                let lo = by_mid.partition_point(|&(m, _)| m <= a);
                let hi = by_mid.partition_point(|&(m, _)| m < b).max(lo);
                if hi - lo > 400 || !budget.spend(hi - lo) {
                    return Some((false, false));
                }
                // the caption stands alone across the band: no other line of the band shares its
                // baseline (prose beside a table's cells that mentions "Table 6" is not one)
                let inside = |i: usize| {
                    let mx = (lines[i].x0 + lines[i].x1) / 2.0;
                    g.x0 - 2.0 <= mx && mx <= g.x1 + 2.0
                };
                return Some((
                    by_mid[lo..hi].iter().any(|&(_, i)| {
                        inside(i)
                            && caption_line(lines[i].text())
                            && !by_mid[lo..hi].iter().any(|&(_, j)| {
                                j != i
                                    && inside(j)
                                    && (lines[j].base() - lines[i].base()).abs() <= 0.5 * pmax(lines[i].size(), 1.0)
                            })
                    }),
                    false,
                ));
            }
            let mut any = false;
            // (base, size) of the band's lines: in the top two bands of the group, lines without
            // a digit side by side on one baseline are the cells of a header row (`BLEU` beside
            // `Training Cost`), not a caption
            // (a group of two rules is one band: a box, never a header row and its table)
            let header_band = p.ruled_row_not_caption && ys.len() >= 3 && (k <= 1 || headed);
            let (mut digits, mut letterless) = (false, false);
            let mut bases: Vec<(f64, f64)> = Vec::new();
            // the result does not depend on the order lines are visited in
            let lo = by_mid.partition_point(|&(m, _)| m <= a);
            let hi = by_mid.partition_point(|&(m, _)| m < b).max(lo);
            for &(my, i) in &by_mid[lo..hi] {
                let l = &lines[i];
                if !budget.spend(1 + l.words.len()) {
                    return None;
                }
                let mx = (l.x0 + l.x1) / 2.0;
                if a < my && my < b && g.x0 - 2.0 <= mx && mx <= g.x1 + 2.0 {
                    any = true;
                    if segment_count(l, p) != 1 {
                        return Some((false, false));
                    }
                    if header_band {
                        bases.push((l.base(), l.size()));
                        digits |= l.words.iter().any(|w| w.text.bytes().any(|b| b.is_ascii_digit()));
                        // a cell of a header row is a label: two letters at least (`/*` of a
                        // code listing is not); the rows under a header may hold anything
                        letterless |=
                            l.words.iter().flat_map(|w| w.text.chars()).filter(|c| c.is_alphabetic()).count() < 2;
                    }
                }
            }
            if (headed || (!digits && !letterless)) && bases.len() >= 2 {
                bases.sort_by(|x, y| fcmp(x.0, y.0));
                if bases.windows(2).any(|w| w[1].0 - w[0].0 <= 0.5 * pmax(w[0].1, 1.0)) {
                    return Some((false, true));
                }
            }
            Some((any, false))
        };
        // each band's reading, once per group (one row whose first cell wraps; its rows of
        // cells), charged by the lines it visits
        let bands: Vec<(bool, usize)> = if ys.len() <= 200 {
            let lo = by_mid.partition_point(|&(m, _)| m <= ys[0]);
            let hi = by_mid.partition_point(|&(m, _)| m < ys[ys.len() - 1]).max(lo);
            if !budget.spend(ys.len() + 2 * (hi - lo)) {
                return None;
            }
            ys.windows(2).map(|w| one_row_band(w[0], w[1], g.x0, g.x1, budget)).collect::<Option<_>>()?
        } else {
            Vec::new()
        };
        let multi_bands = bands.iter().filter(|b| b.1 > 1).count();
        // a rule under every row: no band between two rules holds two rows of cells
        // (thin stroked rules across the whole group, no vertical rule, each band one row)
        if !budget.scan(hs.len()) {
            return None;
        }
        let min_full_width = 0.9 * (g.x1 - g.x0);
        let full_ys: Vec<f64> = hs.iter().filter(|r| r.1 - r.0 >= min_full_width).map(|r| r.2).collect();
        let full_rule = |y: f64| near_any(&full_ys, y, 1.5);
        let every_row_ruled = v.is_empty()
            && ys.len() >= 4
            && !bands.is_empty()
            && ys.iter().all(|&y| full_rule(y))
            && bands.iter().all(|b| b.1 == 1);
        let mut cur: Vec<f64> = ys.first().copied().into_iter().collect();
        let mut headed = false;
        for (k, w) in ys.windows(2).enumerate() {
            let (a, b) = (w[0], w[1]);
            // (a booktabs body between a middle and a bottom rule that both span the table is
            // no jump; column underlines of an accounting table are not such rules)
            // (not in a group ruled row by row: when every other band holds one row at most,
            // a tall band of several rows is the gap between two stacked tables)
            let band = bands.get(k).copied().unwrap_or((false, usize::MAX));
            let row_ruled = ys.len() >= 5 && !bands.is_empty() && multi_bands - (band.1 > 1) as usize == 0;
            let booktabs_body =
                v.is_empty() && !row_ruled && full_rule(a) && full_rule(b) && body_rows(a, b, g.x0, g.x1, budget);
            // (nor is a band that holds one row whose cell wraps to several lines: a rule after
            // every row, one row taller than the rest)
            let jump = b - a > limit && gaps.len() >= 3 && !booktabs_body && !(band.0 && every_row_ruled);
            if !budget.spend(0) {
                return None;
            }
            let (caption, row) = caption_band(k, headed, a, b, budget)?;
            if jump || caption {
                split.push(Group { x0: g.x0, x1: g.x1, ys: std::mem::take(&mut cur) });
            }
            headed |= row && !jump;
            cur.push(b);
        }
        if !cur.is_empty() {
            split.push(Group { x0: g.x0, x1: g.x1, ys: cur });
        }
    }
    let mut out = Vec::new();
    // ids stably sorted by baseline, as visual_rows sorts any subset of them
    let mut order: Vec<usize> = ids.to_vec();
    order.sort_by(|&a, &b| fcmp(lines[a].base(), lines[b].base()));
    let finite_bases = order.iter().all(|&i| lines[i].base().is_finite());
    let mut used = vec![false; lines.len()];
    let mut in_members = vec![false; lines.len()];
    if p.ruled_header_spans {
        for g in &split {
            if let Some(t) = grouped_grid(page, ids, margin_ids, g, &v, &strokes, p, budget)?
                && !t.0.iter().any(|&i| used[i])
            {
                for &i in &t.0 {
                    used[i] = true;
                }
                out.push(t);
            }
        }
    }
    if p.box_cell_tables {
        out.extend(crate::box_cells::box_cell_tables(page, ids, body, p, format, &mut used, budget)?);
    }
    for g in &split {
        let ys = &g.ys;
        if ys.len() < 2 {
            continue;
        }
        let (x0, x1, y0, y1) = (g.x0, g.x1, ys[0], ys[ys.len() - 1]);
        let inside = |i: usize| {
            let m = (lines[i].x0 + lines[i].x1) / 2.0;
            x0 - 2.0 <= m && m <= x1 + 2.0
        };
        let member = |i: usize| {
            let my = (lines[i].y0 + lines[i].y1) / 2.0;
            !used[i] && inside(i) && y0 - 1.0 <= my && my <= y1 + 1.0
        };
        let mut members: Vec<usize> = if ids_ascending {
            // the lines whose middle is in [y0 - 1, y1 + 1], back in ids order
            let lo = by_mid.partition_point(|&(m, _)| m < y0 - 1.0);
            let hi = by_mid.partition_point(|&(m, _)| m <= y1 + 1.0).max(lo);
            if !budget.spend(1 + hi - lo) {
                return None;
            }
            let mut m: Vec<usize> = by_mid[lo..hi].iter().map(|&(_, i)| i).filter(|&i| member(i)).collect();
            m.sort_unstable();
            m
        } else {
            if !budget.scan(ids.len()) {
                return None;
            }
            ids.iter().copied().filter(|&i| member(i)).collect()
        };
        let closed_bottom = sides_end_at(x0, x1, y0, y1, budget)? && full_stroke_at(x0, x1, y1, budget)?;
        let closed_grid = closed_bottom && full_stroke_at(x0, x1, y0, budget)?;
        if closed_grid {
            // Repeated text in a ruled cell belongs to the table, even in
            // the page margin where furniture detection can hide it.
            if !budget.scan(margin_ids.len()) {
                return None;
            }
            members.extend(margin_ids.iter().copied().filter(|&i| {
                let l = &lines[i];
                member(i) && x0 <= l.x0 && l.x1 <= x1 && y0 <= l.y0 && l.y1 <= y1
            }));
        }
        if members.len() < 2 {
            continue;
        }
        if !budget.spend(lines_work(lines, &members)) {
            return None;
        }
        let mut recovered = None;
        let mut body_end = y1;
        let before = budget.used;
        let found_body =
            if closed_bottom { None } else { ruled_body_below(page, g, &hs, &v, &by_mid, &used, body, p, budget)? };
        if found_body.is_none() {
            // a declined block is looked at again by the ordinary path, which pays for its lines:
            // keep a quarter of the look (the scans stay bounded) so that the page is not charged twice
            budget.used = before + budget.used.saturating_sub(before) / 4;
        }
        if let Some(body) = found_body {
            members.extend(body.members);
            body_end = body.bottom;
            recovered = Some(body.cols);
        }
        let mut rows = visual_rows(page, &members, p);
        // (no vertical rule inside: booktabs, whose columns come from the gutters)
        let crossing_v = v.iter().any(|&(x, ya, yb)| x0 + 2.0 < x && x < x1 - 2.0 && yb > y0 && ya < y1);
        let extended = recovered.is_some();
        let cols = match recovered {
            Some(cols) => cols,
            None => {
                let Some(cols) = table_columns(&mut rows, &v, x0, x1, y0, y1, p, budget)? else { continue };
                cols
            }
        };
        if cols.len() < 2 {
            continue;
        }
        // a header row just above the first rule and unruled rows just below the last one,
        // when every cell sits inside one column
        let fits = |r: &Row, cols: &[(f64, f64)]| {
            r.cells.len() >= 2 && r.cells.iter().all(|c| cols.iter().any(|&(a, b)| a - 2.0 <= c.x0 && c.x1 <= b + 2.0))
        };
        let pitches: Vec<f64> = rows.windows(2).map(|w| w[1].base - w[0].base).collect();
        let pitch = if pitches.is_empty() { median(vec![2.0 * body]) } else { median(pitches) };
        // the other lines' visual rows: only the last one above the first rule and the first
        // ones below the last rule are used, so build just those when the page allows it
        let n_members = members.len();
        for &i in &members {
            in_members[i] = true;
        }
        let win = RowWindow {
            lines,
            order: &order,
            keep: |i: usize| !used[i] && !in_members[i] && inside(i),
            p,
            walked: std::cell::Cell::new(0),
        };
        let win = &win;
        let windowed = (|| {
            if !finite_bases {
                return None;
            }
            let above_end = order.partition_point(|&i| lines[i].base() < y0 + 1.0);
            let above = match above_end {
                0 => None,
                e => match win.row_start_at_or_before(e - 1)? {
                    None => None,
                    Some(start) => {
                        // the row holding the last kept line above y0 + 1
                        let mut pos = start;
                        let mut last = None;
                        while pos < above_end {
                            last = win.next_row(&mut pos);
                        }
                        last
                    }
                },
            };
            let below_start = order.partition_point(|&i| lines[i].base() <= y1 - 1.0);
            let start = match below_start {
                0 => 0,
                b => win.row_start_at_or_before(b - 1)?.unwrap_or(b),
            };
            Some((above, start))
        })();
        let fallback;
        let (above, mut below): (Option<Row>, Box<dyn Iterator<Item = Row> + '_>) = match windowed {
            Some((above, mut pos)) => (above, Box::new(std::iter::from_fn(move || win.next_row(&mut pos)))),
            None => {
                let other_ids: Vec<usize> = ids.iter().copied().filter(|&i| (win.keep)(i)).collect();
                if !budget.spend(ids.len() + lines_work(lines, &other_ids)) {
                    return None;
                }
                fallback = visual_rows(page, &other_ids, p);
                let above = fallback.iter().rfind(|r| r.base < y0 + 1.0).cloned();
                (above, Box::new(fallback.iter().cloned()))
            }
        };
        if let Some(last) = &above
            && y0 - last.base <= 1.2 * pitch
            && fits(last, &cols)
            && (!closed_grid || last.cells.iter().any(|cell| !numeric(cell.text())))
        {
            members.extend(last.ids.iter().copied());
        }
        if !closed_bottom && !extended {
            let mut edge = rows[rows.len() - 1].base;
            for r in below.by_ref().filter(|r| r.base > y1 - 1.0) {
                if r.base - edge > 1.6 * pitch || !fits(&r, &cols) {
                    break;
                }
                members.extend(r.ids.iter().copied());
                edge = r.base;
            }
        }
        drop(below);
        // the row window's walks (each row it built is a position walked)
        if !budget.spend(win.walked.get()) {
            return None;
        }
        for &i in &members[..n_members] {
            in_members[i] = false;
        }
        if !budget.spend(lines_work(lines, &members)) {
            return None;
        }
        let mut rows = visual_rows(page, &members, p);
        let cols = if extended {
            cols
        } else {
            table_columns(&mut rows, &v, x0, x1, y0, y1, p, budget)?.filter(|c| !c.is_empty()).unwrap_or(cols)
        };
        let bands: Vec<(f64, f64)> = ys.windows(2).map(|w| (w[0], w[1])).collect();
        let mut grid = if extended || (bands.len() as f64 >= p.band_rows * rows.len() as f64 && bands.len() >= 2) {
            let mut grid: Grid = Vec::new();
            // rows outside the ruled span (a header above, unruled rows below) are rows of their own
            let head = rows.iter().filter(|r| r.base < ys[0] - 1.0).map(|r| (r.base - 0.5, r.base + 0.5));
            let tail: Vec<(f64, f64)> =
                rows.iter().filter(|r| r.base > ys[ys.len() - 1] + 1.0).map(|r| (r.base - 0.5, r.base + 0.5)).collect();
            let spans: Vec<(f64, f64)> = head.chain(bands.iter().copied()).chain(tail).collect();
            // bands past the first holding two rows or more
            let stacked_bands = if p.ruled_row_not_caption && !extended {
                if !budget.scan(rows.len().saturating_mul(bands.len())) {
                    return None;
                }
                bands
                    .iter()
                    .skip(1)
                    .filter(|&&(a, b)| rows.iter().filter(|r| a - 1.0 <= r.base && r.base <= b + 1.0).count() >= 2)
                    .count()
            } else {
                0
            };
            // per span: its top and the grid rows it gave (a header band may give several)
            let mut given: Vec<(f64, usize)> = Vec::new();
            let lookup = ColumnLookup::new(&cols);
            for (a, b) in spans {
                let before = grid.len();
                // every row is tested for every band, and each word is placed by a scan of the
                // columns
                if !budget.scan(rows.len()) {
                    return None;
                }
                let band_rows: Vec<&Row> = rows.iter().filter(|r| a - 1.0 <= r.base && r.base <= b + 1.0).collect();
                if band_rows.is_empty() {
                    continue;
                }
                let words: usize = band_rows.iter().map(|r| row_words(std::slice::from_ref(*r))).sum();
                if !budget.spend(words.saturating_mul(1 + cols.len() / SCAN_PER_UNIT)) {
                    return None;
                }
                // Wrapped header lines of a recovered body are joined by a space; stacked
                // lines of a cell overlap in x, so no gap would separate their words.
                // (with `ruled_header_spans` each line of a cell is read on its own and the lines
                // join as a paragraph's do: a line's last word carries no space after it)
                let by_line = extended || p.ruled_cell_lines;
                let groups: Vec<Vec<&Row>> =
                    if by_line { band_rows.into_iter().map(|r| vec![r]).collect() } else { vec![band_rows] };
                let mut texts: Vec<String> = vec![String::new(); cols.len()];
                let mut value_above = vec![false; cols.len()];
                let mut stacked_values = false;
                let mut split_rows: Vec<Vec<String>> = Vec::new();
                for group in groups {
                    let mut cells: Vec<Vec<Word>> = vec![Vec::new(); cols.len()];
                    for r in group {
                        for c in &r.cells {
                            // Without a reliable span, keep an unbroken first-band label
                            // together at its printed centre. Never bridge a drawn divider.
                            if p.ruled_header_spans
                                && a == ys[0]
                                && c.words.len() > 1
                                && c.words.iter().all(|w| w.text.chars().all(char::is_alphabetic))
                                && c.words.windows(2).all(|w| {
                                    let gap = w[1].x0 - w[0].x1;
                                    gap >= -0.5 && gap <= 0.45 * w[0].size
                                })
                            {
                                let lo = v.partition_point(|r| r.0 < c.x0);
                                let hi = v.partition_point(|r| r.0 <= c.x1).max(lo);
                                if !budget.scan(hi - lo) {
                                    return None;
                                }
                                if !v[lo..hi].iter().any(|&(_, top, bottom)| top < r.base && bottom > r.base) {
                                    cells[lookup.column((c.x0 + c.x1) / 2.0)].extend(c.words.iter().cloned());
                                    continue;
                                }
                            }
                            for w in &c.words {
                                let mid = (w.x0 + w.x1) / 2.0;
                                // a word across an inner rule (a header cell spanning columns) goes
                                // to the first column holding a quarter of it, as a colspan is written
                                let quarter = 0.25 * (w.x1 - w.x0);
                                let k = cols
                                    .iter()
                                    .position(|&(ca, cb)| quarter > 1.0 && pmin(w.x1, cb) - pmax(w.x0, ca) >= quarter)
                                    .or_else(|| cols.iter().position(|&(ca, cb)| ca - 1.0 <= mid && mid <= cb + 1.0))
                                    .unwrap_or_else(|| {
                                        if p.ruled_header_spans && a == ys[0] && w.text.chars().any(char::is_alphabetic)
                                        {
                                            lookup.column(mid)
                                        } else {
                                            cols.len() - 1
                                        }
                                    });
                                cells[k].push(w.clone());
                            }
                        }
                    }
                    let parts: Vec<String> = cells.into_iter().map(line_text).collect();
                    for (above, part) in value_above.iter_mut().zip(&parts) {
                        let value = numeric(part);
                        stacked_values |= value && *above;
                        *above = value;
                    }
                    for (text, part) in texts.iter_mut().zip(&parts) {
                        if !extended && by_line {
                            if !part.is_empty() {
                                crate::prose::append_line(text, part, p);
                            }
                            continue;
                        }
                        if !text.is_empty() && !part.is_empty() && !part.starts_with(['.', ',', ';', ':', ')']) {
                            text.push(' ');
                        }
                        text.push_str(part);
                    }
                    split_rows.push(parts);
                }
                // Lines of a band that each fill the same columns (at least two, and half the
                // table's) are rows a rule was not drawn between (rules under every other row),
                // not the lines of one row's cells: below the first band, or in it too when two
                // later bands hold several rows (a header's lines may fill every column)
                let filled = |r: &Vec<String>| r.iter().map(|c| !c.is_empty()).collect::<Vec<bool>>();
                let below_first = bands.first().is_some_and(|&first| (a, b) != first && a >= first.1 - 1.0);
                let full_rows = !extended
                    && p.ruled_row_not_caption
                    && (below_first || stacked_bands >= 2)
                    && split_rows.len() >= 2
                    && split_rows.iter().all(|r| filled(r) == filled(&split_rows[0]))
                    && filled(&split_rows[0]).iter().filter(|&&f| f).count() >= 2.max(cols.len().div_ceil(2));
                // Numbers on consecutive lines of one cell are separate body rows, never one cell.
                if (extended && stacked_values) || full_rows {
                    grid.extend(split_rows);
                } else {
                    grid.push(texts);
                }
                given.push((a, grid.len() - before));
            }
            // a multi-level header over the top bands: one compound row in its place
            let mut head = Vec::new();
            if !extended && p.ruled_header_spans {
                let hb = ruled_header(&rows, ys, &cols, &v, &hs, x0, x1, false, p, budget)?;
                // the grid rows of the header bands (above the rule closing the header)
                let header_rows = |bottom: f64| given.iter().filter(|g| g.0 < bottom - 1.0).map(|g| g.1).sum::<usize>();
                if let Some((h, bottom)) = hb
                    && grid.len() > header_rows(bottom)
                    && header_rows(bottom) >= 1
                    && grid.iter().all(|r| r.len() == cols.len())
                {
                    let compound = compound_header(&h, cols.len());
                    grid.splice(..header_rows(bottom), [compound]);
                    head = h;
                }
            }
            let mut t = if closed_grid {
                // Keep empty cells between populated columns. At the outer
                // edges, all-empty intervals may be divisions of a drawing.
                let filled = |i: usize| grid.iter().any(|row| !row[i].is_empty());
                let first = (0..cols.len()).find(|&i| filled(i)).unwrap_or(0);
                let end = (first..cols.len()).rfind(|&i| filled(i)).map_or(first, |i| i + 1);
                let rows = grid
                    .into_iter()
                    .map(|mut row| {
                        row.truncate(end);
                        row.drain(..first);
                        row
                    })
                    .collect();
                if !head.is_empty() {
                    head = keep_head(head, &(first..end).collect::<Vec<_>>());
                }
                Table {
                    rows,
                    spans: None,
                    cols: cols[first..end].to_vec(),
                    sparse: false,
                    header_row: false,
                    head: Vec::new(),
                    band_header: false,
                    prose: Vec::new(),
                    even_spans: false,
                }
            } else {
                if !head.is_empty() {
                    let keep: Vec<usize> =
                        (0..cols.len()).filter(|&i| grid.iter().any(|row| !row[i].is_empty())).collect();
                    head = keep_head(head, &keep);
                }
                keep_filled(grid, &cols, false)
            };
            if !head.is_empty() {
                t.header_row = true;
                t.head = head;
            }
            t
        } else {
            for r in rows.iter_mut() {
                r.multi = r.cells.len() >= 2;
            }
            if !budget.spend(rows.len() + row_words(&rows)) {
                return None;
            }
            let cols = if crossing_v {
                cols
            } else {
                // Resolve close, padded cell continuations before counting column
                // gutters. Their separately positioned words are not new columns.
                let len = rows.len();
                rows = fold_wraps_in_bands(rows, p, budget, Some(ys))?;
                if rows.len() < len {
                    if !budget.spend(rows.len() + row_words(&rows)) {
                        return None;
                    }
                    borderless_columns(&rows, p)
                } else {
                    cols
                }
            };
            // a multi-level header over the top bands: the body below it is read from the
            // columns, the header from the bands
            let hb = if p.ruled_header_spans && !cols.is_empty() {
                ruled_header(&rows, ys, &cols, &v, &hs, x0, x1, false, p, budget)?
            } else {
                None
            };
            if let Some((head, bottom)) = hb {
                let body_rows: Vec<Row> = rows.iter().filter(|r| r.base > bottom + 1.0).cloned().collect();
                let (body_grid, _) = build_grid_full(&body_rows, &cols, p);
                let mut grid = vec![compound_header(&head, cols.len())];
                grid.extend(body_grid);
                let keep: Vec<usize> = (0..cols.len()).filter(|&i| grid.iter().any(|r| !r[i].is_empty())).collect();
                let mut g = keep_filled(grid, &cols, true);
                g.head = keep_head(head, &keep);
                g
            } else {
                // the ruled header readers below read this grid's top rows themselves
                let (full, stacked) = build_grid_full(&rows, &cols, p);
                let mut g = keep_filled(full, &cols, stacked);
                // horizontal rules only: the gutter table's header repairs apply too
                if !crossing_v {
                    let size = median(rows.iter().filter(|r| r.multi).map(|r| r.size).collect());
                    join_split_header_words(&mut g, size, p);
                    join_spanning_header_cells(&mut g, &rows);
                }
                g
            }
        };
        if grid.rows.len() < 2 || grid.rows[0].len() < 2 || numbered_list(&grid.rows, p) {
            continue;
        }
        if format == TableFormat::Html
            && !extended
            && p.ruled_body_spans
            && let Some(((html, rows, xs), ids, bottom)) = header_lattice_body(
                page,
                &members,
                (x0, y0, x1, y1),
                ys,
                &v,
                &strokes,
                &by_mid,
                &used,
                body,
                p,
                budget,
            )?
        {
            grid.spans = Some(html);
            grid.rows = rows;
            grid.cols = xs.windows(2).map(|w| (w[0], w[1])).collect();
            grid.head.clear();
            grid.header_row = false;
            members.extend(ids);
            for &i in &members {
                used[i] = true;
            }
            out.push((members, grid, (x0, y0, x1, bottom)));
            continue;
        }
        if format == TableFormat::Html && !extended {
            grid.spans = ruled_html(page, &members, (x0, y0, x1, y1), ys, p, budget).ok()?;
        }
        if p.ruled_header_spans && !extended && ys.len() <= 4 && grid.rows.len() <= 6 && grid.head.is_empty() {
            grid.band_header =
                grid.rows.first().is_some_and(|r| r.iter().all(|c| !c.bytes().any(|b| b.is_ascii_digit())));
        }
        if p.ruled_header_spans
            && !crossing_v
            && grid.head.is_empty()
            && page.rules_truncated != Some(true)
            && rows.len() == grid.rows.len()
            && (grid.band_header || rows.len() >= 5)
            && let Some((head, labels)) = spaced_header(&rows, ys)
            && (rows.len() == 2 || (rows.len() >= 5 && tracks_match(&labels, &grid.cols)))
        {
            // When the lower rule ended the candidate, require a complete
            // aligned data row immediately below it before changing the header.
            // The later join also checks the full body's column intervals.
            let matches = |r: &Row| {
                r.cells.len() == labels.len()
                    && r.cells.iter().zip(&labels).all(|(c, &(a, b))| c.x0 <= b + 1. && c.x1 >= a - 1.)
            };
            let aligned = if rows.len() == 2 {
                let lo = by_mid.partition_point(|r| r.0 <= y1);
                let hi = by_mid.partition_point(|r| r.0 <= y1 + 2.5 * body).max(lo);
                if !budget.scan(hi - lo) {
                    return None;
                }
                let ids: Vec<_> = by_mid[lo..hi].iter().filter_map(|&(_, i)| inside(i).then_some(i)).collect();
                if !budget.spend(lines_work(lines, &ids)) {
                    return None;
                }
                visual_rows(page, &ids, p).first().is_some_and(matches)
            } else {
                matches(&rows[2])
            };
            if aligned {
                grid.rows.splice(..2, [compound_header(&head, labels.len())]);
                grid.header_row = true;
                grid.head = head;
                if rows.len() == 2 {
                    grid.cols = labels;
                }
            }
        }
        for &i in &members {
            used[i] = true;
        }
        out.push((members, grid, (x0, y0, x1, body_end)));
    }
    Some(out)
}

/// Conservative closed rectangular topology. Partial edges invalidate the entire candidate.
/// Limits bound both the Cartesian grid and edge/rule comparisons.
fn ruled_html(
    page: &Page,
    ids: &[usize],
    bbox: (f64, f64, f64, f64),
    bands: &[f64],
    p: &Params,
    budget: &mut Budget,
) -> Result<Option<String>, ()> {
    Ok(ruled_cells(page, ids, bbox, bands, &[], 0, p, budget)?.map(|c| c.0))
}

/// The cells of a closed lattice: the HTML, the anchor grid (a cell's text at its first row and
/// column) and the column boundaries. `extra` are edges the page does not draw but the caller
/// has evidence for; the first `head_rows` rows are written as `<thead>`.
type RuledCells = (String, Grid, Vec<f64>);

#[allow(clippy::too_many_arguments)]
fn ruled_cells(
    page: &Page,
    ids: &[usize],
    bbox: (f64, f64, f64, f64),
    bands: &[f64],
    extra: &[Rule],
    head_rows: usize,
    p: &Params,
    budget: &mut Budget,
) -> Result<Option<RuledCells>, ()> {
    macro_rules! charge {
        ($n:expr) => {
            if !budget.spend($n) {
                return Err(());
            }
        };
    }
    macro_rules! applicable {
        ($e:expr) => {
            match $e {
                Some(value) => value,
                None => {
                    return Ok(None);
                }
            }
        };
    }
    fn sort_work(n: usize) -> usize {
        n.saturating_mul((usize::BITS - n.max(1).leading_zeros()) as usize + 1)
    }
    let (x0, y0, x1, y1) = bbox;
    if page.rules_truncated == Some(true) || page.rules.len() > 2048 {
        {
            return Ok(None);
        };
    }
    let mut h = Vec::new();
    let mut v = Vec::new();
    let mut shaded = false;
    for q in page.rules.iter().chain(extra) {
        charge!(1);
        if q.boxed {
            // A fill is not an edge. The caller's bands are checked against the stroked lattice
            // below, so a row that only shading separates still declines.
            shaded = true;
            continue;
        }
        // cp_slice counts the full string for each of the three channels.
        charge!(q.color.len().saturating_mul(3));
        if luminance(&q.color) > p.rule_max_lum {
            continue;
        }
        if q.x0 < x0 - 0.5 || q.x1 > x1 + 0.5 || q.y0 < y0 - 0.5 || q.y1 > y1 + 0.5 {
            continue;
        }
        // The producer writes bounds to hundredths of a point. Subtraction
        // can round a one-point stroke just above 1.0.
        const THIN_STROKE: f64 = 1.0 + 1e-9;
        if (q.y1 - q.y0).abs() <= THIN_STROKE && q.x1 > q.x0 {
            h.push(((q.y0 + q.y1) / 2., q.x0, q.x1));
        } else if (q.x1 - q.x0).abs() <= THIN_STROKE && q.y1 > q.y0 {
            v.push(((q.x0 + q.x1) / 2., q.y0, q.y1));
        }
    }
    let axis = |mut a: Vec<f64>| {
        a.sort_by(|a, b| a.total_cmp(b));
        a.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
        a
    };
    charge!(sort_work(v.len() + 2).saturating_add(sort_work(h.len() + 2)));
    let xs = axis(v.iter().map(|q| q.0).chain([x0, x1]).collect());
    let ys = axis(h.iter().map(|q| q.0).chain([y0, y1]).collect());
    let (nc, nr) = (xs.len() - 1, ys.len() - 1);
    // Discovery also reads shading edges as row boundaries. Every band it found must be a
    // stroked division here, or merging across it would erase a row.
    charge!(bands.len().saturating_mul(ys.len().ilog2() as usize + 1));
    if bands.iter().any(|b| {
        let i = ys.partition_point(|y| *y < *b - 1.0);
        !ys.get(i).is_some_and(|y| (*y - *b).abs() <= 1.0)
    }) {
        return Ok(None);
    }
    if nc < 2 || nr < 2 || nc > 64 || nr > 64 || nc * nr > 1024 {
        {
            return Ok(None);
        };
    }
    // Return absent, complete, or ambiguous. Never interpret a broken edge as a merge.
    let edge = |rules: &[(f64, f64, f64)], pos: f64, a: f64, b: f64, budget: &mut Budget| -> Result<Option<bool>, ()> {
        if !budget.spend(rules.len()) {
            return Err(());
        }
        let mut seg: Vec<_> = rules
            .iter()
            .filter(|q| (q.0 - pos).abs() <= 0.5 && q.2 > a + 0.5 && q.1 < b - 0.5)
            .map(|q| (q.1, q.2))
            .collect();
        if seg.is_empty() {
            return Ok(Some(false));
        }
        if !budget.spend(sort_work(seg.len()) + seg.len()) {
            return Err(());
        }
        seg.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut end = a;
        for (lo, hi) in seg {
            // strokes meet within a stroke's width (up to one point) at corners
            if lo > end + 1.0 {
                {
                    return Ok(None);
                };
            }
            end = end.max(hi);
        }
        Ok(if end < b - 1.0 { None } else { Some(true) })
    };
    charge!(nc * nr * 4);
    let mut right = vec![false; nc * nr];
    let mut down = right.clone();
    for r in 0..nr {
        for c in 0..nc {
            if r == 0 && !applicable!(edge(&h, ys[0], xs[c], xs[c + 1], budget)?) {
                {
                    return Ok(None);
                };
            }
            if c == 0 && !applicable!(edge(&v, xs[0], ys[r], ys[r + 1], budget)?) {
                {
                    return Ok(None);
                };
            }
            right[r * nc + c] = applicable!(edge(&v, xs[c + 1], ys[r], ys[r + 1], budget)?);
            down[r * nc + c] = applicable!(edge(&h, ys[r + 1], xs[c], xs[c + 1], budget)?);
            if (c == nc - 1 && !right[r * nc + c]) || (r == nr - 1 && !down[r * nc + c]) {
                {
                    return Ok(None);
                };
            }
        }
    }
    let mut owner = vec![usize::MAX; nc * nr];
    let mut rects: Vec<CellRect> = Vec::new();
    for i in 0..nc * nr {
        if owner[i] != usize::MAX {
            continue;
        }
        let id = rects.len();
        let mut todo = vec![i];
        owner[i] = id;
        let (mut ra, mut rb, mut ca, mut cb) = (i / nc, i / nc, i % nc, i % nc);
        let mut count = 0;
        while let Some(j) = todo.pop() {
            charge!(5);
            let (r, c) = (j / nc, j % nc);
            count += 1;
            ra = ra.min(r);
            rb = rb.max(r);
            ca = ca.min(c);
            cb = cb.max(c);
            for k in [
                if c + 1 < nc && !right[j] { Some(j + 1) } else { None },
                if c > 0 && !right[j - 1] { Some(j - 1) } else { None },
                if r + 1 < nr && !down[j] { Some(j + nc) } else { None },
                if r > 0 && !down[j - nc] { Some(j - nc) } else { None },
            ]
            .into_iter()
            .flatten()
            {
                if owner[k] == usize::MAX {
                    owner[k] = id;
                    todo.push(k);
                }
            }
        }
        if count != (rb - ra + 1) * (cb - ca + 1) {
            {
                return Ok(None);
            };
        }
        for r in ra..=rb {
            for c in ca..=cb {
                charge!(1);
                if (c < cb && right[r * nc + c]) || (r < rb && down[r * nc + c]) {
                    {
                        return Ok(None);
                    };
                }
            }
        }
        rects.push((ra, rb, ca, cb));
    }
    charge!(rects.len() + sort_work(ids.len()));
    let mut texts = vec![String::new(); rects.len()];
    // This HTML is cached before block rendering. Keep the original cell
    // strings for direction and budget checks, even when decorating them.
    let mut display = p.scripts.then(|| vec![String::new(); rects.len()]);
    // Baseline order, with Line::text retaining each line's bidi ordering.
    let mut ordered = ids.to_vec();
    ordered.sort_by(|a, b| page.lines[*a].base().total_cmp(&page.lines[*b].base()));
    for i in ordered {
        let line = &page.lines[i];
        let mut words = std::collections::BTreeMap::<usize, Vec<Word>>::new();
        charge!(sort_work(line.words.len()));
        for w in &line.words {
            charge!(xs.len().ilog2() as usize + ys.len().ilog2() as usize + w.text.len() + 1);
            let x = (w.x0 + w.x1) / 2.;
            let y = (w.y0 + w.y1) / 2.;
            if x <= x0 || x >= x1 || y <= y0 || y >= y1 {
                {
                    return Ok(None);
                };
            }
            let c = xs.partition_point(|a| *a < x).saturating_sub(1).min(nc - 1);
            let r = ys.partition_point(|a| *a < y).saturating_sub(1).min(nr - 1);
            let id = owner[r * nc + c];
            let (ra, rb, ca, cb) = rects[id];
            if w.x0 <= xs[ca] || w.x1 >= xs[cb + 1] || w.y0 <= ys[ra] || w.y1 >= ys[rb + 1] {
                {
                    return Ok(None);
                };
            }
            words.entry(id).or_default().push(w.clone());
        }
        for (i, ws) in words {
            if ws.is_empty() {
                continue;
            }
            charge!(sort_work(ws.len()));
            for w in &ws {
                charge!(w.text.len().saturating_mul(4));
            }
            let source = Line::new(ws, 0, 0);
            let line = strip(source.text()).to_string();
            if let Some(grid) = &mut display {
                let decorated = crate::scripts::rewrite_line(&source, p);
                let shown = decorated.as_ref().map_or(line.as_str(), |l| strip(l.text()));
                crate::prose::append_line(&mut grid[i], shown, p);
            }
            if texts[i].is_empty() {
                texts[i] = line;
            } else {
                // The closed grid gives each fragment an unambiguous cell. Keep
                // the line's own bidi ordering and join in source baseline order.
                charge!(texts[i].len().saturating_add(line.len()));
                crate::prose::append_line(&mut texts[i], &line, p);
            }
        }
    }
    for text in &texts {
        charge!(text.len());
    }
    if shaded {
        // Beside fills (a chart's bars, a legend), an outer row or column without text is a
        // division of the drawing: the grid reading keeps such a page as it was.
        charge!(rects.len().saturating_mul(4));
        let filled = |hit: &dyn Fn(&(usize, usize, usize, usize)) -> bool| {
            rects.iter().zip(&texts).any(|(q, t)| hit(q) && !t.is_empty())
        };
        if !filled(&|q| q.0 == 0)
            || !filled(&|q| q.1 == nr - 1)
            || !filled(&|q| q.2 == 0)
            || !filled(&|q| q.3 == nc - 1)
        {
            return Ok(None);
        }
    }
    let (mut xs, mut nc) = (xs, nc);
    if p.sign_tracks {
        let Some(folded) = fold_mark_tracks(&mut rects, &mut texts, display.as_mut(), &mut nc, nr, budget) else {
            return Err(());
        };
        for edge in folded {
            xs.remove(edge);
        }
    }
    let rtl = rows_rtl(std::iter::once(texts.as_slice()));
    let head_rows = if rects.iter().any(|q| q.0 < head_rows && q.1 >= head_rows) { 0 } else { head_rows.min(nr - 1) };
    let mut out = if rtl { "<table dir=\"rtl\">\n".to_string() } else { "<table>\n".to_string() };
    out.push_str(if head_rows > 0 { "<thead>\n" } else { "<tbody>\n" });
    let mut anchors: Grid = vec![vec![String::new(); nc]; nr];
    for r in 0..nr {
        charge!(rects.len() + 1);
        if head_rows > 0 && r == head_rows {
            out.push_str("</thead>\n<tbody>\n");
        }
        let tag = if r < head_rows { "th" } else { "td" };
        out.push_str("<tr>");
        let mut cells: Vec<_> = rects.iter().enumerate().filter(|(_, q)| q.0 == r).collect();
        if rtl {
            cells.reverse();
        }
        for (i, &(ra, rb, ca, cb)) in cells {
            charge!(texts[i].len().saturating_mul(24) + 64);
            anchors[ra][ca] = texts[i].clone();
            out.push('<');
            out.push_str(tag);
            if rb > ra {
                out.push_str(&format!(" rowspan=\"{}\"", rb - ra + 1));
            }
            if cb > ca {
                out.push_str(&format!(" colspan=\"{}\"", cb - ca + 1));
            }
            out.push('>');
            out.push_str(&crate::scripts::html_cell(&display.as_ref().unwrap_or(&texts)[i]));
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody>\n</table>");
    Ok(Some((out, anchors, xs)))
}

/// A header drawn as a closed grid over a body that is ruled only between its rows (hairlines
/// under each row, no vertical rules): the header's columns go on down the body, the hairlines
/// are its rows, and a body cell runs over the rows where no hairline crosses its column.
/// Returns the cells, the body's lines and the body's bottom. The outer `None` is the budget.
#[allow(clippy::too_many_arguments)]
fn header_lattice_body(
    page: &Page,
    members: &[usize],
    bbox: (f64, f64, f64, f64),
    ys: &[f64],
    v: &[VRule],
    strokes: &[(f64, f64, f64)],
    by_mid: &[(f64, usize)],
    used: &[bool],
    body: f64,
    p: &Params,
    budget: &mut Budget,
) -> Option<Option<(RuledCells, Vec<usize>, f64)>> {
    let (x0, y0, x1, y1) = bbox;
    let width = x1 - x0;
    if !budget.scan(strokes.len() + v.len()) {
        return None;
    }
    // the body has no vertical rule: one would make it a grid of its own
    if v.iter().any(|&(x, _, yb)| x0 - 1.0 <= x && x <= x1 + 1.0 && yb > y1 + 2.0) {
        {
            return Some(None);
        }
    }
    // the header's columns: the vertical rules that reach its bottom rule
    let mut xs: Vec<f64> = v
        .iter()
        .filter(|&&(x, ya, yb)| x0 + 2.0 < x && x < x1 - 2.0 && ya < y1 - 2.0 && (yb - y1).abs() <= 1.5)
        .map(|q| q.0)
        .collect();
    xs.sort_by(|a, b| fcmp(*a, *b));
    xs.dedup_by(|a, b| (*a - *b).abs() <= 1.0);
    if xs.is_empty() || xs.len() > 62 {
        {
            return Some(None);
        }
    }
    // the hairlines under the body's rows: (y, length inside the table)
    let gap = p.rule_row_gap * body;
    let mut rules: Vec<(f64, f64)> = Vec::new();
    let mut last = y1;
    for &(a, b, y) in &strokes[strokes.partition_point(|s| s.2 <= y1 + 1.0)..] {
        if b < x0 || a > x1 {
            continue;
        }
        if a < x0 - 2.0 || b > x1 + 2.0 || y - last > gap {
            break;
        }
        match rules.last_mut() {
            Some(r) if y - r.0 <= 1.0 => r.1 += b - a,
            _ => rules.push((y, b - a)),
        }
        last = y;
    }
    rules.retain(|r| r.1 >= 0.5 * width);
    let truncated = rules.len() > 62;
    rules.truncate(62);
    // each band holds text, all of it inside the table; the body ends at the first empty band
    if !budget.scan(members.len()) {
        return None;
    }
    let have: std::collections::HashSet<usize> = members.iter().copied().collect();
    let mut body_ids: Vec<usize> = Vec::new();
    let mut bottom = y1;
    let mut kept = 0;
    let mut ends: Vec<usize> = Vec::new();
    for &(y, _) in &rules {
        let lo = by_mid.partition_point(|&(m, _)| m <= bottom);
        let hi = by_mid.partition_point(|&(m, _)| m < y).max(lo);
        if !budget.scan(hi - lo) {
            return None;
        }
        let ids: Vec<usize> = by_mid[lo..hi]
            .iter()
            .map(|&(_, i)| i)
            .filter(|&i| !used[i] && page.lines[i].x1 > x0 && page.lines[i].x0 < x1)
            .collect();
        if ids.is_empty() || ids.iter().any(|&i| page.lines[i].x0 < x0 - 1.0 || page.lines[i].x1 > x1 + 1.0) {
            break;
        }
        // the candidate may already hold lines under its last rule
        body_ids.extend(ids.into_iter().filter(|i| !have.contains(i)));
        bottom = y;
        kept += 1;
        ends.push(body_ids.len());
    }
    // a divider that stops short of the width where others cross it whole has a cell running on
    // under it: the body is proven only down to the last whole divider
    let whole = |r: &(f64, f64)| r.1 >= 0.98 * width;
    if (truncated || kept < rules.len()) && !rules[..kept].iter().any(whole) {
        return Some(None);
    }
    if kept > 0 && !whole(&rules[kept - 1]) && rules[..kept].iter().any(whole) {
        kept = rules[..kept].iter().rposition(whole).map_or(0, |i| i + 1);
        body_ids.truncate(ends[kept - 1]);
        bottom = rules[kept - 1].0;
    }
    if kept == 0 {
        {
            return Some(None);
        }
    }
    let edge = |a: f64, b: f64, c: f64, d: f64| Rule {
        x0: a,
        y0: b,
        x1: c,
        y1: d,
        color: "#000000".to_string(),
        boxed: false,
    };
    let mut extra: Vec<Rule> = xs.iter().chain([&x0, &x1]).map(|&x| edge(x - 0.25, y1, x + 0.25, bottom)).collect();
    if rules[kept - 1].1 < 0.98 * width {
        extra.push(edge(x0, bottom - 0.25, x1, bottom + 0.25));
    }
    let mut all = members.to_vec();
    all.extend(body_ids.iter().copied());
    let mut bands = ys.to_vec();
    bands.extend(rules[..kept].iter().map(|r| r.0));
    let Ok(cells) = ruled_cells(page, &all, (x0, y0, x1, bottom), &bands, &extra, ys.len() - 1, p, budget) else {
        return None;
    };
    Some(cells.map(|c| (c, body_ids, bottom)))
}

#[cfg(test)]
mod span_tests {
    use super::*;
    use crate::model::Rule;
    // Source topology: 3x3 grid, upper-left 2x2 rectangle merged; other cells empty.
    fn fixture() -> Page {
        let mut page = Page {
            number: None,
            images: vec![],
            scan: None,
            images_truncated: false,
            graphics: Vec::new(),
            width: 300.,
            height: 300.,
            lines: vec![],
            rules: vec![],
            content_truncated: false,
            rules_truncated: Some(false),
            glyphs: vec![],
            fonts: vec![],
            extra_glyphs: vec![],
            glyphs_truncated: false,
            links: Vec::new(),
            fields: Vec::new(),
            annots_truncated: false,
        };
        for (x0, y0, x1, y1) in [
            (0., 0., 300., 0.),
            (0., 300., 300., 300.),
            (0., 0., 0., 300.),
            (300., 0., 300., 300.),
            (200., 0., 200., 300.),
            (100., 200., 100., 300.),
            (0., 200., 300., 200.),
            (200., 100., 300., 100.),
        ] {
            page.rules.push(Rule { x0, y0, x1, y1, color: "#000000".into(), boxed: false });
        }
        page
    }
    #[test]
    fn wrapped_lines_remain_in_their_ruled_cell() {
        let mut page = fixture();
        for (y, text) in [(20., "first line"), (40., "second line"), (60., "third line")] {
            let word = Word {
                x0: 20.,
                y0: y,
                x1: 80.,
                y1: y + 10.,
                text: text.into(),
                bold: false,
                italic: false,
                math_font: false,
                size: 10.,
                base: y + 8.,
                space: true,
                color: "#000000".into(),
                rot: 0,
                invisible: false,
                shown: None,
                glyphs: Default::default(),
                link: None,
            };
            page.lines.push(Rc::new(Line::new(vec![word], 0, 0)));
        }
        let html =
            ruled_html(&page, &[0, 1, 2], (0., 0., 300., 300.), &[], &Params::default(), &mut Budget::new(100_000.))
                .unwrap()
                .unwrap();
        assert_eq!(html.matches("<tr>").count(), 3);
        assert!(html.contains("<td rowspan=\"2\" colspan=\"2\">first line second line third line</td>"), "{html}");
        let base = page.lines[0].words[0].clone();
        let exponent = Word { text: "2".into(), x0: 80., x1: 84., size: 7., base: base.base - 3.6, ..base.clone() };
        page.lines[0] = Rc::new(Line::new(vec![base, exponent], 0, 0));
        let render = |scripts| {
            let mut p = Params::default();
            p.scripts = scripts;
            let mut budget = Budget::new(100_000.);
            let html = ruled_html(&page, &[0, 1, 2], (0., 0., 300., 300.), &[], &p, &mut budget).unwrap().unwrap();
            (html, budget.used)
        };
        let (on, work) = render(true);
        let (off, plain_work) = render(false);
        assert!(on.contains(r#"<td rowspan="2" colspan="2">first line² second line third line</td>"#), "{on}");
        assert!(!off.contains('²'));
        assert_eq!(work, plain_work);
    }
    #[test]
    fn rounded_one_point_stroke_preserves_the_column_boundary() {
        let mut page = fixture();
        for rule in &mut page.rules {
            if rule.x0 == 200. && rule.x1 == 200. {
                rule.x0 = 255.98;
                rule.x1 = 256.98;
            } else if rule.x0 == 200. {
                rule.x0 = 256.48;
            }
        }
        let html = ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut Budget::new(100_000.))
            .unwrap()
            .unwrap();
        assert_eq!(html.matches("<td").count(), 6, "{html}");
        assert!(html.contains("rowspan=\"2\" colspan=\"2\""), "{html}");
    }

    #[test]
    fn actual_work_and_exhaustion() {
        let mut page = fixture();
        let mut budget = Budget::new(100_000.);
        assert!(ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut budget).unwrap().is_some());
        assert!(budget.used < 10_000);
        let mut tiny = Budget::new(1.);
        assert!(ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut tiny).is_err());
        // a fill is not an edge: it is skipped and the work goes on
        page.rules.push(Rule { x0: 0., y0: 0., x1: 300., y1: 100., color: "#dddddd".into(), boxed: true });
        let mut tiny = Budget::new(1.);
        assert!(ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut tiny).is_err());
        // beside a fill, outer rows and columns without text are a drawing's divisions
        let mut ample = Budget::new(100_000.);
        assert_eq!(ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut ample), Ok(None));
    }

    #[test]
    fn shaded_cells_keep_their_spans() {
        let mut page = fixture();
        page.rules.push(Rule { x0: 0., y0: 0., x1: 300., y1: 100., color: "#dddddd".into(), boxed: true });
        for (x, y, text) in [(20., 20., "Bulk GPUs"), (220., 20., "Count"), (20., 220., "Jackets"), (220., 220., "12")]
        {
            let word = Word {
                x0: x,
                y0: y,
                x1: x + 60.,
                y1: y + 10.,
                text: text.into(),
                bold: false,
                italic: false,
                math_font: false,
                size: 10.,
                base: y + 8.,
                space: true,
                color: "#000000".into(),
                rot: 0,
                invisible: false,
                shown: None,
                glyphs: Default::default(),
                link: None,
            };
            page.lines.push(Rc::new(Line::new(vec![word], 0, 0)));
        }
        let html =
            ruled_html(&page, &[0, 1, 2, 3], (0., 0., 300., 300.), &[], &Params::default(), &mut Budget::new(100_000.))
                .unwrap()
                .unwrap();
        assert!(html.contains("<td rowspan=\"2\" colspan=\"2\">Bulk GPUs</td>"), "{html}");
    }

    #[test]
    fn a_row_only_shading_separates_declines() {
        let page = fixture();
        let p = Params::default();
        let mut budget = Budget::new(100_000.);
        // every band the caller found is a stroked division of the fixture
        assert!(
            ruled_html(&page, &[], (0., 0., 300., 300.), &[0., 100., 200., 300.], &p, &mut budget).unwrap().is_some()
        );
        // 150 is an edge of shading alone: merging across it would erase a row
        assert_eq!(ruled_html(&page, &[], (0., 0., 300., 300.), &[0., 150., 300.], &p, &mut budget), Ok(None));
    }

    #[test]
    fn head_rows_are_written_in_thead() {
        let page = fixture();
        let mut budget = Budget::new(100_000.);
        let (html, anchors, xs) =
            ruled_cells(&page, &[], (0., 0., 300., 300.), &[], &[], 2, &Params::default(), &mut budget)
                .unwrap()
                .unwrap();
        // the merged cell covers both header rows; a header row cut by a span would not be a thead
        assert!(html.contains("<thead>") && html.contains("<th rowspan=\"2\" colspan=\"2\">"), "{html}");
        assert_eq!((anchors.len(), anchors[0].len(), xs.len()), (3, 3, 4));
    }
    #[test]
    fn oversized_color_exhausts_budget_before_luminance_scan() {
        let mut page = fixture();
        page.rules[0].color = format!("#000000{}", "x".repeat(100_000));
        let mut budget = Budget::new(100_000.);
        assert!(ruled_html(&page, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut budget).is_err());
        assert_eq!(budget.used, 1 + 3 * page.rules[0].color.len() as u64);
    }
    #[test]
    fn combined_empty_geometry_and_rejection() {
        let mut page = fixture();
        let render = |p: &Page| {
            ruled_html(p, &[], (0., 0., 300., 300.), &[], &Params::default(), &mut Budget::new(f64::INFINITY)).unwrap()
        };
        let html = render(&page).unwrap();
        assert!(html.contains("rowspan=\"2\" colspan=\"2\""));
        assert_eq!(html.matches("<td").count(), 6);
        page.rules[7].x0 = 220.; // partial broken edge
        assert!(render(&page).is_none());
        page = fixture();
        page.rules.remove(0); // missing outer border
        assert!(render(&page).is_none());
        page = fixture();
        page.rules[7].x0 = 100.; // internal wall in a connected rectangle
        assert!(render(&page).is_none());
        page = fixture();
        page.rules_truncated = Some(true);
        assert!(render(&page).is_none());
        page = fixture();
        page.rules.resize(2049, page.rules[0].clone());
        assert!(render(&page).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::ColumnLookup;

    /// The linear scans `build_grid` used before the binary search.
    fn reference(cols: &[(f64, f64)], mid: f64) -> usize {
        if let Some(k) = cols.iter().position(|&(a, b)| a - 1.0 <= mid && mid <= b + 1.0) {
            return k;
        }
        let d = |i: usize| ((cols[i].0 + cols[i].1) / 2.0 - mid).abs();
        let mut best = 0;
        for i in 1..cols.len() {
            if d(i) < d(best) {
                best = i;
            }
        }
        best
    }

    #[test]
    fn column_lookup_matches_linear_scan() {
        let mut seed: u64 = 0x9e3779b97f4a7c15;
        let mut next = |m: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % m
        };
        for _ in 0..4000 {
            // ordered columns: touching (ruled), 1-2 point gaps (slack overlaps), zero width,
            // and duplicates of the same interval
            let n = 1 + next(8) as usize;
            let mut x = next(50) as f64;
            let mut cols = Vec::new();
            for _ in 0..n {
                let w = [0.0, 0.5, 3.0, 10.0][next(4) as usize];
                cols.push((x, x + w));
                x += w + [0.0, 0.0, 1.0, 1.5, 2.0, 7.0][next(6) as usize];
            }
            let lookup = ColumnLookup::new(&cols);
            assert!(lookup.centers.is_some());
            for q in 0..40 {
                let mid = if q == 0 { f64::NAN } else { next(800) as f64 / 8.0 - 10.0 };
                assert_eq!(lookup.column(mid), reference(&cols, mid), "{cols:?} {mid}");
            }
            // far away, distances round to ties: the first of the tied columns wins
            for mid in [2e20, -2e20, 1e300, -1e300, f64::MAX, f64::MIN] {
                assert_eq!(lookup.column(mid), reference(&cols, mid), "{cols:?} {mid}");
            }
            // huge columns, where neighbouring centres and 1-point slack round together
            let big: Vec<(f64, f64)> = cols.iter().map(|&(a, b)| (a * 1e15, b * 1e15)).collect();
            let lookup = ColumnLookup::new(&big);
            for _ in 0..20 {
                let mid = (next(800) as f64 / 8.0 - 10.0) * 1e15;
                assert_eq!(lookup.column(mid), reference(&big, mid), "{big:?} {mid}");
            }
            // unordered lists take the scans
            let mut rev = cols.clone();
            rev.reverse();
            let lookup = ColumnLookup::new(&rev);
            let mid = next(800) as f64 / 8.0;
            assert_eq!(lookup.column(mid), reference(&rev, mid));
        }
    }
}

#[cfg(test)]
mod not_table_tests {
    use super::not_table_content;

    fn g(rows: &[&[&str]]) -> super::Grid {
        rows.iter().map(|r| r.iter().map(|c| c.to_string()).collect()).collect()
    }

    #[test]
    fn forms_and_bullet_lists_are_not_tables() {
        assert!(not_table_content(&g(&[&["Name:", "Team:"], &["Destination:", ""], &["Departure:", "Return:"]])));
        assert!(not_table_content(&g(&[
            &["•", "Flights", "$3,240"],
            &["•", "Hotel", "$2,180"],
            &["•", "Passes", "$1,650"]
        ])));
        // math is never judged from cell text: a cut-up matrix's text alone is left to geometry
        assert!(!not_table_content(&g(&[&["𝑎", "𝑏", "𝑐"], &["det 𝐴 = |𝑑", "𝑒", "𝑓 |"], &["𝑔", "ℎ", "𝑖"]])));
    }

    #[test]
    fn real_tables_with_symbols_and_numbers_stay() {
        assert!(!not_table_content(&g(&[
            &["Region", "Q1", "Q2"],
            &["EMEA", "1,204", "1,390"],
            &["APAC", "880", "941"]
        ])));
        assert!(!not_table_content(&g(&[
            &["Symbol", "Meaning", "Value"],
            &["𝜇", "population mean", "12.5"],
            &["𝜎", "standard deviation", "2.1"],
            &["𝜒2", "test statistic", "3.84"],
        ])));
        assert!(!not_table_content(&g(&[&["x", "f(x)"], &["0", "1"], &["1", "2"], &["2", "5"]])));
        assert!(!not_table_content(&g(&[&["Item", "Change"], &["Revenue", "+12.4%"], &["Margin", "−0.3%"]])));
        // comparison and arithmetic signs, Greek letters and letter labels are data
        assert!(!not_table_content(&g(&[
            &["Sample", "Mean ± SD", "n"],
            &["A", "12.3 ± 0.4", "5"],
            &["B", "11.1 ± 0.6", "6"],
            &["C", "9.8 ± 0.2", "4"],
        ])));
        assert!(!not_table_content(&g(&[&["Grade", "Score"], &["A", "≥ 90"], &["B", "80-89"], &["C", "< 70"]])));
        assert!(!not_table_content(&g(&[&["Parameter", "Setting"], &["x", "= 5"], &["y", "= 10"], &["z", "= 2"]])));
        assert!(!not_table_content(&g(&[&["Route", "Time"], &["A → B", "2 h"], &["B → C", "3 h"], &["σ", "0.4"]])));
        assert!(!not_table_content(&g(&[
            &["Group", "Count"],
            &["Treated (n = 5)", "12 (40%)"],
            &["Control [2]", "9 (31%)"]
        ])));
        // labels, footnote marks, pairs, half-open bins, option flags, math italic
        assert!(!not_table_content(&g(&[
            &["Item", "Q1"],
            &["a) Revenue", "12"],
            &["b) Costs", "9"],
            &["c) Margin", "3"]
        ])));
        assert!(!not_table_content(&g(&[
            &["State", "Sites"],
            &["Bayern 1)", "12"],
            &["Hessen 2)", "9"],
            &["Berlin", "4"]
        ])));
        assert!(!not_table_content(&g(&[
            &["Pair", "Rate"],
            &["EUR|USD", "1.08"],
            &["GBP|USD", "1.27"],
            &["USD|JPY", "151"]
        ])));
        assert!(!not_table_content(&g(&[
            &["Bin", "Count"],
            &["[0, 10)", "4"],
            &["[10, 20)", "7"],
            &["[20, 30)", "2"]
        ])));
        assert!(!not_table_content(&g(&[
            &["Flag", "Meaning"],
            &["-q | --quiet", "less output"],
            &["-v | --verbose", "more"]
        ])));
        assert!(!not_table_content(&g(&[
            &["Step", "Owner"],
            &["1) Draft", "Ana"],
            &["2) Review", "Ben"],
            &["3) Ship", "Cy"]
        ])));
        assert!(!not_table_content(&g(&[&["𝑥", "𝑓(𝑥)"], &["0", "1"], &["1", "2"], &["2", "5"]])));
        assert!(!not_table_content(&g(&[
            &["Run", "𝑛", "𝑝", "𝑡"],
            &["A", "12", "0.4", "3.1"],
            &["B", "9", "0.2", "2.7"]
        ])));
    }
}

#[cfg(test)]
mod leader_fallback_tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn a_label_tail_among_the_amounts_is_found() {
        // the end of a wrapped label that the leader carried into the first amount cell
        assert!(label_tail_in_amounts(&vec![row(&["Receivable, net", "and $3,914 211,430", "174,019"])]));
        // a plain row, a header without a label and a long label cell are not
        assert!(!label_tail_in_amounts(&vec![row(&["Receivable", "211,430", "174,019"])]));
        assert!(!label_tail_in_amounts(&vec![row(&["", "and the year 2008 2007", "x"])]));
        assert!(!label_tail_in_amounts(&vec![row(&["1.", "Tax on the amount on line 3 by the 2026 schedule", "1."])]));
    }

    #[test]
    fn fused_amounts_skip_the_first_column_and_footnote_marks() {
        assert!(fused_amounts(&vec![row(&["Revenue", "490,998 458,610", "(77,587)"])]));
        assert!(!fused_amounts(&vec![row(&["57,000 58,000", "31", "68"])]));
        assert!(!fused_amounts(&vec![row(&["Revenue", "2005 (2)", "7"])]));
    }
}

#[cfg(test)]
mod even_header_tests {
    use super::*;

    #[test]
    fn labels_beside_signs_and_repeated_headers_keep_their_cells() {
        assert!(marked_value("— $ —"));
        assert!(!marked_value("— Canada"));
        let mut labels = table(&[&["$", "Canada"], &["€", "France"]]).rows;
        let before = labels.clone();
        fold_sign_columns(&mut labels);
        assert_eq!(labels, before);
        let rows: &[&[&str]] =
            &[&["Item", "Count", "Cost"], &["GPUs", "5", "90"], &["Item", "Count", "Cost"], &["jackets", "4", "30"]];
        let mut t = table(rows);
        fold_label_wraps(&mut t, false, &mut None);
        assert_eq!(t.rows, table(rows).rows);
    }

    fn table(rows: &[&[&str]]) -> Table {
        let rows: Grid = rows.iter().map(|r| r.iter().map(|c| c.to_string()).collect()).collect();
        let cols = (0..rows[0].len()).map(|k| (100. * k as f64, 100. * k as f64 + 80.)).collect();
        Table { rows, cols, ..Table::default() }
    }

    fn grid(rows: &[&[&str]]) -> Grid {
        rows.iter().map(|r| r.iter().map(|c| c.to_string()).collect()).collect()
    }

    #[test]
    fn a_header_is_never_folded_into_the_row_under_it() {
        let rows: &[&[&str]] = &[&["Item", "Count", "Cost"], &["widgets", "2", "10"], &["bolts", "3", "20"]];
        for header_row in [false, true] {
            let mut t = table(rows);
            t.header_row = header_row;
            fold_label_wraps(&mut t, false, &mut None);
            assert_eq!(t.rows, grid(rows));
        }
    }

    #[test]
    fn a_label_wrapped_above_its_amounts_joins_its_row() {
        let mut t = table(&[
            &["", "2026", "2025"],
            &["Leather jackets shipped under", "", ""],
            &["export licence exceptions", "310", "(45)"],
            &["GPUs held at the port", "", "on a manifest"],
            &["awaiting a signature", "75", "12"],
        ]);
        let mut shown = Some(t.rows.clone());
        shown.as_mut().unwrap()[2][1] = "310<sup>a</sup>".into();
        fold_label_wraps(&mut t, false, &mut shown);
        assert_eq!(t.rows[1], ["Leather jackets shipped under export licence exceptions", "310", "(45)"]);
        // words the gutters carried off come back, once the body has begun
        assert_eq!(t.rows[2][0], "GPUs held at the port on a manifest awaiting a signature");
        let shown = shown.unwrap();
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[1][1], "310<sup>a</sup>");
        assert_eq!(shown[2][0], t.rows[2][0]);
    }

    #[test]
    fn a_sign_goes_to_the_amount_beside_it_and_to_nothing_else() {
        let mut t = table(&[&["Bulk GPUs", "$", "1,200", ""], &["Leather jackets", "", "40", "12"]]);
        tidy_amount_columns(&mut t, &mut None, &mut None);
        assert_eq!(t.rows, grid(&[&["Bulk GPUs", "$1,200", ""], &["Leather jackets", "40", "12"]]));
        // a currency sign beside a word is a cell of its own
        let rows: &[&[&str]] = &[&["Region", "$", "Cloud"], &["Hardware", "$", "Export"], &["Jackets", "12", ""]];
        let mut t = table(rows);
        tidy_amount_columns(&mut t, &mut None, &mut None);
        assert_eq!(t.rows, grid(rows));
    }

    #[test]
    fn script_formatting_changes_no_column_and_no_header() {
        // `102` with its last digit raised is shown as a power; the plain cells decide the shape
        let plain: &[&[&str]] = &[&["A", "$100", ""], &["B", "", "102"]];
        let mut off = table(plain);
        tidy_amount_columns(&mut off, &mut None, &mut None);
        let mut on = table(plain);
        let mut shown = Some(grid(plain));
        shown.as_mut().unwrap()[1][2] = "10<sup>2</sup>".into();
        tidy_amount_columns(&mut on, &mut None, &mut shown);
        assert_eq!(off.rows, grid(&[&["A", "$100"], &["B", "102"]]));
        assert_eq!(on.rows, off.rows);
        assert_eq!(shown.unwrap(), grid(&[&["A", "$100"], &["B", "10<sup>2</sup>"]]));

        let plain: &[&[&str]] = &[
            &["", "Fiscal year", ""],
            &["", "2026", "2025"],
            &["GPUs", "102", ""],
            &["Jackets", "3", "4"],
            &["Manifests", "5", "6"],
        ];
        let mut off = table(plain);
        infer_header_levels(&mut off, &mut None);
        let mut on = table(plain);
        let mut shown = Some(grid(plain));
        shown.as_mut().unwrap()[2][1] = "10<sup>2</sup>".into();
        infer_header_levels(&mut on, &mut shown);
        assert_eq!(off.head.len(), 2);
        assert_eq!(on.head, off.head);
        assert_eq!(on.rows, off.rows);
        let shown = shown.unwrap();
        assert_eq!(shown.len(), off.rows.len());
        assert_eq!(shown[1], ["GPUs", "10<sup>2</sup>", ""]);
    }

    #[test]
    fn amounts_set_apart_inside_a_cell_close_up() {
        for (loose, tight) in
            [("$ 43,006", "$43,006"), ("18 %", "18%"), ("( 1,033 )", "(1,033)"), ("\u{2014} %", "\u{2014}%")]
        {
            assert_eq!(tight_amount(loose).as_deref(), Some(tight));
        }
        for kept in ["12 34", "$ Canada", "2026", "$43,006", "Q3 18 %"] {
            assert_eq!(tight_amount(kept), None, "{kept}");
        }
        let mut t = table(&[&["Bulk GPUs", "\u{200b}$", "$ 1,200"], &["Jackets", "", "18 %"]]);
        tighten_amounts(&mut t, &mut None, &mut None);
        assert_eq!(t.rows, grid(&[&["Bulk GPUs", "$", "$1,200"], &["Jackets", "", "18%"]]));
    }

    #[test]
    fn two_columns_under_one_label_that_no_row_fills_both_of_are_one() {
        let one = |text: &str, col: usize, colspan: usize| HeadCell { text: text.into(), col, colspan, rowspan: 1 };
        let head = vec![vec![one("", 0, 1), one("2026", 1, 1), one("2025", 2, 2)]];
        let mut t = table(&[
            &["", "2026", "2025", "2025"],
            &["Bulk GPUs", "1,200", "900", ""],
            &["Returns", "(45)", "", "(58)"],
            &["Total", "1,155", "842", ""],
        ]);
        t.head = head;
        t.header_row = true;
        t.cols[3] = (280., 291.);
        let mut sparse = t.clone();
        sparse.head[0][2].text = "Debit / Credit".into();
        sparse.rows[2][3] = "58".into();
        let before = sparse.rows.clone();
        merge_split_amount_columns(&mut sparse, &mut None);
        assert_eq!(sparse.rows, before);
        let mut distant = t.clone();
        distant.cols[3] = (280., 380.);
        let before = distant.rows.clone();
        merge_split_amount_columns(&mut distant, &mut None);
        assert_eq!(distant.rows, before);
        let mut wide = t.clone();
        merge_split_amount_columns(&mut t, &mut None);
        assert_eq!(t.rows[2], ["Returns", "(45)", "(58)"]);
        assert_eq!(t.rows[0], ["", "2026", "2025"]);
        assert_eq!((t.head[0][2].colspan, t.cols.len()), (1, 3));
        // a row that fills both keeps them apart
        wide.rows[1][3] = "7".into();
        let before = wide.rows.clone();
        merge_split_amount_columns(&mut wide, &mut None);
        assert_eq!(wide.rows, before);
    }

    #[test]
    fn stacked_header_lines_join_in_the_cells_shown_too() {
        let plain: &[&[&str]] = &[
            &["", "December 31,", "December 31,"],
            &["", "2026", "2025"],
            &["GPUs", "$120", "$90"],
            &["Jackets", "3", "4"],
            &["Manifests", "5", "6"],
        ];
        let mut t = table(plain);
        let mut shown = Some(grid(plain));
        stack_header(&mut t, &mut shown);
        assert_eq!(t.rows[0], ["", "December 31, 2026", "December 31, 2025"]);
        assert_eq!(shown.unwrap(), t.rows);
        assert!(t.header_row);
    }

    #[test]
    fn a_drawn_grid_without_amounts_keeps_its_empty_columns() {
        let mut rects: Vec<CellRect> = (0..2).flat_map(|r| (0..3).map(move |c| (r, r, c, c))).collect();
        let mut texts: Vec<String> = ["Port", "", "Carrier", "Oakland", "", "Sea"].map(String::from).to_vec();
        let (mut nc, mut budget) = (3, Budget::new(10_000.0));
        assert_eq!(fold_mark_tracks(&mut rects, &mut texts, None, &mut nc, 2, &mut budget), Some(vec![]));
        assert_eq!(nc, 3);
        // with amounts, a sign column goes into them, but not into a word
        let mut rects: Vec<CellRect> = (0..2).flat_map(|r| (0..3).map(move |c| (r, r, c, c))).collect();
        let mut texts: Vec<String> = ["GPUs", "$", "1,200", "Jackets", "$", "40"].map(String::from).to_vec();
        let mut nc = 3;
        assert!(fold_mark_tracks(&mut rects, &mut texts, None, &mut nc, 2, &mut budget).is_some());
        assert_eq!((nc, texts[1].as_str()), (2, "$1,200"));
        let mut rects: Vec<CellRect> = (0..2).flat_map(|r| (0..3).map(move |c| (r, r, c, c))).collect();
        let mut texts: Vec<String> = ["GPUs", "$", "Canada", "Jackets", "$", "40"].map(String::from).to_vec();
        let mut nc = 3;
        assert!(fold_mark_tracks(&mut rects, &mut texts, None, &mut nc, 2, &mut budget).is_some());
        assert_eq!(nc, 3);
    }

    #[test]
    fn labels_that_divide_the_columns_evenly_span_their_shares() {
        let mut t = table(&[
            &["", "", "Bulk GPUs", "", "Leather jackets"],
            &["", "Count", "Cost", "Count", "Cost"],
            &["Q1", "4,000", "$91.2", "12", "$0.4"],
            &["Q2", "6,500", "$148.0", "40", "$1.3"],
        ]);
        infer_header_levels(&mut t, &mut None);
        assert_eq!(t.head.len(), 2);
        assert_eq!(t.head[0][1], HeadCell { text: "Bulk GPUs".into(), col: 1, colspan: 2, rowspan: 1 });
        assert_eq!(t.head[0][2], HeadCell { text: "Leather jackets".into(), col: 3, colspan: 2, rowspan: 1 });
        assert_eq!(t.rows[0][1], "Bulk GPUs / Count");
        assert_eq!(t.rows.len(), 3);
    }

    #[test]
    fn a_lone_label_and_a_cut_unit_note_span_the_value_columns() {
        let mut t = table(&[
            &["", "", "Year Ended December 31", ""],
            &["", "2026", "2025", "2024"],
            &["", "(In", "thousands)", ""],
            &["Export licences", "$1,200", "$", "$640"],
            &["Shipping manifests", "310", "", "198"],
        ]);
        t.rows[3][2] = "$".into();
        infer_header_levels(&mut t, &mut None);
        assert_eq!(t.head[0][1].colspan, 3);
        assert_eq!(t.head[2][1], HeadCell { text: "(In thousands)".into(), col: 1, colspan: 3, rowspan: 1 });
    }

    #[test]
    fn a_sign_column_folds_into_the_amounts_after_it() {
        let mut t = table(&[
            &["", "", "Fiscal year", "", ""],
            &["", "", "2026", "", "2025"],
            &["Handbook fines", "$", "88", "$", "71"],
            &["Jacket allowance", "", "9", "", "6"],
        ]);
        infer_header_levels(&mut t, &mut None);
        assert_eq!(t.rows[1], ["Handbook fines", "$88", "$71"]);
        assert_eq!(t.head[0][1].colspan, 2);
    }

    #[test]
    fn undecidable_headers_are_left_alone() {
        // a lone label over columns that also name the first column may cover only some of them
        let rows: &[&[&str]] = &[
            &["", "", "Units held at customs", "", ""],
            &["Region", "Cleared", "Week 1", "Week 2", "Total"],
            &["MVIDIA Cloud", "5.5", "7.5", "9.5", "22.5"],
            &["MVIDIA Retail", "1.5", "2.5", "3.5", "7.5"],
        ];
        let mut t = table(rows);
        infer_header_levels(&mut t, &mut None);
        assert!(t.head.is_empty() && t.rows.len() == 4);
        // three labels cannot divide four columns
        let mut t = table(&[
            &["", "A", "B", "C", ""],
            &["", "w", "x", "y", "z"],
            &["r1", "1.5", "2.5", "3.5", "4.5"],
            &["r2", "5.5", "6.5", "7.5", "8.5"],
        ]);
        infer_header_levels(&mut t, &mut None);
        assert!(t.head.is_empty());
        // more than 64 columns is not looked at
        let wide: Vec<&str> = std::iter::repeat_n("", 70).collect();
        let mut t = table(&[&wide, &wide, &wide, &wide]);
        infer_header_levels(&mut t, &mut None);
        assert!(t.head.is_empty());
    }
}

#[cfg(test)]
mod structure_tests {
    use super::*;

    fn grid(rows: &[&[&str]]) -> Grid {
        rows.iter().map(|r| r.iter().map(|c| c.to_string()).collect()).collect()
    }

    #[test]
    fn compound_header_repeats_spanning_cells_and_counts_row_spans_once() {
        let cell = |text: &str, col, colspan, rowspan| HeadCell { text: text.into(), col, colspan, rowspan };
        let head = vec![
            vec![cell("Sl. No.", 0, 1, 2), cell("Deaths", 1, 2, 1), cell("", 3, 1, 2)],
            vec![cell("Count", 1, 1, 1), cell("Rate", 2, 1, 1)],
        ];
        assert_eq!(compound_header(&head, 4), ["Sl. No.", "Deaths / Count", "Deaths / Rate", ""]);
        let html = head_html(&head, &grid(&[&["1", "2", "3", "4"]]));
        assert!(html.contains("<th rowspan=\"2\">Sl. No.</th><th colspan=\"2\">Deaths</th>"), "{html}");
        assert!(html.contains("<tbody>\n<tr><td>1</td><td>2</td><td>3</td><td>4</td></tr>"), "{html}");
        // spans shrink to the kept columns; a cell over none goes
        let kept = keep_head(head, &[0, 2]);
        assert_eq!(kept[0].iter().map(|c| (c.col, c.colspan)).collect::<Vec<_>>(), [(0, 1), (1, 1)]);
        assert_eq!(kept[1].len(), 1);
    }

    #[test]
    fn head_html_escapes_text() {
        let head = vec![vec![HeadCell { text: "<b>&\"".into(), col: 0, colspan: 2, rowspan: 1 }]];
        let html = head_html(&head, &Vec::new());
        assert!(html.contains("<th colspan=\"2\">&lt;b&gt;&amp;&quot;</th>"), "{html}");
    }

    #[test]
    fn citations_and_scientific_numbers() {
        for t in ["[39]", "[3, 4]", "[12-15]", "[7\u{2013}9]"] {
            assert!(citation(t), "{t}");
        }
        for t in ["[a]", "[]", "39", "[39", "[1234567890123456789]", "[Smith 2020]"] {
            assert!(!citation(t), "{t}");
        }
    }

    #[test]
    fn prose_columns_are_running_text_not_data() {
        let news = grid(&[
            &["Heute lest ihr die letzte Aus-", "und Verteilung unserer Gra-"],
            &["gabe der Pendlerzeitung zwanzig", "tiszeitung zu tragen. Darum"],
            &["Minuten. Damit geht ein", "konzentrieren wir uns jetzt"],
            &["Stück Mediengeschichte zu", "auf unser digitales Angebot,"],
            &["Ende. Viele Jahre lang hat", "das schweizweit täglich"],
        ]);
        assert!(prose_columns(&news));
        // key/value pairs, numbers, short cells and labels are tables still
        let kv = grid(&[
            &["Name:", "Jane Example of the North"],
            &["Address:", "12 Long Road in the West"],
            &["Phone:", "555 0100 at the main desk"],
            &["Email:", "jane at example dot org"],
        ]);
        assert!(!prose_columns(&kv));
        let data = grid(&[&["Alder Farm", "140"], &["Birch Hill", "65"], &["Cedar Row", "80"], &["Dune Acres", "45"]]);
        assert!(!prose_columns(&data));
        let numbers = grid(&[
            &["the first value of the year", "12.5"],
            &["the second value of the year", "13.0"],
            &["the third value of the year", "14.25"],
        ]);
        assert!(!prose_columns(&numbers));
        // finished sentences in every cell (a table of descriptions) are not running text
        let sentences = grid(&[
            &["Replaces the worn filter.", "Takes about ten minutes."],
            &["Checks the water level.", "Needs a ladder and gloves."],
            &["Cleans the outlet grille.", "Done once every spring."],
        ]);
        assert!(!prose_columns(&sentences));
    }
}

#[cfg(test)]
mod review_geometry_tests {
    use super::*;

    fn word(x: i32, y: i32, width: i32, text: &str) -> String {
        format!(
            r#"<line><word xMin="{x}" xMax="{}" yMin="{}" yMax="{y}" baseline="{y}" fontSize="9">{text}</word></line>"#,
            x + width,
            y - 8
        )
    }

    #[test]
    fn centered_parents_can_have_unequal_widths() {
        let mut xml = String::from(r#"<page width="180" height="120">"#);
        for (x, w, t) in [(24, 12, "A"), (60, 60, "Shipping"), (132, 16, "B")] {
            xml += &word(x, 20, w, t);
        }
        for i in 0..8 {
            xml += &word(8 + 20 * i, 40, 4, "X");
        }
        xml += "</page>";
        let page = crate::model::parse(&xml).remove(0);
        let rows = visual_rows(&page, &(0..page.lines.len()).collect::<Vec<_>>(), &Params::default());
        let (head, _) = spaced_header(&rows, &[5., 25., 45.]).unwrap();
        assert_eq!(head[0].iter().map(|c| c.colspan).collect::<Vec<_>>(), [3, 3, 2]);
    }

    #[test]
    fn enclosed_margin_value_is_not_dropped() {
        let mut xml = String::from(r#"<page width="220" height="120">"#);
        for (x, t) in [(40, "Bulk"), (140, "Units")] {
            xml += &word(x, 15, 20, t);
        }
        for (y, labels) in [(35, ["A", "B", "C", "D"]), (55, ["1", "2", "3", "4"]), (75, ["5", "6", "7", "8"])] {
            for (i, t) in labels.iter().enumerate() {
                xml += &word(i as i32 * 50 + 10, y, 10, t);
            }
        }
        xml += "</page>";
        let page = crate::model::parse(&xml).remove(0);
        let ids = (0..page.lines.len()).filter(|&i| i != 7).collect::<Vec<_>>();
        let ys = vec![0., 20., 40., 60., 80.];
        let hs = ys.iter().map(|&y| (0., 200., y)).collect::<Vec<_>>();
        let v = [(0., 0., 80.), (50., 20., 80.), (100., 0., 80.), (150., 20., 80.), (200., 0., 80.)];
        let g = Group { x0: 0., x1: 200., ys };
        let (_, table, _) = grouped_grid(&page, &ids, &[7], &g, &v, &hs, &Params::default(), &mut Budget::new(100000.))
            .unwrap()
            .unwrap();
        assert_eq!(table.rows[1], ["1", "2", "3", "4"]);
    }
}
