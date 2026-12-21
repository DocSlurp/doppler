//! Assignment and reading order for one page, before Markdown serialization.
//!
//! Geometry carries owned table placements. Replacing member lines consumes a collection;
//! each overlapping region gets its own collection, so no membership flags outlive a region.

use std::collections::HashSet;
use std::rc::Rc;

use crate::TableFormat;
use crate::heading_levels::HeadingTable;
use crate::images::Figure;
use crate::layout::{Budget, Elem, LINE_UNITS, SCAN_PER_UNIT, WORD_UNITS, regions_within};
use crate::model::{Line, Page, Word};
use crate::params::{Params, UseBlocks};
use crate::patterns::data_cell;
use crate::prose::{Paragraph, SENT_END, Seq, SeqItem, group_within};
use crate::pyc::{Counter, char_len, fcmp, median, pmax, pmin, rstrip, split_count, strip};
use crate::stitch::{Carry, stitch};
use crate::tables::{Table, find_tables_within, grid_html, grid_markdown_with, ruled_tables};

#[derive(Clone, Debug)]
pub(crate) struct PlacedTable {
    pub table: Rc<Table>,
    /// Optional display grid, never used to decide which tables join.
    pub script_rows: Option<crate::tables::Grid>,
    pub x0: f64,
    pub x1: f64,
    pub y0: f64,
    /// the bottom edge (a gutter table's last line, a ruled table's last rule)
    pub y1: f64,
    pub header: Option<Vec<String>>,
    pub ruled: bool,
    /// how sure the layout is of the table's structure (see [`crate::table_quality`])
    pub quality: Option<crate::table_quality::Quality>,
}

pub(crate) enum FlowItem {
    Paragraph(Paragraph),
    Table(PlacedTable),
    /// a rotated region, already laid out and rendered in its own frame
    Rendered(Rc<Vec<String>>),
}

pub(crate) enum Block {
    /// `small`: set in print smaller than the body's (by `aside_size`); `lines`: how many;
    /// `size`: a heading's size in points when it is at least `heading_ratio` times the body
    /// (ranked by `--heading-levels rank`), else 0
    Text {
        text: String,
        heading: u8,
        list: bool,
        caption: bool,
        small: bool,
        lines: usize,
        size: f64,
        /// the lines the text was read from, in order (for links: [`crate::annots`])
        src: Vec<Rc<Line>>,
    },
    Table(PlacedTable),
    Rendered(Rc<Vec<String>>),
}

/// What a non-line element carries through region splitting.
#[derive(Clone, Debug)]
pub(crate) enum Placed {
    Table(Rc<PlacedTable>),
    Rendered(Rc<Vec<String>>),
}

type Placement = Elem<Option<Placed>>;

/// A page whose content has its final ownership and reading order.
pub(crate) struct PageLayout {
    pub(crate) blocks: Vec<Block>,
}

/// A reading-order block before serialization or cross-page table joining.
#[derive(Clone, Debug)]
pub struct LayoutBlock {
    pub page: u32,
    pub order: usize,
    pub kind: &'static str,
    pub bbox: Option<[f64; 4]>,
}

/// The optional bounded geometry record set. No document text is duplicated here.
#[derive(Clone, Debug, Default)]
pub struct LayoutRecords {
    pub blocks: Vec<LayoutBlock>,
    pub dropped: usize,
}

impl LayoutRecords {
    pub(crate) fn add_page(&mut self, page: u32, layout: &PageLayout) {
        let count = layout.blocks.len().min(4096).min(100_000 - self.blocks.len());
        self.dropped += layout.blocks.len() - count;
        for (order, block) in layout.blocks[..count].iter().enumerate() {
            let (kind, bbox) = match block {
                Block::Text { heading, list, caption, src, .. } => {
                    let kind = if *heading > 0 {
                        "heading"
                    } else if *list {
                        "list"
                    } else if *caption {
                        "caption"
                    } else {
                        "paragraph"
                    };
                    let bbox = src
                        .iter()
                        .map(|l| [l.x0, l.y0, l.x1, l.y1])
                        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
                    (kind, bbox)
                }
                Block::Table(t) => ("table", Some([t.x0, t.y0, t.x1, t.y1])),
                Block::Rendered(_) => ("rendered", None),
            };
            self.blocks.push(LayoutBlock { page, order, kind, bbox });
        }
    }
}

