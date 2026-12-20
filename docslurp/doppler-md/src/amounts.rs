//! Statements of amounts: a column of labels with columns of amounts set flush right beside it,
//! as financial filings print them. Row labels wrap over several lines, section labels stand
//! alone in the label column, rows are padded unevenly and striped, and header labels span
//! several amount columns. The gutter and rule readers cut such a table at every wider gap,
//! stripe or subtotal rule; here the amounts themselves give the columns (their right edges)
//! and the rows (each line that ends in amounts).

use crate::layout::Budget;
use crate::model::{Page, Word};
use crate::params::Params;
use crate::pyc::{fcmp, median, pmax, pmin, strip};
use crate::tables::{HeadCell, Row, RuledTable, Table, compound_header, line_text, rows_with_leaders};

/// A word without the zero-width characters some producers set around a sign or an amount.
fn bare(t: &str) -> &str {
    t.trim_matches(['\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}'])
}

fn sign(t: &str) -> bool {
    matches!(bare(t), "$" | "\u{20ac}" | "\u{a3}" | "\u{a5}" | "US$" | "C$" | "A$")
}

fn dash(t: &str) -> bool {
    matches!(t, "-" | "\u{2014}" | "\u{2013}")
}

fn closer(t: &str) -> bool {
    matches!(t, "%" | ")" | "%)" | ")%")
}

/// A printed amount: digits with separators, in brackets when negative, with its currency sign
/// or `%`; or a dash standing for none.
fn amount(t: &str) -> bool {
    let core = t.trim_end_matches(['%', ')']);
    if dash(core) {
        return true;
    }
    let core = core.trim_start_matches(['$', '\u{20ac}', '\u{a3}', '\u{a5}', '(']);
    let core = core.strip_prefix(['-', '\u{2212}']).unwrap_or(core);
    core.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && core.bytes().all(|b| b.is_ascii_digit() || b == b',' || b == b'.')
        && core.bytes().last().is_some_and(|b| b.is_ascii_digit())
}

fn year(t: &str) -> bool {
    t.len() == 4 && (t.starts_with("19") || t.starts_with("20")) && t.bytes().all(|b| b.is_ascii_digit())
}

/// An amount at the end of a line: its text with its sign and closing mark, its extent (from
/// the sign), the right edge of its digits' word, and how far right of a column's edge that
/// word may reach (a `)` or `%` hangs past the digits).
struct Value {
    text: String,
    x0: f64,
    /// the left edge of its digits' word
    num: f64,
    x1: f64,
    hang: f64,
    dash: bool,
    year: bool,
    /// index of its first word in the row
    start: usize,
    col: usize,
}

struct Parsed {
    words: Vec<Word>,
    values: Vec<Value>,
}

fn parse(row: &Row) -> Parsed {
    // (words of zero-width characters alone stand between nothing)
    let words: Vec<Word> =
        row.cells.iter().flat_map(|c| c.words.iter().filter(|w| !bare(&w.text).is_empty()).cloned()).collect();
    let mut values = Vec::new();
    let mut i = words.len();
    while i > 0 {
        let mut j = i;
        while j > 0 && closer(bare(&words[j - 1].text)) {
            j -= 1;
        }
        let tail = &words[j..i];
        if j == 0 || !amount(bare(&words[j - 1].text)) {
            break;
        }
        let w = &words[j - 1];
        let shown = bare(&w.text);
        j -= 1;
        let size = pmax(w.size, 1.0);
        let hang = if shown.ends_with('%') {
            0.95 * size
        } else if shown.ends_with(')') {
            0.45 * size
        } else {
            0.0
        };
        let core = shown.trim_end_matches(['%', ')']);
        let mut text = shown.to_string();
        let mut x0 = w.x0;
        if j > 0 && sign(&words[j - 1].text) {
            text.insert_str(0, bare(&words[j - 1].text));
            x0 = words[j - 1].x0;
            j -= 1;
        }
        for suffix in tail {
            text.push_str(bare(&suffix.text));
        }
        values.push(Value {
            text,
            x0,
            num: w.x0,
            x1: w.x1,
            hang,
            dash: dash(core),
            year: year(shown),
            start: j,
            col: usize::MAX,
        });
        i = j;
    }
    values.reverse();
    Parsed { words, values }
}

/// Right edges that two rows or more end an amount at, ascending.
fn anchors(edges: &mut [f64], tol: f64) -> Vec<f64> {
    edges.sort_by(|a, b| fcmp(*a, *b));
    let mut out = Vec::new();
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && edges[j] - edges[j - 1] <= tol && edges[j] - edges[i] <= 2.0 * tol {
            j += 1;
        }
        if j - i >= 2 {
            out.push(median(edges[i..j].to_vec()));
        }
        i = j;
    }
    out
}

fn anchor_of(v: &Value, anchors: &[f64], tol: f64) -> Option<usize> {
    if v.dash {
        // a dash stands anywhere in its column, left of the amounts' edge
        let k = anchors.partition_point(|a| *a < v.x1 - tol);
        let left = if k > 0 { anchors[k - 1] } else { f64::NEG_INFINITY };
        return (k < anchors.len() && v.x0 > left + tol).then_some(k);
    }
    // (the anchors ascend: only those within reach of the edge are looked at)
    let near = |slack: f64| {
        let from = anchors.partition_point(|a| *a < v.x1 - tol - slack);
        anchors[from..]
            .iter()
            .take_while(|a| **a <= v.x1 + tol)
            .enumerate()
            .map(|(k, a)| (from + k, a))
            .filter(|(_, a)| (-tol..=tol + slack).contains(&(v.x1 - **a)))
            .min_by(|a, b| fcmp((v.x1 - a.1).abs(), (v.x1 - b.1).abs()))
            .map(|(k, _)| k)
    };
    near(0.0).or_else(|| near(v.hang))
}

enum Kind {
    /// a line ending in amounts: its label, then (column, text) per amount
    Values(String, Vec<(usize, String)>),
    /// a line of label text alone
    Text(String),
    Other,
}

struct Item {
    kind: Kind,
    /// the left edge of its first amount
    zone: f64,
    years: bool,
}

fn label_text(words: &[Word]) -> String {
    let mut ws: Vec<Word> = words.to_vec();
    while ws.last().is_some_and(|w| w.text.bytes().all(|b| b == b'.' || b == b' ')) {
        ws.pop();
    }
    strip(&line_text(ws)).to_string()
}

fn continues(label: &str) -> bool {
    label.chars().next().is_none_or(|c| c.is_lowercase() || c.is_ascii_digit() || matches!(c, '(' | '$' | '&'))
}

/// The most columns of amounts one statement is read with.
const MAX_COLUMNS: usize = 40;