impl PageLayout {
    /// Return no partial layout if the shared work budget is exhausted.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn within(
        page: &Page,
        drop: &[bool],
        body: f64,
        body_color: &str,
        p: &Params,
        format: TableFormat,
        budget: &mut Budget,
        figures: &[Figure],
        seal: &str,
    ) -> Option<Self> {
        // the labels of a vector figure are written after its marker, not in the flow
        let labelled: HashSet<usize> = figures.iter().flat_map(|f| f.labels.iter().copied()).collect();
        let ids: Vec<usize> = (0..page.lines.len()).filter(|&i| !drop[i] && !labelled.contains(&i)).collect();
        let mut per_block: Counter<i64> = Counter::new();
        for &i in &ids {
            per_block.add(page.lines[i].block, 1);
        }
        let use_blocks = match p.use_blocks {
            UseBlocks::On => true,
            UseBlocks::Auto => !per_block.is_empty() && median(per_block.counts().map(|c| c as f64).collect()) >= 1.5,
            UseBlocks::Off => false,
        };
        // lines of a rotation read in their own frame are laid out there (sharing the budget)
        // and come back as one rendered element at their upright extent
        let (ids, groups) = crate::rotation::split(page, &ids, p);
        // the linear work of each line and word laid out here (a rotation's lines are charged
        // by its own layout)
        let words: usize = ids.iter().map(|&i| page.lines[i].words.len()).sum();
        if !budget.spend(ids.len().saturating_mul(LINE_UNITS).saturating_add(words.saturating_mul(WORD_UNITS))) {
            return None;
        }
        let mut rendered = Vec::with_capacity(groups.len());
        for g in groups {
            let no_drop = vec![false; g.page.lines.len()];
            let sub = PageLayout::within(&g.page, &no_drop, body, body_color, p, format, budget, &[], seal)?;
            let parts: Vec<String> = render_blocks(sub.blocks, format, p.display_math_paragraphs, seal)
                .into_iter()
                .filter(|s| !strip(s).is_empty())
                .collect();
            let item = Some(Placed::Rendered(Rc::new(parts)));
            rendered.push(Elem { line: None, table: item, x0: g.x0, x1: g.x1, y0: g.y0, y1: g.y1 });
        }
        let mut elements: Vec<Placement> = ids
            .iter()
            .map(|&i| {
                let l = &page.lines[i];
                Elem { line: Some(i), table: None, x0: l.x0, x1: l.x1, y0: l.y0, y1: l.y1 }
            })
            .collect();
        let mut ruled = Vec::new();
        // statements of amounts first: their lines are then no one else's
        let mut ids = ids;
        if p.amount_tables && p.tables {
            let found = crate::amounts::amount_tables(page, &ids, p, budget)?;
            if !found.is_empty() {
                let taken: HashSet<usize> = found.iter().flat_map(|t| t.0.iter().copied()).collect();
                ids.retain(|i| !taken.contains(i));
                let tables = found.into_iter().map(|(members, table, (x0, y0, x1, y1))| {
                    let table = Rc::new(PlacedTable {
                        table: Rc::new(table),
                        x0,
                        x1,
                        y0,
                        y1,
                        header: None,
                        ruled: false,
                        script_rows: None,
                        quality: None,
                    });
                    (members, Elem { line: None, table: Some(Placed::Table(table)), x0, x1, y0, y1 })
                });
                elements = replace_members(elements, tables);
            }
        }
        if p.rules && p.tables {
            let margin_ids: Vec<_> = (0..page.lines.len()).filter(|i| drop[*i] && !labelled.contains(i)).collect();
            let tables = ruled_tables(page, &ids, &margin_ids, body, p, format, budget)?
                .into_iter()
                .filter(|(_, t, _)| !crate::tables::not_table_content(&t.rows))
                .map(|(members, table, (x0, y0, x1, y1))| {
                    let table = Rc::new(PlacedTable {
                        table: Rc::new(table),
                        x0,
                        x1,
                        y0,
                        y1,
                        header: None,
                        ruled: true,
                        script_rows: None,
                        quality: None,
                    });
                    ruled.push(table.clone());
                    (members, Elem { line: None, table: Some(Placed::Table(table)), x0, x1, y0, y1 })
                });
            elements = replace_members(elements, tables);
        }
        elements.extend(rendered);
        // a picture between paragraphs: a barrier of its own, ordered by where it lies
        elements.extend(figures.iter().map(|f| Elem {
            line: None,
            table: Some(Placed::Rendered(Rc::new(figure_parts(page, f)))),
            x0: f.x0,
            x1: f.x1,
            y0: f.y0,
            y1: f.y1,
        }));
        let mut blocks: Vec<Block> = Vec::new();
        let mut tail: Option<Tail> = None;
        for region in regions_within(&elements, &page.lines, body, p, 0, budget)? {
            // A narrow gutter can place the same line in two regions. Each region assigns
            // its own copy: a table in the left region cannot consume right-region prose.
            let seq = assign_region(page, region, &ruled, body, p, budget)?;
            let mut items = group_within(&seq, body, body_color, p, use_blocks, budget)?;
            let interrupted = p.join_interrupted_paragraphs;
            if interrupted {
                join_within_column(&mut items, body, p, budget)?;
            }
            let open = tail.take();
            let folded = if p.join_column_breaks {
                join_column_break(&mut blocks, open.as_ref(), &mut items, body, p)
            } else {
                None
            };
            if items.is_empty() {
                // the whole region continued the paragraph before it, which may run on
                tail = folded;
                continue;
            }
            let carried = if interrupted && p.join_column_breaks { folded.or(open) } else { None };
            // a region of asides alone (figure labels, a picture, a caption) leaves the paragraph
            // before it open: its blocks go after that paragraph's
            if let Some(t) = &carried
                && let Some(strong) = asides(&items, reference(t.last.size(), body), p)
            {
                blocks.extend(finish_region(items, p));
                tail = carried.map(|t| Tail { interrupted: true, strong: t.strong || strong, ..t });
                continue;
            }
            let last = if interrupted { region_tail(&items, body, p) } else { plain_tail(&items) };
            // the blocks of the asides after the paragraph
            let after = last.as_ref().map_or(0, |(k, _)| items.len() - 1 - k);
            // a region beside the open paragraph's column (another column's text, a figure's)
            // that ends in nothing that could go on leaves it open too
            let beside = match &carried {
                Some(t) if last.as_ref().is_none_or(|(_, own)| own.lines < 2) => beside(&items, t, budget)?,
                _ => false,
            };
            blocks.extend(finish_region(items, p));
            if beside {
                tail = carried.map(|t| Tail { beside: true, ..t });
                continue;
            }
            // the paragraph and the asides after it are the last blocks: a paragraph is only
            // absorbed into a table that follows it
            tail = last.and_then(|(_, t)| {
                let block = blocks.len().checked_sub(1 + after)?;
                matches!(blocks[block], Block::Text { heading: 0, list: false, caption: false, .. })
                    .then_some(Tail { block, ..t })
            });
        }
        if p.margin_labels {
            join_wrapped_headings(&mut blocks, p);
        }
        if p.ruled_header_spans {
            join_band_headers(&mut blocks, body);
        }
        if p.table_fragments {
            join_table_fragments(&mut blocks, body);
        }
        if p.table_header_block && p.table_titles {
            adopt_header_blocks(&mut blocks, p);
        }
        join_hyphen_breaks(&mut blocks, p);
        Some(Self { blocks })
    }

    /// Mark what this page continues from the previous one (see [`crate::stitch`]) and say what it
    /// leaves open.
    pub(crate) fn stitch(&mut self, prev: &Carry, page_height: f64, p: &Params, seal: &str) -> Carry {
        stitch(&mut self.blocks, prev, page_height, p, seal)
    }

    /// With `--markers`: a `<!-- doppler:table method=M confidence=C -->` comment before each table
    /// (before its `table-continued` marker, which stays right above the table; C empty when the
    /// table was too large to judge), and its entry in `notes`. `page` is the
    /// PDF page number; `seal` goes into the comments (see [`crate::images::seal`]).
    pub(crate) fn mark_tables(
        &mut self,
        page: &Page,
        drop: &[bool],
        number: u32,
        seal: Option<&str>,
        notes: &mut Vec<crate::table_quality::TableNote>,
        dropped: &mut usize,
    ) {
        use crate::table_quality::{LineIndex, Method, TableNote, assess, fixed2};
        // how sure the layout is of each table (bounded: see `table_quality`)
        if !self.blocks.iter().any(|b| matches!(b, Block::Table(_))) {
            return;
        }
        let mut index = LineIndex::new(page, drop);
        for b in &mut self.blocks {
            if let Block::Table(t) = b {
                t.quality = assess(page, &mut index, &t.table, t.ruled, (t.x0, t.y0, t.x1, t.y1));
            }
        }
        let page = number;
        let mut out = Vec::with_capacity(self.blocks.len() + 4);
        let mut index = 0;
        for b in self.blocks.drain(..) {
            if let Block::Table(t) = &b {
                let method = if t.ruled { Method::Ruled } else { Method::Whitespace };
                if let Some(seal) = seal {
                    let confidence = t.quality.map(|q| fixed2(q.confidence())).unwrap_or_default();
                    let marker = Block::Rendered(Rc::new(vec![format!(
                        "<!-- doppler{seal}:table method={} confidence={confidence} -->",
                        method.as_str()
                    )]));
                    // before a `table-continued` marker, which stays right above its table
                    let own = format!("<!-- doppler{seal}:table-continued ");
                    let continued = matches!(out.last(), Some(Block::Rendered(parts))
                        if parts.len() == 1 && parts[0].starts_with(&own));
                    if continued {
                        out.insert(out.len() - 1, marker);
                    } else {
                        out.push(marker);
                    }
                }
                if notes.len() >= crate::MAX_DOC_TABLES {
                    *dropped += 1;
                } else {
                    notes.push(TableNote {
                        page,
                        index,
                        method,
                        rows: t.table.rows.len() + usize::from(t.header.is_some()),
                        columns: t.table.cols.len(),
                        bbox: (t.x0, t.y0, t.x1, t.y1),
                        quality: t.quality,
                    });
                }
                index += 1;
            }
            out.push(b);
        }
        self.blocks = out;
    }

    /// Sets the level of every heading of at least `heading_ratio` times the body by its size's
    /// rank in the document (see [`crate::heading_levels`]), in reading order.
    ///
    /// Charges `budget` for each lookup (a binary search of the table) and for each size added (a
    /// move of the smaller sizes). The page is laid out by then, so running out does not degrade
    /// it; the units count towards the document budget.
    pub(crate) fn relevel(&mut self, table: &mut HeadingTable, p: &Params, budget: &mut Budget) {
        for b in &mut self.blocks {
            if let Block::Text { heading, size, .. } = b
                && *heading != 0
                && *size > 0.0
            {
                let known = table.len();
                *heading = table.level(*size, p);
                let search = (usize::BITS - known.leading_zeros()) as usize;
                // a memory move of the smaller sizes, a few times cheaper per size than a scan
                let moved = if table.len() > known { known / (4 * SCAN_PER_UNIT) } else { 0 };
                budget.spend(1 + search + moved);
            }
        }
    }

    /// The page's Markdown; `seal` goes into its links (see [`crate::annots::link_text`]).
    pub(crate) fn markdown(self, tables: TableFormat, math: bool, seal: &str) -> String {
        render_blocks(self.blocks, tables, math, seal)
            .into_iter()
            .filter(|s| !strip(s).is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// A figure's marker, then the text of its labels (top to bottom, left to right) as one
/// paragraph.
fn figure_parts(page: &Page, f: &Figure) -> Vec<String> {
    let mut parts = vec![f.marker.to_string()];
    let mut labels: Vec<&Line> = f.labels.iter().filter_map(|&i| page.lines.get(i).map(|l| &**l)).collect();
    labels.sort_by(|a, b| crate::pyc::fcmp(a.y0 + a.y1, b.y0 + b.y1).then(crate::pyc::fcmp(a.x0, b.x0)));
    let text: Vec<&str> = labels.iter().map(|l| strip(l.text())).filter(|t| !t.is_empty()).collect();
    if !text.is_empty() {
        parts.push(text.join(" "));
    }
    parts
}

/// The last paragraph of a region, which the next region's first paragraph may continue.
struct Tail {
    /// index of its block in the page's blocks (set once the block exists)
    block: usize,
    /// its last line, and how many lines it has
    last: Rc<Line>,
    lines: usize,
    /// the left and right edges of its lines
    left: f64,
    right: f64,
    /// the lowest edge of its column: its last line, or the asides below it
    bottom: f64,
    /// asides (pictures, smaller print) come between it and whatever continues it
    interrupted: bool,
    /// and one of them shows a figure or a footnote, not just smaller print
    strong: bool,
    /// regions beside its column come between it and whatever continues it
    beside: bool,
}

/// Whether all of a region's lines and tables lie left or right of the paragraph `t`'s column
/// (charging the lines visited).
fn beside(items: &[FlowItem], t: &Tail, budget: &mut Budget) -> Option<bool> {
    let out = |x0: f64, x1: f64| x1 <= t.left || x0 >= t.right;
    for item in items {
        let all = match item {
            FlowItem::Paragraph(para) => {
                if !budget.spend(para.lines.len()) {
                    return None;
                }
                para.lines.iter().all(|l| out(l.x0, l.x1))
            }
            FlowItem::Table(tab) => out(tab.x0, tab.x1),
            FlowItem::Rendered(_) => false,
        };
        if !all {
            return Some(false);
        }
    }
    Some(true)
}

/// The lowest edge of the lines and tables of a region's items (pictures have no extent here).
fn bottom_of(items: &[FlowItem]) -> f64 {
    items
        .iter()
        .map(|item| match item {
            FlowItem::Paragraph(para) => para.lines.iter().map(|l| l.y1).fold(f64::NEG_INFINITY, pmax),
            FlowItem::Table(t) => t.y1,
            FlowItem::Rendered(_) => f64::NEG_INFINITY,
        })
        .fold(f64::NEG_INFINITY, pmax)
}

fn plain(para: &Paragraph) -> bool {
    para.level == 0 && para.kind.is_none() && !para.lines.is_empty()
}

/// The region's last item when it is a plain paragraph, with its index.
fn plain_tail(items: &[FlowItem]) -> Option<(usize, Tail)> {
    match items.last()? {
        FlowItem::Paragraph(para) if plain(para) => Tail::of(para).map(|t| (items.len() - 1, t)),
        _ => None,
    }
}

impl Tail {
    fn of(para: &Paragraph) -> Option<Tail> {
        let last = para.lines.last()?.clone();
        let right = para.lines.iter().map(|l| l.x1).fold(f64::NEG_INFINITY, pmax);
        let bottom = last.y1;
        let left = left_of(&para.lines);
        Some(Tail {
            block: 0,
            last,
            lines: para.lines.len(),
            left,
            right,
            bottom,
            interrupted: false,
            strong: false,
            beside: false,
        })
    }
}

/// An end of sentence: a paragraph ending in one is not cut short.
const TERMINAL: [char; 9] = ['.', '!', '?', ':', ';', '"', '”', '’', '…'];

/// The text evidence that `next` continues the paragraph `text` whose last line is `a` (of `lines`
/// lines, running to `right`): the earlier one has no end of sentence and its last line runs to
/// its right edge (the line was cut by the layout, not by the paragraph's end); the later one
/// starts in lowercase in the same size, weight and colour; both are plain paragraphs (no
/// heading, list or caption).
fn continues(text: &str, a: &Line, lines: usize, right: f64, next: &Paragraph, p: &Params) -> bool {
    let Some(b) = next.lines.first() else { return false };
    let size = pmax(a.size(), 1.0);
    plain(next)
        && strip(&next.text).chars().next().is_some_and(crate::pyc::is_lower)
        && !rstrip(text).ends_with(TERMINAL)
        && lines >= 2
        && a.x1 >= right - 2.0 * size
        && !crate::prose::style_change(a, b, p)
}

/// Content that can sit inside a paragraph without ending it: a picture, or print smaller than
/// the paragraph's `size` (figure labels, a caption, a footnote). `Some(true)` when the item by
/// itself shows a figure: a picture, or print so small that only figure labels use it.
fn aside(item: &FlowItem, size: f64, p: &Params) -> Option<bool> {
    match item {
        FlowItem::Rendered(parts) => (parts.len() == 1 && crate::images::is_marker(&parts[0])).then_some(true),
        FlowItem::Paragraph(para) if !para.lines.is_empty() => {
            let s = median(para.lines.iter().map(|l| l.size()).collect());
            (s <= p.aside_size * size).then_some(s <= p.aside_tiny * size)
        }
        _ => None,
    }
}

/// A footnote opens with its mark: a number of up to three digits and a space, a symbol, or a
/// superscript digit.
pub(crate) fn footnote_marked(text: &str) -> bool {
    let t = strip(text);
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) {
        return t[digits..].starts_with(' ');
    }
    t.starts_with(['*', '†', '‡', '§', '¶', '⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'])
}

/// Whether `items` are all asides of a paragraph of `size`, and if so whether one is strong
/// evidence of an interruption.
fn asides(items: &[FlowItem], size: f64, p: &Params) -> Option<bool> {
    let mut strong = false;
    for item in items {
        strong |= aside(item, size, p)?;
    }
    Some(strong)
}

/// The region's earliest plain paragraph that only asides follow (their blocks will follow its
/// block), with its index in `items`. There, at the bottom of the column, a footnote is strong
/// evidence too. One pass from the end, keeping the extremes of the sizes below.
fn region_tail(items: &[FlowItem], body: f64, p: &Params) -> Option<(usize, Tail)> {
    let mut best: Option<(usize, Tail)> = None;
    let (mut largest, mut smallest, mut bottom) = (f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let (mut picture, mut footnote, mut rest) = (false, false, false);
    for (k, item) in items.iter().enumerate().rev() {
        match item {
            FlowItem::Paragraph(para) if !para.lines.is_empty() => {
                if plain(para)
                    && let Some(t) = Tail::of(para)
                {
                    let size = reference(t.last.size(), body);
                    if largest > p.aside_size * size {
                        break;
                    }
                    let t = if rest {
                        let strong = picture || footnote || smallest <= p.aside_tiny * size;
                        Tail { bottom: pmax(t.bottom, bottom), interrupted: true, strong, ..t }
                    } else {
                        t
                    };
                    best = Some((k, t));
                }
                let s = median(para.lines.iter().map(|l| l.size()).collect());
                largest = pmax(largest, s);
                smallest = pmin(smallest, s);
                bottom = para.lines.iter().map(|l| l.y1).fold(bottom, pmax);
                footnote |= footnote_marked(&para.text);
            }
            FlowItem::Rendered(_) if aside(item, 1.0, p).is_some() => picture = true,
            _ => break,
        }
        rest = true;
    }
    best
}

/// The size asides are measured against: the paragraph's, but never more than the body's (the
/// body text after a large-print paragraph does not interrupt it).
fn reference(size: f64, body: f64) -> f64 {
    pmax(pmin(size, body), 1.0)
}

/// A paragraph that runs down a column, is interrupted by a figure (a picture, its labels, its
/// caption) and goes on below it in the same column is one paragraph, followed by the figure.
/// The evidence is that of [`continues`], strong asides between the two halves (see [`asides`]),
/// and the two halves share the column: the same left and right edges, and the later one starts
/// at the left edge, below the earlier one.
fn join_within_column(items: &mut Vec<FlowItem>, body: f64, p: &Params, budget: &mut Budget) -> Option<()> {
    let mut i = 0;
    while i < items.len() {
        let FlowItem::Paragraph(a) = &items[i] else {
            i += 1;
            continue;
        };
        let Some(la) = a.lines.last().filter(|_| plain(a)) else {
            i += 1;
            continue;
        };
        let size = pmax(la.size(), 1.0);
        let small = reference(la.size(), body);
        let mut j = i + 1;
        let mut strong = false;
        while let Some(s) = items.get(j).and_then(|it| aside(it, small, p)) {
            strong |= s;
            j += 1;
        }
        // each aside visited (none on pages without asides, so their work is unchanged)
        if j > i + 1 && !budget.spend(j - i - 1) {
            return None;
        }
        let joins = strong
            && j > i + 1
            && match items.get(j) {
                Some(FlowItem::Paragraph(b)) => same_column_below(a, b, size, p),
                _ => false,
            };
        if !joins {
            i = j;
            continue;
        }
        let FlowItem::Paragraph(b) = items.remove(j) else { return None };
        if let FlowItem::Paragraph(a) = &mut items[i] {
            crate::prose::append_prose_line(&mut a.text, strip(&b.text), p);
            a.lines.extend(b.lines);
        }
        // the joined paragraph may be interrupted again
    }
    Some(())
}

fn same_column_below(a: &Paragraph, b: &Paragraph, size: f64, p: &Params) -> bool {
    let Some(la) = a.lines.last() else { return false };
    let right = a.lines.iter().map(|l| l.x1).fold(f64::NEG_INFINITY, pmax);
    continues(&a.text, la, a.lines.len(), right, b, p) && below_in_column(left_of(&a.lines), right, la, b, size)
}

fn left_of(lines: &[Rc<Line>]) -> f64 {
    lines.iter().map(|l| l.x0).fold(f64::INFINITY, pmin)
}

/// `b` starts below `last`, the last line of a paragraph spanning `left..right`, at its left
/// edge, and keeps within its edges: the same column.
fn below_in_column(left: f64, right: f64, last: &Line, b: &Paragraph, size: f64) -> bool {
    let Some(fb) = b.lines.first() else { return false };
    let lb0 = left_of(&b.lines);
    let lb1 = b.lines.iter().map(|l| l.x1).fold(f64::NEG_INFINITY, pmax);
    // the column's later lines may start left of its earlier ones, under a margin label
    fb.y0 > last.y1
        && lb0 >= left - 4.0 * size
        && lb0 <= left + 2.0 * size
        && fb.x0 <= left + size
        && lb1 <= right + 2.0 * size
        && (b.lines.len() == 1 || (right - lb1).abs() <= 2.0 * size)
}

/// A paragraph that runs to the bottom of one column and goes on at the top of the next was
/// split by the column break. When the first paragraph of the region just grouped continues
/// the last one of the region before it, fold it into that block (dropping it from `items`),
/// and return what the folded paragraph leaves as the tail.
///
/// The evidence is that of [`continues`]; the later one starts higher up the page; and the
/// earlier column goes down as far as the later region's content does (within three lines),
/// as a column does that runs out of room, not one that something else cut short. Asides
/// (see [`asides`]) may come between: below the earlier paragraph, in regions of their own,
/// or above the later one; they stay where they are, after the joined paragraph, and then one
/// of them must be strong evidence. Past asides the later paragraph may also go on below the
/// earlier one in its column (asides that span the page cut the column into regions).
fn join_column_break(
    blocks: &mut [Block],
    tail: Option<&Tail>,
    items: &mut Vec<FlowItem>,
    body: f64,
    p: &Params,
) -> Option<Tail> {
    let t = tail?;
    let a = &t.last;
    let size = pmax(a.size(), 1.0);
    let small = reference(a.size(), body);
    // leading asides only when asides may interrupt
    let k = if p.join_interrupted_paragraphs { items.iter().position(|it| aside(it, small, p).is_none())? } else { 0 };
    let lead = asides(&items[..k], small, p)?;
    let Some(FlowItem::Paragraph(next)) = items.get(k) else { return None };
    let Block::Text { text, .. } = &blocks[t.block] else { return None };
    let b = next.lines.first()?;
    let interrupted = t.interrupted || k > 0;
    let strong = !interrupted || t.strong || lead;
    let below = p.join_interrupted_paragraphs && below_in_column(t.left, t.right, a, next, size);
    // a column break; asides that cut the column into regions above and below them; or the
    // next line of the column, which a region boundary (another column's text beside it) cut off
    let geometry = (!t.beside && b.y0 < a.y0 && t.bottom >= bottom_of(items) - 3.0 * size && strong)
        || (interrupted && below && strong)
        || (below && b.y0 - a.y1 <= 0.5 * size);
    let continues = continues(text, a, t.lines, t.right, next, p) && geometry;
    if !continues {
        return None;
    }
    let FlowItem::Paragraph(next) = items.remove(k) else { return None };
    if let Block::Text { text, src, .. } = &mut blocks[t.block] {
        crate::prose::append_prose_line(text, strip(&next.text), p);
        src.extend(next.lines.iter().cloned());
    }
    // the paragraph may run on into a third column
    Tail::of(&next).map(|folded| Tail { block: t.block, ..folded })
}

/// Two prose paragraphs in a row, the first ending in a letter and a hyphen and the second
/// starting in lowercase on the next line of the first one's column, both in body print or
/// both in small print:
/// one paragraph that the layout broke at the hyphen (see [`crate::hyphens`]). Only neighbouring text blocks: never across a table, a
/// picture or a rendered region, never into a heading, a caption or a list item.
fn join_hyphen_breaks(blocks: &mut Vec<Block>, p: &Params) {
    if !p.dehyphenate {
        return;
    }
    // (a paragraph broken at a hyphen is one that something interrupted)
    let interrupted = p.join_interrupted_paragraphs;
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for mut b in std::mem::take(blocks) {
        let Some(a) = out.last_mut() else {
            out.push(b);
            continue;
        };
        let joins = match (&*a, &b) {
            (
                Block::Text { text: ta, heading: 0, caption: false, small: sa, src: src_a, .. },
                Block::Text { text: tb, heading: 0, caption: false, list: false, small: sb, src: src_b, .. },
            ) => {
                interrupted
                    && sa == sb
                    && crate::prose::ends_hyphenated_letter(rstrip(ta))
                    && strip(tb).chars().next().is_some_and(crate::pyc::is_lower)
                    && next_line_below(src_a, src_b)
            }
            _ => false,
        };
        if !joins {
            run_in_heading(a, &mut b, p);
            out.push(b);
            continue;
        }
        if let Block::Text { text: tb, lines: nb, src: sb, .. } = b
            && let Block::Text { text, lines, src, .. } = a
        {
            let keep = rstrip(text).len();
            text.truncate(keep);
            crate::prose::append_prose_line(text, strip(&tb), p);
            *lines += nb;
            src.extend(sb);
        }
    }
    *blocks = out;
}

/// A bold run-in heading broken at a hyphen (`How this publication is ar-`) whose last word
/// goes on in bold at the start of the paragraph below (`ranged. Pub. 17 ...`): those bold
/// words move into the heading, the paragraph keeps the rest.
fn run_in_heading(a: &mut Block, b: &mut Block, p: &Params) {
    let k = match (&*a, &*b) {
        (
            Block::Text { text: ta, heading, caption: false, src: src_a, .. },
            Block::Text { text: tb, heading: 0, caption: false, list: false, src: src_b, .. },
        ) if *heading != 0
            && crate::prose::ends_hyphenated_letter(rstrip(ta))
            && strip(tb).chars().next().is_some_and(crate::pyc::is_lower)
            && src_a.last().is_some_and(|l| l.words.iter().all(|w| w.bold))
            && next_line_below(src_a, src_b) =>
        {
            let fb = &src_b[0];
            let k = fb.words.iter().take_while(|w| w.bold).count();
            // the bold words, as the line's text has them, open the paragraph's text
            let head = Line::new(fb.words[..k].to_vec(), fb.block, fb.flow);
            (k > 0 && k < fb.words.len() && strip(tb).starts_with(strip(head.text()))).then_some(k)
        }
        _ => None,
    };
    let Some(k) = k else { return };
    let Block::Text { text: tb, src: src_b, .. } = b else { return };
    let fb = src_b[0].clone();
    let moved = Line::new(fb.words[..k].to_vec(), fb.block, fb.flow);
    let fragment = strip(moved.text()).to_string();
    let Some(rest) = strip(tb).strip_prefix(&*fragment).map(|r| r.trim_start().to_string()) else { return };
    *tb = rest;
    src_b[0] = Rc::new(Line::new(fb.words[k..].to_vec(), fb.block, fb.flow));
    if let Block::Text { text, src, .. } = a {
        let keep = rstrip(text).len();
        text.truncate(keep);
        crate::prose::append_prose_line(text, &fragment, p);
        src.push(Rc::new(moved));
    }
}

/// A line that runs across columns (lines of several columns read as one): a gap of more
/// than one and a half sizes between two of its words, or a word ending in a hyphen inside it
/// before a lowercase word (a break of one column's line followed by the next column's text).
fn spans_columns(l: &Line) -> bool {
    let size = pmax(l.size(), 1.0);
    l.words.windows(2).any(|w| {
        w[1].x0 - w[0].x1 > 1.5 * size
            || (crate::prose::ends_hyphenated_letter(&w[0].text)
                && w[1].text.chars().next().is_some_and(crate::pyc::is_lower))
    })
}

/// The first line of `b` is the next line of `a`'s column: just below `a`'s last line (within
/// two and a half lines), starting at `a`'s left edge (an indent of up to three sizes), under it.
fn next_line_below(a: &[Rc<Line>], b: &[Rc<Line>]) -> bool {
    let (Some(la), Some(fb)) = (a.last(), b.first()) else { return false };
    if la.rtl() || fb.rtl() {
        return false;
    }
    if spans_columns(la) || spans_columns(fb) {
        return false;
    }
    let size = pmax(la.size(), 1.0);
    // the column's left edge from the paragraph's last lines (a bounded look, however long it
    // has grown)
    let left = left_of(&a[a.len().saturating_sub(8)..]);
    fb.y0 > la.y0
        && fb.base() - la.base() <= 2.5 * size
        && fb.x0 >= left - size
        && fb.x0 <= left + 3.0 * size
        && fb.x0 < la.x1
}

/// Replace detected members with their table, keeping the untouched elements in input order
/// and the tables in detection order. There is no shared membership state to clear or reuse.
fn replace_members(
    mut elements: Vec<Placement>,
    tables: impl IntoIterator<Item = (Vec<usize>, Placement)>,
) -> Vec<Placement> {
    let mut members = HashSet::new();
    let mut placed = Vec::new();
    for (ids, table) in tables {
        members.extend(ids);
        placed.push(table);
    }
    if !placed.is_empty() {
        elements.retain(|e| e.line.is_none_or(|i| !members.contains(&i)));
        elements.extend(placed);
    }
    elements
}

/// Repeated labels under aligned ruled panels can share baselines without forming a grid.
/// Require both identical values across each row and a distinct nearby panel for each column.
fn repeats_panel_labels(grid: &Table, top: f64, ruled: &[Rc<PlacedTable>], budget: &mut Budget) -> Option<bool> {
    if grid.cols.len() < 2 || grid.cols.len() > ruled.len() {
        return Some(false);
    }
    let mut previous: Option<&PlacedTable> = None;
    let mut bottom: Option<f64> = None;
    for &(left, right) in &grid.cols {
        if !budget.spend(ruled.len()) {
            return None;
        }
        let center = (left + right) * 0.5;
        let panel =
            ruled.iter().filter(|t| t.x0 <= center && center <= t.x1 && t.y1 <= top).max_by(|a, b| fcmp(a.y1, b.y1));
        let Some(panel) = panel else { return Some(false) };
        if top - panel.y1 > panel.y1 - panel.y0
            || previous.is_some_and(|left| left.x1 > panel.x0)
            || bottom.is_some_and(|edge| (edge - panel.y1).abs() > 1.0)
        {
            return Some(false);
        }
        bottom.get_or_insert(panel.y1);
        previous = Some(panel);
    }
    for row in &grid.rows {
        if !budget.spend(row.iter().map(String::len).sum::<usize>().saturating_add(row.len())) {
            return None;
        }
        if !row.first().is_some_and(|first| !first.is_empty() && row.iter().all(|cell| cell == first)) {
            return Some(false);
        }
    }
    Some(!grid.rows.is_empty())
}

fn assign_region(
    page: &Page,
    mut region: Vec<Placement>,
    ruled: &[Rc<PlacedTable>],
    body: f64,
    p: &Params,
    budget: &mut Budget,
) -> Option<Vec<SeqItem>> {
    if p.tables {
        let ids: Vec<usize> = region.iter().filter_map(|e| e.line).collect();
        let bbox = |members: &[usize]| {
            let y0 = members.iter().map(|&i| page.lines[i].y0).fold(f64::INFINITY, pmin);
            let x0 = members.iter().map(|&i| page.lines[i].x0).fold(f64::INFINITY, pmin);
            let x1 = members.iter().map(|&i| page.lines[i].x1).fold(f64::NEG_INFINITY, pmax);
            let y1 = members.iter().map(|&i| page.lines[i].y1).fold(f64::NEG_INFINITY, pmax);
            (x0, y0, x1, y1)
        };
        let found = find_tables_within(page, &ids, p, body, budget)?;
        let mut tables = Vec::new();
        for (members, grid) in found {
            let (x0, y0, x1, y1) = bbox(&members);
            if repeats_panel_labels(&grid, y0, ruled, budget)? {
                continue;
            }
            let table = PlacedTable {
                table: Rc::new(grid),
                x0,
                x1,
                y0,
                y1,
                header: None,
                ruled: false,
                script_rows: None,
                quality: None,
            };
            // Gutter tables sort at x=0 on a tied top edge, while title tests use their
            // actual extent. These placements no longer participate in region splitting.
            let placement = Elem { line: None, table: Some(Placed::Table(Rc::new(table))), x0: 0.0, x1, y0, y1: y0 };
            tables.push((members, placement));
        }
        region = replace_members(region, tables);
    }
    // Python's stable ordering starts with ruled tables, then gutter tables, then lines.
    let (tables, lines): (Vec<_>, Vec<_>) = region.into_iter().partition(|e| e.table.is_some());
    let mut seq: Vec<_> = tables
        .into_iter()
        .chain(lines)
        .map(|e| {
            let item = match e.table {
                Some(Placed::Table(t)) => {
                    Seq::Table { table: t.table.clone(), x0: t.x0, x1: t.x1, y1: t.y1, ruled: t.ruled }
                }
                Some(Placed::Rendered(r)) => Seq::Rendered(r),
                None => Seq::Line(page.lines[e.line.expect("line placement")].clone()),
            };
            SeqItem { item, y0: e.y0, x0: e.x0 }
        })
        .collect();
    seq.sort_by(|a, b| fcmp(a.y0, b.y0).then(fcmp(a.x0, b.x0)));
    Some(seq)
}

/// A display can contain several formulas and an equation number. Ignore the
/// letters of the LaTeX itself when checking for words that could form a title.
fn display_only(mut text: &str) -> bool {
    while let Some(formula) = text.strip_prefix("$$") {
        let Some((tex, tail)) = formula.split_once("$$") else { return false };
        // The math reader can fold the words of a centred title into the
        // display itself. Keep its heading even if the words follow the math.
        if tex.contains(r"\text{") {
            return false;
        }
        text = tail.trim_start();
        if !text.starts_with("$$") {
            return crate::math::equation_label(text) || !crate::prose::has_letter(text);
        }
    }
    false
}

/// Resolve title ownership before emitting any blocks. Presentation uses the original
/// neighbouring paragraphs, including a title that the next table will own; absorbing a
/// title must not turn an earlier minor heading into a caption beside that table.
pub(crate) fn finish_region(items: Vec<FlowItem>, p: &Params) -> Vec<Block> {
    let mut out = Vec::with_capacity(items.len());
    let mut items = items.into_iter().peekable();
    let mut previous_table = false;
    while let Some(item) = items.next() {
        match item {
            FlowItem::Table(mut table) => {
                Rc::make_mut(&mut table.table).even_spans = p.even_header_spans;
                out.push(Block::Table(table));
                previous_table = true;
            }
            FlowItem::Rendered(parts) => {
                out.push(Block::Rendered(parts));
                previous_table = false;
            }
            FlowItem::Paragraph(it) => {
                // a title the columns do not split stays out of a sparse table: one cell
                // holding a whole line is not a header
                let titled = match items.peek_mut() {
                    Some(FlowItem::Table(tab)) if p.table_titles && table_title(&it, tab, p) => {
                        let split = split_header(&it.lines[0].words, &tab.table.cols);
                        (split.is_some() || !tab.table.sparse).then_some((tab, split))
                    }
                    _ => None,
                };
                if let Some((tab, split)) = titled {
                    let n = tab.table.rows[0].len();
                    tab.header = Some(split.unwrap_or_else(|| {
                        let mut header = vec![String::new(); n];
                        header[0] = it.text;
                        header
                    }));
                } else {
                    let near_table = previous_table || matches!(items.peek(), Some(FlowItem::Table(_)));
                    let minor = it.level != 0 && it.ratio < p.heading_ratio;
                    let body_follows = matches!(items.peek(), Some(FlowItem::Paragraph(n))
                        if n.level == 0 && (n.kind.is_some() || char_len(&n.text) as f64 >= p.minor_heading_body));
                    // a numbered section heading that opens body text after a table ends it: it is
                    // the next section's heading, not the table's caption
                    let section_after_table = p.section_headings_after_tables
                        && previous_table
                        && !matches!(items.peek(), Some(FlowItem::Table(_)))
                        && body_follows
                        && section_number(&it.text);
                    let caption = minor && p.captions && near_table && !section_after_table;
                    let mut heading = it.level;
                    if minor && !caption && !body_follows {
                        heading = 0;
                    }
                    // Decide after the neighbouring paragraphs have been classified:
                    // a large equation must not make a preceding label look like a heading.
                    if heading != 0 && p.display_math_paragraphs && display_only(&it.text) {
                        heading = 0;
                    }
                    let small = it.ratio <= p.aside_size;
                    let lines = it.lines.len();
                    let size = if heading != 0 && it.ratio >= p.heading_ratio {
                        median(it.lines.iter().map(|l| l.size()).collect())
                    } else {
                        0.0
                    };
                    out.push(Block::Text {
                        text: it.text,
                        heading,
                        list: it.kind.is_some(),
                        caption,
                        small,
                        lines,
                        size,
                        src: it.lines,
                    });
                }
                previous_table = false;
            }
        }
    }
    out
}

pub(crate) fn render_blocks(blocks: Vec<Block>, tables: TableFormat, math: bool, seal: &str) -> Vec<String> {
    let mut linked: Vec<Vec<(Rc<str>, Option<Rc<str>>)>> = blocks
        .iter()
        .map(|b| match b {
            Block::Text { src, .. } => crate::annots::linked_words(src),
            _ => Vec::new(),
        })
        .collect();
    crate::annots::unlink_split_links(&mut linked);
    let mut linked = linked.into_iter();
    blocks
        .into_iter()
        .flat_map(|block| -> Vec<String> {
            let words = linked.next().unwrap_or_default();
            let one = match block {
                Block::Rendered(parts) => return parts.to_vec(),
                Block::Table(mut t) => {
                    // the decorated cells are shown; the plain ones decide the table's shape, so
                    // script formatting cannot move a header or a column
                    let mut display = t.script_rows.take().filter(|d| {
                        d.len() == t.table.rows.len() && d.iter().zip(&t.table.rows).all(|(a, b)| a.len() == b.len())
                    });
                    if tables == TableFormat::Html && t.table.even_spans {
                        let table = Rc::make_mut(&mut t.table);
                        crate::tables::tighten_amounts(table, &mut t.header, &mut display);
                        crate::tables::tidy_amount_columns(table, &mut t.header, &mut display);
                        crate::tables::fold_label_wraps(table, t.header.is_some(), &mut display);
                        if t.header.is_none() {
                            crate::tables::merge_split_amount_columns(table, &mut display);
                        }
                        if t.header.is_none() {
                            crate::tables::infer_header_levels(table, &mut display);
                            crate::tables::stack_header(table, &mut display);
                        }
                    }
                    if let Some(rows) = display {
                        Rc::make_mut(&mut t.table).rows = rows;
                    }
                    render_table(t, tables, math)
                }
                Block::Text { text, caption, heading, list, .. } => {
                    // links last: every decision above was made on the plain text
                    let text = crate::annots::link_text(&text, &words, seal);
                    if caption {
                        format!("*{text}*")
                    } else if heading != 0 {
                        format!("{} {text}", "#".repeat(heading as usize))
                    } else if list {
                        format!("- {text}")
                    } else {
                        text
                    }
                }
            };
            vec![one]
        })
        .collect()
}

fn render_table(t: PlacedTable, tables: TableFormat, math: bool) -> String {
    match (tables, t.header) {
        (TableFormat::Html, header) => {
            if header.is_none() && !t.table.head.is_empty() && !t.table.rows.is_empty() {
                // the rules' own reading of the cells (header and body spans) when
                // they close every cell, else the multi-level header
                t.table
                    .spans
                    .clone()
                    .unwrap_or_else(|| crate::tables::head_html(&t.table.head, &t.table.rows[1..].to_vec()))
            } else if header.is_none() && t.table.header_row && t.table.rows.len() > 1 {
                grid_html(Some(&t.table.rows[0]), &t.table.rows[1..].to_vec())
            } else if header.is_none() {
                t.table.spans.clone().unwrap_or_else(|| grid_html(None, &t.table.rows))
            } else {
                grid_html(header.as_deref(), &t.table.rows)
            }
        }
        (TableFormat::Gfm, None) => grid_markdown_with(&t.table.rows, math),
        (TableFormat::Gfm, Some(header)) => {
            let mut rows = Vec::with_capacity(t.table.rows.len() + 1);
            rows.push(header);
            rows.extend(t.table.rows.iter().cloned());
            grid_markdown_with(&rows, math)
        }
    }
}

/// A header level read from one line: (first column, last column, text) per cell.
type HeadLevel = Vec<(usize, usize, String)>;

/// Text that can label columns: no value (a number with a decimal point or a thousands
/// separator, a currency sign, a number of five digits or more), no sentence.
fn header_label(t: &str) -> bool {
    let t = strip(t);
    if t.is_empty() || char_len(t) > 60 || t.contains('$') || t.contains('€') || t.contains('£') {
        return false;
    }
    for tok in t.split_whitespace() {
        let core = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let digits = core.chars().filter(char::is_ascii_digit).count();
        if digits == 0 {
            continue;
        }
        if core.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.')
            && (core.contains(',') || core.contains('.') || digits >= 5)
        {
            return false;
        }
    }
    true
}

/// Lines stacked right above a borderless table whose word groups each sit over its columns:
/// the levels of its header, top first. At most five lines, each inside the table's width,
/// reaching past its first (label) column, holding labels only (years and units, no values) and
/// no sentence; the last ends within `title_gap` font sizes of `top`.
fn header_block(lines: &[Rc<Line>], tab: &PlacedTable, top: f64, p: &Params) -> Option<Vec<HeadLevel>> {
    let t = &tab.table;
    let n = t.cols.len();
    if lines.is_empty()
        || lines.len() > 5
        || n < 2
        || (tab.ruled && !p.header_block_ruled)
        || t.rows.is_empty()
        || !t.head.is_empty()
        || t.spans.is_some()
        || !t.prose.is_empty()
        || t.rows.iter().any(|r| r.len() != n)
    {
        return None;
    }
    let last = lines.last()?;
    let size = pmax(last.size(), 1.0);
    if last.y1 > top + 1.0 || top - last.y1 > p.header_block_gap * size {
        return None;
    }
    let mut levels = Vec::with_capacity(lines.len());
    for l in lines {
        let size = pmax(l.size(), 1.0);
        if l.x0 < tab.x0 - 2.0 * size || l.x1 > tab.x1 + 2.0 * size {
            return None;
        }
        let text = strip(l.text());
        if text.ends_with('.') || text.ends_with(':') {
            return None;
        }
        // word groups: words closer than most column gutters
        let mut groups: Vec<Vec<&Word>> = Vec::new();
        for w in &l.words {
            match groups.last_mut() {
                Some(g) if w.x0 - g.last().map_or(w.x0, |v| v.x1) < 0.9 * size => g.push(w),
                _ => groups.push(vec![w]),
            }
        }
        let mut level: HeadLevel = Vec::new();
        for g in groups {
            let (x0, x1) = (g[0].x0, g[g.len() - 1].x1);
            let words: Vec<&str> = g.iter().map(|w| w.text.as_ref()).collect();
            let label = words.join(" ");
            if !header_label(&label) {
                return None;
            }
            let covered: Vec<usize> = (0..n)
                .filter(|&k| {
                    let m = (t.cols[k].0 + t.cols[k].1) / 2.0;
                    x0 - 1.0 <= m && m <= x1 + 1.0
                })
                .collect();
            let (a, b) = match (covered.first(), covered.last()) {
                (Some(&a), Some(&b)) => (a, b),
                _ => {
                    let mid = (x0 + x1) / 2.0;
                    let dist = |k: usize| {
                        if mid < t.cols[k].0 {
                            t.cols[k].0 - mid
                        } else if mid > t.cols[k].1 {
                            mid - t.cols[k].1
                        } else {
                            0.0
                        }
                    };
                    let k = (0..n).min_by(|&i, &j| fcmp(dist(i), dist(j)))?;
                    (k, k)
                }
            };
            match level.last_mut() {
                Some(prev) if a <= prev.1 => {
                    prev.1 = prev.1.max(b);
                    prev.2.push(' ');
                    prev.2.push_str(&label);
                }
                _ => level.push((a, b, label)),
            }
        }
        // a level labels value columns: a cell starting past the label column. Over a ruled
        // table, text over the label column with value columns left bare is its title line
        // (`Cash flow highlights  (in millions)`), not a header row
        let bare = (1..n).any(|k| !level.iter().any(|c| c.0 <= k && k <= c.1));
        if !level.iter().any(|c| c.0 >= 1) || tab.ruled && level[0].0 == 0 && bare {
            return None;
        }
        levels.push(level);
    }
    Some(levels)
}

/// Header lines read as paragraphs right above a borderless table (`December 31,` / `2007   2006`
/// / `(in millions)`, often a layout region of their own over the value columns): the table's
/// multi-level header ([`header_block`]), paragraph by paragraph upwards.
fn adopt_header_blocks(blocks: &mut Vec<Block>, p: &Params) {
    let mut i = 1;
    while i < blocks.len() {
        let Block::Table(tab) = &blocks[i] else {
            i += 1;
            continue;
        };
        let mut levels: Vec<HeadLevel> = Vec::new();
        let mut top = tab.y0;
        let mut first = i;
        while first > 0 {
            let Block::Text { src, list: false, .. } = &blocks[first - 1] else { break };
            let Some(upper) = header_block(src, tab, top, p) else { break };
            top = src.first().map_or(top, |l| l.y0);
            let mut joined = upper;
            joined.extend(levels);
            levels = joined;
            first -= 1;
        }
        if levels.is_empty() {
            i += 1;
            continue;
        }
        let Block::Table(mut tab) = blocks.remove(i) else { unreachable!() };
        adopt_header(&mut tab, levels);
        blocks.splice(first..i, [Block::Table(tab)]);
        i = first + 1;
    }
}

/// Put header `levels` on top of a table: its multi-level `head` (every column covered, an
/// empty cell where a level has no label), a header row the table already had as the last level,
/// and the compound row first in its rows.
fn adopt_header(tab: &mut PlacedTable, levels: Vec<HeadLevel>) {
    let mut table = (*tab.table).clone();
    let n = table.cols.len();
    let mut head: Vec<Vec<crate::tables::HeadCell>> = Vec::with_capacity(levels.len() + 1);
    let cells = |level: &HeadLevel| {
        let mut out = Vec::new();
        let mut k = 0;
        for (a, b, text) in level {
            while k < *a {
                out.push(crate::tables::HeadCell { text: String::new(), col: k, colspan: 1, rowspan: 1 });
                k += 1;
            }
            out.push(crate::tables::HeadCell { text: text.clone(), col: *a, colspan: b - a + 1, rowspan: 1 });
            k = b + 1;
        }
        while k < n {
            out.push(crate::tables::HeadCell { text: String::new(), col: k, colspan: 1, rowspan: 1 });
            k += 1;
        }
        out
    };
    for level in &levels {
        head.push(cells(level));
    }
    let mut rows = table.rows;
    if table.header_row || tab.header.is_some() {
        let first = tab.header.take().unwrap_or_else(|| rows.remove(0));
        head.push(
            first
                .into_iter()
                .enumerate()
                .map(|(k, text)| crate::tables::HeadCell { text, col: k, colspan: 1, rowspan: 1 })
                .collect(),
        );
    }
    let compound = crate::tables::compound_header(&head, n);
    rows.insert(0, compound);
    table.rows = rows;
    table.head = head;
    table.header_row = false;
    tab.table = Rc::new(table);
}

/// Header cells when a line's words fall into two or more of the table's columns.
fn split_header(words: &[Word], cols: &[(f64, f64)]) -> Option<Vec<String>> {
    if cols.len() < 2 {
        return None;
    }
    let mut cells: Vec<Vec<Word>> = vec![Vec::new(); cols.len()];
    for w in words {
        let mid = (w.x0 + w.x1) / 2.0;
        let k = cols.iter().position(|&(a, b)| a - 2.0 <= mid && mid <= b + 2.0)?;
        cells[k].push(w.clone());
    }
    if cells.iter().filter(|c| !c.is_empty()).count() < 2 {
        return None;
    }
    Some(
        cells
            .into_iter()
            .map(|ws| {
                if ws.is_empty() { String::new() } else { strip(crate::model::Line::new(ws, 0, 0).text()).to_string() }
            })
            .collect(),
    )
}

/// Text that starts with a multi-level section number (`4.6.3`, `2.1.`): digits with at least one
/// dot between digit groups, then a space.
fn section_number(text: &str) -> bool {
    let first = strip(text).split_whitespace().next().unwrap_or("");
    let core = first.strip_suffix('.').unwrap_or(first);
    let groups: Vec<&str> = core.split('.').collect();
    groups.len() >= 2
        && groups.iter().all(|g| !g.is_empty() && g.len() <= 3 && g.chars().all(|c| c.is_ascii_digit()))
        && strip(text).split_whitespace().nth(1).is_some()
}

fn table_title(it: &Paragraph, tab: &PlacedTable, p: &Params) -> bool {
    let grid = &tab.table.rows;
    if it.kind.is_some()
        || it.lines.len() != 1
        || it.ratio >= p.heading_ratio
        || grid.first().is_none_or(|r| r.len() < 2)
    {
        return false;
    }
    if char_len(&it.text) as f64 > p.title_max_chars
        || split_count(&it.text) as f64 > p.title_max_words
        || rstrip(&it.text).ends_with(SENT_END)
    {
        return false;
    }
    let l = &it.lines[0];
    if !(tab.x0 - 2.0 <= l.x0 && l.x0 <= tab.x1 && tab.y0 - l.y1 <= p.title_gap * pmax(l.size(), 1.0)) {
        return false;
    }
    grid[0].iter().any(|c| !strip(c).is_empty() && data_cell(strip(c)))
}

// Repeated years are ambiguous until the quarter sequence, year rollovers and
// independent body width agree. Read the printed labels in order, including
// adjacent quarters which the header gutters put in a single cell.
fn quarterly_header(a: &PlacedTable, b: &PlacedTable) -> Option<Table> {
    use crate::tables::{HeadCell, compound_header};
    let [title, years, periods] = a.table.rows.as_slice() else { return None };
    let n = b.table.cols.len();
    if !(8..=64).contains(&n) || title.len() > 64 || years.len() > 64 || periods.len() > 64 {
        return None;
    }
    let mut titles = title.iter().enumerate().filter(|(_, v)| !v.is_empty());
    let (idx, label) = titles.next()?;
    if titles.next().is_some() || label.len() > 128 {
        return None;
    }
    let quarters: Vec<_> = periods.iter().flat_map(|s| s.split_whitespace()).take(n + 1).collect();
    if quarters.len() < 5 || quarters.len() + 2 > n {
        return None;
    }
    let start = n - quarters.len();
    let mid = |(a, b): (f64, f64)| (a + b) / 2.;
    let left = mid(b.table.cols[start]);
    let right = mid(b.table.cols[n - 1]);
    let pitch = (right - left) / (quarters.len() - 1) as f64;
    if pitch <= 0.
        || (mid(*a.table.cols.get(idx)?) - (left + right) / 2.).abs() > pitch
        || b.table.cols[start..]
            .iter()
            .enumerate()
            .any(|(i, &c)| (mid(c) - left - i as f64 * pitch).abs() > 0.45 * pitch)
    {
        return None;
    }
    let mut labels = years.iter().flat_map(|s| s.split_whitespace());
    let stub = labels.next()?;
    if !stub.chars().all(char::is_alphabetic) || stub.len() > 32 {
        return None;
    }
    let mut head = vec![vec![], vec![], vec![]];
    let cell = |text: &str, col, colspan, rowspan| HeadCell { text: text.into(), col, colspan, rowspan };
    head[0].push(cell(stub, 0, 1, 3));
    head[0].push(cell("", 1, 1, 3));
    let mut year = || {
        let s = labels.next()?;
        (s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
    };
    let mut annual = None;
    for k in 2..start {
        let y = year()?;
        let value = y.parse::<u32>().ok()?;
        if annual.is_some_and(|prev| value != prev + 1) {
            return None;
        }
        annual = Some(value);
        head[0].push(cell(y, k, 1, 3));
    }
    head[0].push(cell(label, start, quarters.len(), 1));
    let mut last = None;
    let mut previous = None;
    for (i, &s) in quarters.iter().enumerate() {
        let q = match s {
            "Q1" => 1,
            "Q2" => 2,
            "Q3" => 3,
            "Q4" => 4,
            _ => return None,
        };
        if previous.is_some_and(|p| q != p % 4 + 1) {
            return None;
        }
        if i == 0 || q == 1 {
            let y = year()?;
            let value = y.parse::<u32>().ok()?;
            if last.is_some_and(|prev| value != prev + 1) {
                return None;
            }
            last = Some(value);
            head[1].push(cell(y, start + i, 0, 1));
        }
        head[1].last_mut()?.colspan += 1;
        head[2].push(cell(s, start + i, 1, 1));
        previous = Some(q);
    }
    if labels.next().is_some() {
        return None;
    }
    let mut rows = vec![compound_header(&head, n)];
    rows.extend(b.table.rows.iter().cloned());
    Some(Table { rows, head, cols: b.table.cols.clone(), header_row: true, ..Table::default() })
}

// A narrow side heading can wrap over several consecutive lines. Keep
// source lines for link resolution and stop at a style or spacing change.
fn join_wrapped_headings(blocks: &mut Vec<Block>, p: &Params) {
    fn line(block: &Block) -> Option<(u8, &Line)> {
        if let Block::Text { heading: level @ 1.., list: false, caption: false, src, size, .. } = block
            && *size > 0.
            && src.len() == 1
            && src[0].x1 - src[0].x0 < 12. * size
        {
            return Some((*level, &src[0]));
        }
        None
    }
    let compatible = |a: &Block, b: &Block| -> Option<bool> {
        let (ha, l) = line(a)?;
        let (hb, r) = line(b)?;
        let (w, v) = (l.words.last()?, r.words.first()?);
        Some(
            ha == hb
                && (w.text.ends_with(char::is_alphabetic) || w.text.ends_with(','))
                && v.text.starts_with(char::is_alphabetic)
                && w.bold == v.bold
                && w.italic == v.italic
                && w.color == v.color
                && (l.x0 - r.x0).abs() < 1.
                && (l.size() - r.size()).abs() < 0.1
                && (1.0..=1.3).contains(&((r.base() - l.base()) / l.size())),
        )
    };
    // Read up to six lines down the same margin. The other column may
    // interrupt each pair in baseline order. Leave those lines in order.
    let mut input = std::collections::VecDeque::from(std::mem::take(blocks));
    while let Some(mut first) = input.pop_front() {
        let mut positions = Vec::new();
        let mut prev = &first;
        let mut i = 0;
        let mut interrupted = false;
        while positions.len() < 5 {
            let Some(next) = input.get(i) else { break };
            if compatible(prev, next) != Some(true) {
                let Some(lower) = input.get(i + 1) else { break };
                if compatible(prev, lower) != Some(true) {
                    break;
                }
                let (Some((_, l)), Some((_, r))) = (line(prev), line(lower)) else { break };
                let Block::Text { src, list: false, .. } = next else { break };
                let [side] = src.as_slice() else { break };
                if side.x0 <= l.x1.max(r.x1) + l.size() || side.base() <= l.base() || side.base() >= r.base() {
                    break;
                }
                interrupted = true;
                i += 1;
            }
            positions.push(i);
            prev = &input[i];
            i += 1;
        }
        if (interrupted || positions.len() >= 2)
            && let Block::Text { text, lines, src, .. } = &mut first
        {
            for (removed, pos) in positions.into_iter().enumerate() {
                if let Some(Block::Text { src: more, .. }) = input.remove(pos - removed) {
                    src.extend(more);
                }
            }
            *lines = src.len();
            *text = crate::prose::join_lines(src, p);
        }
        blocks.push(first);
    }
}

// In a numbered period grid, the description may extend into the first
// measure or wrap above the values. Require all remaining measures to be
// numeric before moving any words back into the description.
fn quarterly_labels(rows: &mut Vec<Vec<String>>) {
    let number = |s: &str| s.parse::<f64>().is_ok_and(f64::is_finite);
    let words = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphabetic() || c == ' ');
    let mut output: Vec<Vec<String>> = Vec::with_capacity(rows.len());
    for mut row in std::mem::take(rows) {
        if row.len() >= 8 && row[3..].iter().all(|s| number(s)) {
            if row[0].is_empty()
                && words(&row[1])
                && number(&row[2])
                && let Some(prev) = output.last()
                && prev.len() == row.len()
                && prev[0].parse::<u32>().is_ok()
                && prev[1].ends_with(" and")
                && words(&prev[2])
                && prev[2].starts_with(char::is_lowercase)
                && prev[3..].iter().all(String::is_empty)
            {
                let prev = output.pop().unwrap();
                row[0].clone_from(&prev[0]);
                row[1] = format!("{} {} {}", prev[1], prev[2], row[1]);
            } else if row[0].parse::<u32>().is_ok()
                && row[1].ends_with(" and")
                && let Some((prefix, value)) = row[2].rsplit_once(' ')
                && words(prefix)
                && prefix.starts_with(char::is_lowercase)
                && number(value)
            {
                let label = format!("{} {}", row[1], prefix);
                row[2] = value.to_string();
                row[1] = label;
            }
        }
        output.push(row);
    }
    *rows = output;
}

// A row of dotted placeholders can interrupt an otherwise continuous
// quarterly grid. Require a matching placeholder for every measure and
// consecutive line numbers on both sides.
fn quarterly_continuation(blocks: &[Block], body: f64) -> Option<Vec<String>> {
    let [Block::Table(a), Block::Text { text, lines: 1, .. }, Block::Table(b)] = blocks else { return None };
    let n = a.table.cols.len();
    if a.table.head.len() != 3
        || !a.table.head[2].iter().all(|c| matches!(c.text.as_str(), "Q1" | "Q2" | "Q3" | "Q4"))
        || n < 8
        || !crate::tables::tracks_match(&a.table.cols, &b.table.cols)
        || !(-1.0..=3.5 * body.max(1.)).contains(&(b.y0 - a.y1))
        || b.header.is_some()
        || !b.table.head.is_empty()
        || b.ruled
        || text.len() > 4096
        || b.table.rows.iter().any(|r| r.len() != n)
    {
        return None;
    }
    let parts: Vec<_> = text.split_whitespace().collect();
    if parts.len() < n {
        return None;
    }
    let split = parts.len() - (n - 2);
    if !parts[split..].iter().all(|s| s.len() >= 3 && s.bytes().all(|b| b == b'.')) {
        return None;
    }
    let id = parts[0].parse::<u32>().ok()?;
    if a.table.rows.last()?.first()?.parse::<u32>().ok()?.checked_add(1)? != id
        || b.table.rows.first()?.first()?.parse::<u32>().ok()? != id.checked_add(1)?
    {
        return None;
    }
    let mut row = vec![parts[0].into(), parts[1..split].join(" ")];
    row.extend(parts[split..].iter().map(|v| v.to_string()));
    Some(row)
}

/// A header drawn between rules (a short ruled table whose first row holds no number,
/// [`Table::band_header`]) whose body was read from its gutters as a table of its own right
/// under the lower rule, at least twice as long: one table. Each header column goes to the body
/// column it overlaps most (in order, no two to one column, none over several); the header's
/// rows go on top of the body's, its first rows joined when the later ones are its stacked lines
/// (no digit, only columns the first fills).
fn join_band_headers(blocks: &mut Vec<Block>, body: f64) {
    let mut i = 0;
    while i + 1 < blocks.len() {
        let joined = match (&blocks[i], &blocks[i + 1]) {
            (Block::Table(a), Block::Table(b)) => band_header_join(a, b, body),
            _ => None,
        };
        if let Some(t) = joined {
            blocks.splice(i..i + 2, [Block::Table(t)]);
            if i + 3 <= blocks.len()
                && let Some(row) = quarterly_continuation(&blocks[i..i + 3], body)
            {
                let Block::Table(next) = blocks.remove(i + 2) else { unreachable!() };
                blocks.remove(i + 1);
                let Block::Table(first) = &mut blocks[i] else { unreachable!() };
                let grid = Rc::make_mut(&mut first.table);
                grid.rows.push(row);
                grid.rows.extend(next.table.rows.iter().cloned());
                first.y1 = next.y1;
            }
            if let Block::Table(t) = &mut blocks[i]
                && t.table.head.len() == 3
            {
                quarterly_labels(&mut Rc::make_mut(&mut t.table).rows);
            }
        }
        i += 1;
    }
}

/// Whether a cell holds a value: a digit, or a lone dash standing for none.
fn value_cell(t: &str) -> bool {
    let t = strip(t);
    t.bytes().any(|b| b.is_ascii_digit()) || matches!(t, "-" | "\u{2014}" | "\u{2013}")
}

/// Join a table to the table right under it when both have the same columns and the lower one
/// starts with a data row: one table that a section label, a subtotal rule or a wider row gap
/// cut in pieces. Up to three short lines standing in the first column between them (section
/// labels) become rows of the joined table. A lower piece with its own header, columns that do
/// not line up, or anything else between the two leaves them apart.
fn join_table_fragments(blocks: &mut Vec<Block>, body: f64) {
    let body = body.max(1.0);
    let mut input = std::mem::take(blocks).into_iter();
    while let Some(mut block) = input.next() {
        if let Block::Table(a) = &mut block {
            // Validate the upper grid once. Each appended fragment has the same width.
            if a.table.rows.iter().all(|r| r.len() == a.table.cols.len()) {
                loop {
                    let remaining = input.as_slice();
                    let count = remaining.iter().take(3).take_while(|b| fragment_label(b, a, body)).count();
                    let Some(Block::Table(b)) = remaining.get(count) else { break };
                    if !fragments_fit(a, &remaining[..count], b, body) {
                        break;
                    }
                    let between: Vec<Block> = input.by_ref().take(count).collect();
                    let Some(Block::Table(b)) = input.next() else { unreachable!("checked above") };
                    let n = a.table.cols.len();
                    let labels: Vec<Vec<String>> = between.iter().map(|x| fragment_row(x, n)).collect();
                    if a.script_rows.is_some() || b.script_rows.is_some() {
                        let rows = a.script_rows.get_or_insert_with(|| a.table.rows.clone());
                        rows.extend(labels.iter().cloned());
                        rows.extend(b.script_rows.clone().unwrap_or_else(|| b.table.rows.clone()));
                    }
                    let table = Rc::make_mut(&mut a.table);
                    table.rows.extend(labels);
                    table.rows.extend(b.table.rows.iter().cloned());
                    for k in 0..n {
                        table.cols[k] =
                            (table.cols[k].0.min(b.table.cols[k].0), table.cols[k].1.max(b.table.cols[k].1));
                    }
                    table.band_header = false;
                    a.x0 = a.x0.min(b.x0);
                    a.x1 = a.x1.max(b.x1);
                    a.y1 = b.y1;
                }
            }
        }
        blocks.push(block);
    }
}

/// A short text block in the first column right under table `a`: a section label inside a table.
fn fragment_label(block: &Block, a: &PlacedTable, body: f64) -> bool {
    let Block::Text { text, list: false, lines, size, src, .. } = block else { return false };
    let Some(second) = a.table.cols.get(1) else { return false };
    // a heading in larger type or a link under a table belongs to what follows it, and a line
    // running on past the first column is text of the page, not a label of that column. (A bold
    // line of the body's size, `EQUITY`, is what a statement's section label looks like.)
    *size == 0.0
        && !crate::tables::caption_line(text)
        && *lines <= 2
        && !src.is_empty()
        && char_len(text) <= 120
        && src.iter().all(|l| l.x0 >= a.x0 - 2.0 * body && l.x1 <= second.0 + body && l.y0 >= a.y1 - body)
        && crate::annots::linked_words(src).iter().all(|w| w.1.is_none())
}

fn fragments_fit(a: &PlacedTable, between: &[Block], b: &PlacedTable, body: f64) -> bool {
    let (ta, tb) = (&a.table, &b.table);
    let n = ta.cols.len();
    if n < 3
        || tb.cols.len() != n
        || a.header.is_some()
        || b.header.is_some()
        || !tb.head.is_empty()
        || tb.header_row
        || ta.spans.is_some()
        || tb.spans.is_some()
        || !ta.prose.is_empty()
        || !tb.prose.is_empty()
        || ta.rows.is_empty()
        || tb.rows.is_empty()
        || tb.rows.iter().any(|r| r.len() != n)
    {
        return false;
    }
    let gap = b.y0 - a.y1;
    if !(-1.0..=(3.0 + 1.6 * between.len() as f64) * body).contains(&gap) {
        return false;
    }
    // the labels between stand above the lower piece
    if between.iter().any(|x| match x {
        Block::Text { src, .. } => src.iter().any(|l| l.y1 > b.y0 + body),
        _ => true,
    }) {
        return false;
    }
    // every value column over its own column of the other piece, and over no other
    let overlap = |x: (f64, f64), y: (f64, f64)| (x.1.min(y.1) - x.0.max(y.0)).max(0.0);
    for k in 1..n {
        let (x, y) = (ta.cols[k], tb.cols[k]);
        let narrow = (x.1 - x.0).min(y.1 - y.0).max(1.0);
        if overlap(x, y) < 0.5 * narrow {
            return false;
        }
        if (k + 1 < n && overlap(x, tb.cols[k + 1]) > 1.0) || overlap(x, tb.cols[k - 1]) > 1.0 && k > 1 {
            return false;
        }
    }
    // the lower piece starts with data, and the upper one has data or is the header alone
    if !tb.rows[0].iter().skip(1).any(|c| value_cell(c)) {
        return false;
    }
    true
}

/// A section label between two pieces of a table as a row of `n` cells.
fn fragment_row(block: &Block, n: usize) -> Vec<String> {
    let mut row = vec![String::new(); n];
    if let Block::Text { text, .. } = block {
        row[0] = text.clone();
    }
    row
}

fn band_header_join(a: &PlacedTable, b: &PlacedTable, body: f64) -> Option<PlacedTable> {
    let (ha, tb) = (&a.table, &b.table);
    if !ha.band_header
        || a.header.is_some()
        || b.header.is_some()
        || !tb.head.is_empty()
        || tb.band_header
        || !a.ruled
        || b.ruled
        || ha.rows.is_empty()
        || tb.rows.len() < 3
        || tb.rows.len() < 2 * ha.rows.len()
        || ha.cols.len() < 2
        || ha.rows.iter().any(|r| r.len() != ha.cols.len())
        || tb.rows.iter().any(|r| r.len() != tb.cols.len())
    {
        return None;
    }
    // right under the header's lower rule, across the same width
    let gap = b.y0 - a.y1;
    if !(-1.0..=2.5 * body.max(1.0)).contains(&gap) || b.x0 > a.x1 || a.x0 > b.x1 {
        return None;
    }
    if !ha.head.is_empty() {
        if !crate::tables::tracks_match(&ha.cols, &tb.cols) {
            return None;
        }
        let mut table = ha.as_ref().clone();
        table.cols = tb.cols.clone();
        table.band_header = false;
        table.rows.extend(tb.rows.iter().cloned());
        return Some(PlacedTable {
            table: Rc::new(table),
            x0: a.x0.min(b.x0),
            x1: a.x1.max(b.x1),
            y0: a.y0,
            y1: b.y1,
            header: None,
            ruled: false,
            script_rows: None,
            quality: None,
        });
    }
    if let Some(table) = quarterly_header(a, b) {
        return Some(PlacedTable {
            table: Rc::new(table),
            x0: a.x0.min(b.x0),
            x1: a.x1.max(b.x1),
            y0: a.y0,
            y1: b.y1,
            header: None,
            ruled: false,
            script_rows: None,
            quality: None,
        });
    }
    if ha.cols.len() > tb.cols.len() || 4 * ha.cols.len() < 3 * tb.cols.len() {
        return None;
    }
    // past its first row, a header holds the stacked lines of its labels (no digit, filling
    // fewer columns than the first row and only ones it fills) or rows of column numbers (every
    // cell short, with a digit): a small table of its own (`Ann | Chair`) is not a header
    let fills = |r: &Vec<String>| r.iter().map(|c| !c.is_empty()).collect::<Vec<bool>>();
    let first = fills(&ha.rows[0]);
    // one more row of labels may follow (the lower level of a two-level header: `Plan` over
    // `Revenue | Capital | Total`), but not two
    let mut labels = 0;
    let headerlike = ha.rows[1..].iter().all(|r| {
        let f = fills(r);
        let digits = r.iter().any(|c| c.bytes().any(|b| b.is_ascii_digit()));
        let stacked = !digits
            && f.iter().zip(&first).all(|(&x, &y)| !x || y)
            && f.iter().filter(|&&x| x).count() < first.iter().filter(|&&x| x).count();
        let numbers = r
            .iter()
            .filter(|c| !c.is_empty())
            .all(|c| c.chars().count() <= 16 && c.bytes().any(|b| b.is_ascii_digit()))
            && f.iter().filter(|&&x| x).count() * 2 >= f.len();
        let label_row = !digits && !stacked && !numbers;
        labels += usize::from(label_row);
        stacked || numbers || (label_row && labels == 1)
    });
    if !headerlike {
        return None;
    }
    let mut map: Vec<usize> = Vec::with_capacity(ha.cols.len());
    for &(c0, c1) in &ha.cols {
        let (lo, hi) = (c0 - 2.0, c1 + 2.0);
        let overlaps: Vec<(usize, f64)> = tb
            .cols
            .iter()
            .enumerate()
            .map(|(k, &(d0, d1))| (k, d1.min(hi) - d0.max(lo)))
            .filter(|&(_, o)| o > 0.0)
            .collect();
        // a header column over several body columns (its cells spanning them) cannot be placed
        let wide = overlaps.iter().filter(|&&(k, o)| o > 0.5 * (tb.cols[k].1 - tb.cols[k].0).max(1.0)).count();
        if wide > 1 {
            return None;
        }
        let best = overlaps.into_iter().max_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal))?;
        if map.last().is_some_and(|&m| m >= best.0) {
            return None;
        }
        map.push(best.0);
    }
    let spread = |row: &Vec<String>| {
        let mut out = vec![String::new(); tb.cols.len()];
        for (cell, &k) in row.iter().zip(&map) {
            out[k].clone_from(cell);
        }
        out
    };
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(tb.rows.len() + ha.rows.len());
    // header rows without digits that fill only columns the first one fills are its stacked
    // lines (`Total` / `Internal` / `Debt`): they join it column by column
    let filled = |r: &Vec<String>| r.iter().map(|c| !c.is_empty()).collect::<Vec<bool>>();
    let first = filled(&ha.rows[0]);
    let stacked = ha
        .rows
        .iter()
        .take_while(|r| {
            !r.iter().any(|c| c.bytes().any(|b| b.is_ascii_digit()))
                && filled(r).iter().zip(&first).all(|(&f, &g)| !f || g)
        })
        .count();
    if stacked >= 2 {
        let mut header = vec![String::new(); tb.cols.len()];
        for row in &ha.rows[..stacked] {
            for (k, cell) in spread(row).into_iter().enumerate() {
                if !cell.is_empty() {
                    if !header[k].is_empty() {
                        header[k].push(' ');
                    }
                    header[k].push_str(&cell);
                }
            }
        }
        rows.push(header);
        rows.extend(ha.rows[stacked..].iter().map(spread));
    } else {
        rows.extend(ha.rows.iter().map(spread));
    }
    rows.extend(tb.rows.iter().cloned());
    let table = Table { rows, cols: tb.cols.clone(), sparse: tb.sparse, header_row: true, ..Table::default() };
    Some(PlacedTable {
        table: Rc::new(table),
        x0: a.x0.min(b.x0),
        x1: a.x1.max(b.x1),
        y0: a.y0,
        y1: b.y1,
        header: None,
        ruled: b.ruled,
        script_rows: None,
        quality: None,
    })
}