/// The tables of amounts among the lines `ids`: (member lines, table, bounding box) each.
pub(crate) fn amount_tables(page: &Page, ids: &[usize], p: &Params, budget: &mut Budget) -> Option<Vec<RuledTable>> {
    let words: usize = ids.iter().map(|&i| 1 + page.lines[i].words.len()).sum();
    if !budget.spend(2 * words) {
        return None;
    }
    let rows = rows_with_leaders(&page.lines, ids, p);
    let mut parsed: Vec<Parsed> = rows.iter().map(parse).collect();
    let size = median(rows.iter().map(|r| r.size).collect());
    if size.is_nan() || size <= 0.0 {
        return Some(Vec::new());
    }
    let tol = 0.45 * size;
    // columns: first where plain amounts end, then where the others (in brackets, with `%`) do
    let plain = |v: &Value| !v.dash && !v.year && v.hang == 0.0;
    let mut edges: Vec<f64> = parsed.iter().flat_map(|r| r.values.iter().filter(|v| plain(v)).map(|v| v.x1)).collect();
    let mut cols = anchors(&mut edges, tol);
    let mut rest: Vec<f64> = parsed
        .iter()
        .flat_map(|r| r.values.iter())
        .filter(|v| !v.dash && !v.year && v.hang > 0.0 && anchor_of(v, &cols, tol).is_none())
        .map(|v| v.x1)
        .collect();
    cols.extend(anchors(&mut rest, tol));
    cols.sort_by(|a, b| fcmp(*a, *b));
    cols.dedup_by(|b, a| *b - *a <= 0.5 * tol);
    if cols.is_empty() {
        return Some(Vec::new());
    }
    let mut items: Vec<Item> = Vec::with_capacity(rows.len());
    for r in parsed.iter_mut() {
        for v in r.values.iter_mut() {
            v.col = anchor_of(v, &cols, tol).unwrap_or(usize::MAX);
        }
        // amounts before the first one in a column are numbers in the label
        let first = r.values.iter().position(|v| v.col != usize::MAX).unwrap_or(r.values.len());
        let values = &r.values[first..];
        let rising = values.windows(2).all(|w| w[0].col < w[1].col && w[1].col != usize::MAX);
        let years = !values.is_empty() && values.iter().all(|v| v.year);
        // text set in two places on the line (another column of the page) is not one label
        let label_end = values.first().map_or(r.words.len(), |v| v.start);
        let apart = r.words[..label_end].windows(2).any(|w| w[1].x0 - w[0].x1 > 1.5 * pmax(w[0].size, 1.0));
        let kind = if apart {
            Kind::Other
        } else if values.is_empty() {
            Kind::Text(label_text(&r.words))
        } else if rising {
            Kind::Values(
                label_text(&r.words[..values[0].start]),
                values.iter().map(|v| (v.col, v.text.clone())).collect(),
            )
        } else {
            Kind::Other
        };
        let zone = values.first().map_or(f64::INFINITY, |v| v.x0);
        items.push(Item { kind, zone, years });
    }
    let near = |a: usize, b: usize| {
        let gap = rows[b].base - rows[a].last;
        gap > 0.0 && gap <= 3.6 * pmax(pmax(rows[a].size, rows[b].size), 1.0)
    };
    let extent = |k: usize| {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for c in &rows[k].cells {
            lo = pmin(lo, c.x0);
            hi = pmax(hi, c.x1);
        }
        (lo, hi)
    };
    let amounts = |k: usize| matches!(items[k].kind, Kind::Values(..)) && !items[k].years;
    let mut out = Vec::new();
    let mut k = 0;
    // The initial page charge covers the first pass over each row.
    let mut scanned_until = 0;
    while k < rows.len() {
        if !amounts(k) {
            k += 1;
            continue;
        }
        // the run of amount lines and label lines from here
        let start = k;
        let mut end = k + 1;
        let mut last = k;
        let mut zone = items[k].zone;
        // text right of the amounts on the table's lines: another column of the page, which
        // the column readers separate
        let right = |i: usize| parsed[i].values.last().map_or(f64::NEG_INFINITY, |v| v.x1);
        let mut edge = right(k);
        let mut beside = false;
        while end < rows.len() && near(end - 1, end) && end - last <= 5 {
            // A wide label can split a run early, making the next candidate revisit its tail.
            if end < scanned_until && !budget.spend(1 + rows[end].cells.len() + parsed[end].values.len()) {
                return None;
            }
            scanned_until = scanned_until.max(end + 1);
            if rows[end].cells.iter().any(|c| c.x0 > edge + size) {
                beside = true;
            } else {
                match &items[end].kind {
                    Kind::Values(..) if !items[end].years => {
                        zone = pmin(zone, items[end].zone);
                        edge = pmax(edge, right(end));
                        last = end;
                    }
                    Kind::Text(_) => {}
                    _ => break,
                }
            }
            end += 1;
        }
        if beside {
            k = end;
            continue;
        }
        // label lines stay left of the amounts
        let mut stop = last + 1;
        let mut seen = start;
        // (their last words may stand under the currency signs, not under the digits)
        let digits = (start..=last)
            .filter(|&i| amounts(i))
            .filter_map(|i| parsed[i].values.iter().find(|v| v.col != usize::MAX).map(|v| v.num))
            .fold(f64::INFINITY, pmin);
        // label lines start in the label column: text left of it is another column of the page
        let left = (start..=last).filter(|&i| amounts(i)).map(|i| extent(i).0).fold(f64::INFINITY, pmin);
        if (start..=last).any(|i| !amounts(i) && extent(i).0 < left - 2.0 * size) {
            k = last + 1;
            continue;
        }
        for i in start..=last {
            let wide = |i: usize| !amounts(i) && extent(i).1 > digits - 0.5 * size;
            if amounts(i) {
                seen = i;
            } else if wide(i) {
                // one short line among the rows is a section label running under the amounts
                let words: usize = rows[i].cells.iter().map(|c| c.words.len()).sum();
                // (to twenty words when it ends in a colon, as a section label does)
                let colon = rows[i].cells.last().is_some_and(|c| strip(c.text()).ends_with(':'));
                if words > if colon { 20 } else { 12 }
                    || (wide(i - 1) && wide(i + 1))
                    || (i >= 2 && wide(i - 1) && wide(i - 2))
                {
                    stop = seen + 1;
                    break;
                }
            }
        }
        k = stop;
        let mut body: Vec<usize> = (start..stop).collect();
        let lines: Vec<usize> = body.iter().copied().filter(|&i| amounts(i)).collect();
        let mut used: Vec<usize> = lines
            .iter()
            .flat_map(|&i| {
                if let Kind::Values(_, v) = &items[i].kind { v.iter().map(|x| x.0).collect() } else { Vec::new() }
            })
            .collect();
        used.sort_unstable();
        used.dedup();
        let full = lines.iter().filter(|&&i| matches!(&items[i].kind, Kind::Values(_, v) if v.len() >= 2)).count();
        let worded = lines
            .iter()
            .filter(|&&i| matches!(&items[i].kind, Kind::Values(l, _) if l.chars().any(char::is_alphabetic)))
            .count();
        // one column of labels: text set in several columns beside the amounts is another table
        let split = lines
            .iter()
            .filter(|&&i| rows[i].cells.iter().filter(|c| c.x1 <= items[i].zone + 0.5).count() >= 2)
            .count();
        // a statement, not any table of numbers: labels standing alone or wrapping among the
        // rows, or currency signs set apart from their amounts
        let statement = body.iter().any(|&i| matches!(items[i].kind, Kind::Text(_)))
            || lines.iter().any(|&i| parsed[i].words.iter().any(|w| sign(&w.text)))
            || lines.iter().any(|&i| {
                parsed[i]
                    .values
                    .iter()
                    .any(|v| v.col != usize::MAX && v.text.chars().next().is_some_and(|c| sign(&c.to_string())))
            });
        // digits grouped by spaces (`7 302,04`) are not read here
        let spaced = lines.iter().any(|&i| {
            parsed[i].values.windows(2).any(|w| {
                w[1].col != usize::MAX
                    && w[0].col != usize::MAX
                    && w[1].num - w[0].x1 < 0.6 * size
                    && w[1].num == w[1].x0
            })
        });
        if used.len() < 2
            || lines.len() < 2
            || full < 2
            || 2 * worded < lines.len()
            || 4 * split > lines.len()
            || !statement
            || spaced
        {
            continue;
        }
        // (wider statements than any printed are left to the other readers; the grid, and the
        // page's rules read once below, are paid for here)
        if used.len() > MAX_COLUMNS {
            continue;
        }
        if !budget.spend((stop - start).saturating_mul(used.len() + 1) + page.rules.len()) {
            return None;
        }
        // tracks: each column from the edge before it to its own
        let edges: Vec<f64> = used.iter().map(|&c| cols[c]).collect();
        let width = median(edges.windows(2).map(|w| w[1] - w[0]).collect());
        let track = |j: usize| (if j == 0 { edges[0] - width } else { edges[j - 1] + tol }, edges[j] + tol);
        let n = used.len();
        // where each column's amounts stand, from their signs to their edge
        let mut content: Vec<(f64, f64)> = edges.iter().map(|e| (*e, *e)).collect();
        for &i in &lines {
            for v in parsed[i].values.iter().filter(|v| v.col != usize::MAX) {
                if let Some(j) = used.iter().position(|&u| u == v.col) {
                    content[j].0 = pmin(content[j].0, v.x0);
                }
            }
        }
        // the header: lines above whose cells stand over the amounts, with at most one over the labels
        let mut head: Vec<Vec<HeadCell>> = Vec::new();
        let mut top = start;
        // label lines passed on the way up, how many of them a header line was found above, and
        // the topmost header line
        let (mut lead, mut led, mut header_top): (Vec<usize>, usize, usize) = (Vec::new(), 0, start);
        while top > 0 && head.len() < 6 && near(top - 1, top) && !amounts(top - 1) {
            let r = &rows[top - 1];
            let mut level: Vec<HeadCell> = Vec::new();
            let mut stub = String::new();
            let mut ok = !r.cells.is_empty();
            // the cells over the amounts, left to right
            let mut over: Vec<(f64, f64, String)> = Vec::new();
            for c in &r.cells {
                let text = strip(c.text()).to_string();
                if text.chars().count() > 80 {
                    ok = false;
                } else if c.x1 <= zone - 0.3 * size && c.x1 <= content[0].0 + size {
                    ok &= stub.is_empty();
                    stub = text;
                } else if c.x0 >= content[0].0 - 2.0 * size {
                    over.push((c.x0, c.x1, text));
                } else {
                    ok = false;
                }
            }
            // (each label is set against every column and, for the rule under it, every rule)
            if ok && !budget.spend(over.len().saturating_mul(n + page.rules.len())) {
                return None;
            }
            if ok && !over.is_empty() {
                // each column goes to the label nearest over it, and a label keeps the columns
                // it is centred over; a rule drawn under one label alone gives its columns outright
                let mid = |j: usize| (content[j].0 + content[j].1) / 2.0;
                let mut owner = vec![0usize; n];
                for (j, o) in owner.iter_mut().enumerate() {
                    *o = (0..over.len())
                        .min_by(|&a, &b| {
                            let d = |q: usize| {
                                let (x0, x1, _) = &over[q];
                                if mid(j) < *x0 {
                                    x0 - mid(j)
                                } else if mid(j) > *x1 {
                                    mid(j) - x1
                                } else {
                                    0.0
                                }
                            };
                            fcmp(d(a), d(b)).then(fcmp(
                                ((over[a].0 + over[a].1) / 2.0 - mid(j)).abs(),
                                ((over[b].0 + over[b].1) / 2.0 - mid(j)).abs(),
                            ))
                        })
                        .unwrap_or(0);
                }
                ok &= owner.windows(2).all(|w| w[0] <= w[1]);
                for (q, (cx0, cx1, text)) in over.iter().enumerate() {
                    if !ok {
                        break;
                    }
                    let centre = (cx0 + cx1) / 2.0;
                    let Some(mut f) = owner.iter().position(|&o| o == q) else {
                        ok = false;
                        break;
                    };
                    let mut l = owner.iter().rposition(|&o| o == q).unwrap_or(f);
                    let ruled = page
                        .rules
                        .iter()
                        .filter(|k| {
                            !k.boxed
                                && k.y1 - k.y0 <= 1.5
                                && k.x0 <= centre
                                && centre <= k.x1
                                && k.y0 >= r.base - 0.3 * size
                                && k.y0 <= r.base + 1.4 * size
                                && over
                                    .iter()
                                    .filter(|o| k.x0 <= (o.0 + o.1) / 2.0 && (o.0 + o.1) / 2.0 <= k.x1)
                                    .count()
                                    == 1
                        })
                        .next();
                    if let Some(rule) = ruled {
                        let (mut a, mut b) = (rule.x0, rule.x1);
                        // One underline can be painted in pieces, including overlapping
                        // copies. Follow only the connected run beneath the lone label.
                        if over.len() == 1 {
                            if !budget.scan(page.rules.len()) {
                                return None;
                            }
                            let mut pieces: Vec<_> = page
                                .rules
                                .iter()
                                .filter(|k| !k.boxed && k.y0 == rule.y0 && k.y1 == rule.y1 && k.color == rule.color)
                                .map(|k| (k.x0, k.x1))
                                .collect();
                            if !budget.spend(pieces.len().saturating_mul(1 + pieces.len().max(1).ilog2() as usize)) {
                                return None;
                            }
                            pieces.sort_unstable_by(|x, y| x.0.total_cmp(&y.0));
                            let mut run = None;
                            for (x0, x1) in pieces {
                                let (lo, hi) = match run {
                                    Some((lo, hi)) if x0 <= hi + 0.01 => (lo, pmax(hi, x1)),
                                    _ => (x0, x1),
                                };
                                if lo <= centre && centre <= hi {
                                    (a, b) = (lo, hi);
                                }
                                run = Some((lo, hi));
                            }
                        }
                        let inside: Vec<usize> = (f..=l).filter(|&j| a - 1.0 <= mid(j) && mid(j) <= b + 1.0).collect();
                        if let (Some(&a), Some(&b)) = (inside.first(), inside.last()) {
                            (f, l) = (a, b);
                        }
                    } else {
                        loop {
                            let off = (content[f].0 + content[l].1) / 2.0 - centre;
                            // (alone on its line, a label over all the columns need not be centred on their text)
                            let slack = if over.len() == 1 && l - f + 1 == n { 0.15 } else { 0.08 };
                            if f == l || off.abs() <= pmax(0.9 * size, slack * (content[l].1 - content[f].0)) {
                                break;
                            }
                            if off > 0.0 {
                                l -= 1;
                            } else {
                                f += 1;
                            }
                        }
                    }
                    // alone on its line and wider than a column stands apart from the next, it is
                    // over them all, wherever the page centred it
                    if ruled.is_none()
                        && over.len() == 1
                        && stub.is_empty()
                        && n >= 2
                        && l - f + 1 < n
                        && cx1 - cx0 > 1.3 * width
                    {
                        (f, l) = (0, n - 1);
                    }
                    level.push(HeadCell { text: text.clone(), col: f + 1, colspan: l - f + 1, rowspan: 1 });
                }
            }
            if ok && level.is_empty() && !stub.is_empty() && lead.len() < 3 {
                // a section label over the first row: the header may stand above it
                lead.push(top - 1);
                top -= 1;
                continue;
            }
            if !ok || level.is_empty() {
                break;
            }
            led = lead.len();
            header_top = top - 1;
            let mut cells = vec![HeadCell { text: stub, col: 0, colspan: 1, rowspan: 1 }];
            let mut at = 1;
            for c in level {
                cells.extend((at..c.col).map(|col| HeadCell { text: String::new(), col, colspan: 1, rowspan: 1 }));
                at = c.col + c.colspan;
                cells.push(c);
            }
            cells.extend((at..=n).map(|col| HeadCell { text: String::new(), col, colspan: 1, rowspan: 1 }));
            head.insert(0, cells);
            top -= 1;
        }
        let top = header_top;
        lead.truncate(led);
        lead.reverse();
        if lines.len() < 3 && head.is_empty() {
            continue;
        }
        // a drawn grid is the rule readers' to read
        let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
        for i in top..stop {
            let (a, b) = extent(i);
            x0 = pmin(x0, a);
            x1 = pmax(x1, b);
        }
        let (y0, y1) = (
            rows[top].cells.iter().map(|c| c.y0).fold(f64::INFINITY, pmin),
            rows[stop - 1].cells.iter().map(|c| c.y1).fold(f64::NEG_INFINITY, pmax),
        );
        if page.rules.iter().any(|q| {
            q.x1 - q.x0 <= 1.5
                && q.y1 - q.y0 > 0.8 * size
                && q.x0 > x0
                && q.x1 < x1
                && q.y1 > y0
                && q.y0 < y1
                && crate::tables::luminance(&q.color) <= 0.8
        }) {
            continue;
        }
        body.splice(0..0, lead.iter().copied());
        // header lines that fill the same cells are one level
        let mut i = 0;
        while i + 1 < head.len() {
            let same = |a: &Vec<HeadCell>, b: &Vec<HeadCell>| {
                a.iter()
                    .filter(|c| !c.text.is_empty())
                    .all(|c| b.iter().any(|d| d.col == c.col && d.colspan == c.colspan))
            };
            if same(&head[i], &head[i + 1]) && same(&head[i + 1], &head[i]) {
                let lower = head.remove(i + 1);
                for c in lower {
                    if let Some(up) = head[i].iter_mut().find(|u| u.col == c.col && u.colspan == c.colspan) {
                        up.text = strip(&format!("{} {}", up.text, c.text)).to_string();
                    }
                }
            } else {
                i += 1;
            }
        }
        // the rows: a label line joins the row under it when that row's label goes on from it,
        // or the row above when it goes on from that one; else it is a section label
        let slot = |c: usize| 1 + used.iter().position(|&u| u == c).unwrap_or(0);
        let mut grid: Vec<Vec<String>> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut above_values = false;
        for (at, &i) in body.iter().enumerate() {
            match &items[i].kind {
                Kind::Text(t) => {
                    let next = body[at + 1..].iter().find_map(|&j| match &items[j].kind {
                        Kind::Values(l, _) => Some(continues(l)),
                        _ => None,
                    });
                    if pending.is_empty() && above_values && continues(t) && !t.is_empty() && next != Some(true) {
                        if let Some(row) = grid.last_mut() {
                            row[0] = format!("{} {t}", row[0]);
                        }
                    } else if let Some(open) =
                        pending.last_mut().filter(|o| continues(t) && !t.is_empty() && !o.ends_with(':'))
                    {
                        // a label line going on from the label line above it
                        *open = format!("{open} {t}");
                    } else {
                        pending.push(t.clone());
                        above_values = false;
                    }
                }
                Kind::Values(label, values) => {
                    let mut label = label.clone();
                    while let Some(t) = pending.last() {
                        if continues(&label) && !t.ends_with(':') {
                            label = strip(&format!("{t} {label}")).to_string();
                            pending.pop();
                        } else {
                            break;
                        }
                    }
                    for t in pending.drain(..) {
                        let mut row = vec![String::new(); n + 1];
                        row[0] = t;
                        grid.push(row);
                    }
                    let mut row = vec![String::new(); n + 1];
                    row[0] = label;
                    for (c, text) in values {
                        row[slot(*c)] = text.clone();
                    }
                    grid.push(row);
                    above_values = true;
                }
                Kind::Other => {}
            }
        }
        let label_right = body.iter().filter(|&&i| !amounts(i)).map(|&i| extent(i).1).fold(x0, pmax);
        let mut columns = vec![(x0, pmin(pmax(label_right, x0 + 1.0), track(0).0))];
        columns.extend((0..n).map(track));
        let mut table = Table { rows: grid, cols: columns, ..Table::default() };
        if !head.is_empty() {
            table.rows.insert(0, compound_header(&head, n + 1));
            table.head = head;
            table.header_row = true;
        }
        let members: Vec<usize> = (top..stop).flat_map(|i| rows[i].ids.iter().copied()).collect();
        out.push((members, table, (x0, y0, x1, y1)));
    }
    Some(out)
}