#[cfg(test)]
mod grouped_label_tests {
    use super::*;

    #[test]
    fn quarter_rollovers_define_partial_years() {
        let placed = |table| PlacedTable {
            table: Rc::new(table),
            x0: 0.,
            x1: 200.,
            y0: 0.,
            y1: 20.,
            header: None,
            ruled: false,
            script_rows: None,
            quality: None,
        };
        let body = placed(Table {
            cols: (0..10).map(|i| (20. * i as f64, 20. * i as f64 + 10.)).collect(),
            ..Table::default()
        });
        let header = |years: &str, periods: &str| {
            placed(Table {
                cols: vec![(120., 130.)],
                rows: vec![vec!["GPU shipments".into()], vec![years.into()], vec![periods.into()]],
                ..Table::default()
            })
        };
        let years = "Line 2024 2025 2025 2026";
        let periods = "Q3 Q4 Q1 Q2 Q3 Q4";
        let t = quarterly_header(&header(years, periods), &body).unwrap();
        assert_eq!(t.rows[0][3], "2025");
        assert_eq!(t.rows[0][4], "GPU shipments / 2025 / Q3");
        assert_eq!(t.rows[0][6], "GPU shipments / 2026 / Q1");
        assert_eq!(t.head[0][0].rowspan, 3);
        assert_eq!(t.head[1][0].colspan, 2);
        assert_eq!(t.head[1][1].colspan, 4);
        assert!(quarterly_header(&header(years, "Q3 Q4 Q1 Q3 Q3 Q4"), &body).is_none());
        assert!(quarterly_header(&header("Line 2024 2025 2025 2027", periods), &body).is_none());
        assert!(quarterly_header(&header(years, "Q3 Q4 Q1 Q2 Q3"), &body).is_none());
    }

    /// Two pieces of one three-column table, the lower one 14 points under the upper, and the
    /// line set between them: `size` is nonzero for a heading in larger type.
    fn pieces(label: &str, right: f64, size: f64, chain: usize) -> Vec<Block> {
        let piece = |i: usize| {
            let y0 = 100. + 40. * i as f64;
            Block::Table(PlacedTable {
                table: Rc::new(Table {
                    cols: vec![(40., 120.), (200., 240.), (280., 320.)],
                    rows: vec![vec![format!("GPU order {i}"), "1,200".into(), "900".into()]],
                    ..Table::default()
                }),
                x0: 40.,
                x1: 320.,
                y0,
                y1: y0 + 12.,
                header: None,
                ruled: false,
                script_rows: None,
                quality: None,
            })
        };
        let word = crate::model::Word {
            x0: 40.,
            y0: 116.,
            x1: right,
            y1: 126.,
            text: Rc::from(label),
            bold: false,
            italic: false,
            math_font: false,
            size: 10.,
            base: 126.,
            space: true,
            color: Rc::from("#000000"),
            rot: 0,
            invisible: false,
            shown: None,
            glyphs: Default::default(),
            link: None,
        };
        let text = Block::Text {
            text: label.into(),
            heading: 0,
            list: false,
            caption: false,
            small: false,
            lines: 1,
            size,
            src: vec![Rc::new(crate::model::Line::new(vec![word], 0, 0))],
        };
        let mut blocks = vec![piece(0), text];
        blocks.extend((1..=chain).map(piece));
        blocks
    }

    #[test]
    fn a_section_label_joins_two_pieces_and_a_heading_keeps_them_apart() {
        let mut blocks = pieces("Leather jackets", 110., 0., 1);
        join_table_fragments(&mut blocks, 10.);
        let [Block::Table(t)] = &blocks[..] else { panic!("one table, got {}", blocks.len()) };
        assert_eq!(t.table.rows.len(), 3);
        assert_eq!(t.table.rows[1], ["Leather jackets", "", ""]);
        assert_eq!((t.y0, t.y1), (100., 152.));
        // a heading in larger type, or a line running on past the first column, is the page's
        for (right, size) in [(110., 14.), (300., 0.)] {
            let mut blocks = pieces("Export controls", right, size, 1);
            join_table_fragments(&mut blocks, 10.);
            assert_eq!(blocks.len(), 3);
        }
    }

    #[test]
    fn a_long_chain_of_pieces_joins_into_one_table() {
        let mut blocks = pieces("Leather jackets", 110., 0., 400);
        join_table_fragments(&mut blocks, 10.);
        let [Block::Table(t)] = &blocks[..] else { panic!("one table, got {}", blocks.len()) };
        assert_eq!(t.table.rows.len(), 402);
        assert_eq!(t.table.rows[401][0], "GPU order 400");
    }

    #[test]
    fn period_labels_require_numeric_evidence() {
        let mut rows = [
            ["1", "Orders and", "bulk", "", "", "", "", ""],
            ["", "orders", "3", "4", "5", "6", "7", "8"],
            ["2", "Gloves and", "jackets 5", "4", "5", "6", "7", "8"],
            ["4", "Sales", "USD 100", "4", "5", "6", "7", "8"],
            ["5", "Revenue", "est 5", "4", "5", "6", "7", "8"],
            ["3", "Keep", "code 7", "unknown", "5", "6", "7", "8"],
        ]
        .map(|r| r.map(String::from).to_vec())
        .to_vec();
        quarterly_labels(&mut rows);
        assert_eq!(&rows[0][..3], ["1", "Orders and bulk orders", "3"]);
        assert_eq!(&rows[1][..3], ["2", "Gloves and jackets", "5"]);
        assert_eq!(rows[2][2], "USD 100");
        assert_eq!(rows[3][2], "est 5");
        assert_eq!(rows[4][2], "code 7");
    }

    #[test]
    fn dotted_continuation_requires_a_complete_numbered_row() {
        let table = |id: &str, quarterly: bool| {
            let mut t = Table { cols: vec![(0., 10.); 8], rows: vec![vec![id.to_owned(); 8]], ..Table::default() };
            if quarterly {
                t.head =
                    vec![vec![], vec![], vec![crate::tables::HeadCell { text: "Q1".into(), ..Default::default() }]];
            }
            Block::Table(PlacedTable {
                table: Rc::new(t),
                x0: 0.,
                x1: 100.,
                y0: 0.,
                y1: 20.,
                header: None,
                ruled: false,
                script_rows: None,
                quality: None,
            })
        };
        let row = |id: &str, n| Block::Text {
            text: format!("{id} GPU orders{}", " ...".repeat(n)),
            heading: 0,
            list: false,
            caption: false,
            small: false,
            lines: 1,
            size: 0.,
            src: vec![],
        };
        let parts = |id, n| {
            let mut b = table("16", false);
            if let Block::Table(ref mut placed) = b {
                placed.y0 = 32.;
            }
            [table("14", true), row(id, n), b]
        };
        let mut shifted = parts("15", 6);
        if let Block::Table(b) = &mut shifted[2] {
            Rc::make_mut(&mut b.table).cols[3] = (200., 210.);
        }
        assert!(quarterly_continuation(&shifted, 10.).is_none());
        let mut distant = parts("15", 6);
        if let Block::Table(b) = &mut distant[2] {
            b.y0 = 200.;
        }
        assert!(quarterly_continuation(&distant, 10.).is_none());
        assert_eq!(quarterly_continuation(&parts("15", 6), 10.).unwrap()[1], "GPU orders");
        assert!(quarterly_continuation(&parts("15", 5), 10.).is_none());
        assert!(quarterly_continuation(&parts("16", 6), 10.).is_none());
    }

    #[test]
    fn margin_label_stays_before_the_intervening_column() {
        let block = |x: i32, y: i32, s: &str| {
            let xml = format!(
                r#"<page width="612" height="792"><line><word xMin="{x}" xMax="{}" yMin="{y}" yMax="{}" fontSize="14" baseline="{}">{s}</word></line></page>"#,
                x + 90,
                y + 14,
                y + 11
            );
            Block::Text {
                text: s.into(),
                heading: 2,
                list: false,
                caption: false,
                small: false,
                lines: 1,
                size: 14.,
                src: crate::model::parse(&xml).remove(0).lines,
            }
        };
        for x in [40, 220] {
            let mut blocks =
                vec![block(40, 100, "Shipping"), block(x, 108, "Requirement"), block(40, 116, "manifests")];
            join_wrapped_headings(&mut blocks, &Params::default());
            if x == 40 {
                assert_eq!(blocks.len(), 3);
            } else {
                assert_eq!(blocks.len(), 2);
                assert!(matches!(&blocks[0],Block::Text{text,lines:2,..} if text=="Shipping manifests"));
                assert!(matches!(&blocks[1],Block::Text{text,..} if text=="Requirement"));
            }
        }
        let mut blocks =
            vec![block(40, 100, "Bulk"), block(40, 116, "GPU"), block(40, 132, "orders"), block(40, 170, "Shipping")];
        join_wrapped_headings(&mut blocks, &Params::default());
        assert_eq!(blocks.len(), 2);
        assert!(matches!(&blocks[0],Block::Text{text,lines:3,..} if text=="Bulk GPU orders"));
    }
}
