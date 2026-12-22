//! Assignment and reading order checked through the conversion interface. Expected output
//! and work counts were verified against the baseline Rust converter (Python v24 parity); work
//! counts now also include gutter-table runs (2 units per word), which Python does not charge.
//! Folding wrapped rows (`wrapped_rows`) charges its own work, so the work counts below are
//! pinned with it off; the output is the same either way. Every line laid out also charges 40
//! units and every word 4 (`layout::LINE_UNITS`, `WORD_UNITS`), and the ruled-table search
//! charges the lines, rules and rows it visits; Python charges neither.

use doppler_md::{Degraded, Params, to_markdown_report};

fn word(x0: f64, x1: f64, y: f64, text: &str, font: &str) -> String {
    format!(
        "<word xMin=\"{x0}\" xMax=\"{x1}\" yMin=\"{y}\" yMax=\"{}\" fontSize=\"10\" fontName=\"{font}\" baseline=\"{}\">{text}</word>",
        y + 10.0,
        y + 8.0
    )
}

fn line(words: &str) -> String {
    format!("<block><line>{words}</line></block>")
}

fn page(body: &str) -> String {
    format!("<page width=\"612\" height=\"792\">{body}</page>")
}

fn rule(x0: f64, x1: f64, y0: f64, y1: f64) -> String {
    format!("<rule xMin=\"{x0}\" xMax=\"{x1}\" yMin=\"{y0}\" yMax=\"{y1}\"/>")
}

#[test]
fn adjacent_ruled_tables_own_their_titles_without_changing_an_earlier_heading() {
    let mut body = line(&word(20.0, 100.0, 70.0, "Overview", "Serif-Bold"));
    for (top, title) in [(100.0, "First stock"), (180.0, "Second stock")] {
        body += &line(&word(20.0, 100.0, top - 14.0, title, "Serif"));
        for y in [top, top + 20.0, top + 40.0] {
            body += &rule(20.0, 220.0, y, y + 0.5);
        }
        body += &rule(120.0, 120.5, top, top + 40.0);
        for (i, (label, amount)) in [("Apples", "1.0"), ("Pears", "2.0")].into_iter().enumerate() {
            let y = top + 4.0 + 20.0 * i as f64;
            body += &line(&(word(25.0, 70.0, y, label, "Serif") + &word(125.0, 160.0, y, amount, "Serif")));
        }
    }
    let (md, report) = to_markdown_report(&page(&body), &Params::default());
    // Overview's original neighbour is the title paragraph. Absorbing that title must
    // neither italicize Overview as a caption nor duplicate either title in prose.
    assert_eq!(
        md,
        [concat!(
            "Overview\n\n| First stock |  |\n| --- | --- |\n| Apples | 1.0 |\n| Pears | 2.0 |\n\n",
            "| Second stock |  |\n| --- | --- |\n| Apples | 1.0 |\n| Pears | 2.0 |"
        )]
    );
    assert!(report.degraded.is_empty());
    // 5 region units, 7 lines and 11 words laid out (324), and the ruled-table search (148,
    // plus 16 for reading each rule group's bands once, and 32 for checking the gutter columns
    // of the tables with one inner rule against their words)
    // (and 36 for the amount reader: twice each region's lines and words)
    assert_eq!((report.doc_work, report.page_work_max), (626, 619));
}

#[test]
fn wrapped_cells_keep_their_continuation_once() {
    let mut body = line(&word(20.0, 70.0, 84.0, "Stock", "Serif"));
    for (y, label, amount) in [(100.0, "Apples", "1.0"), (120.0, "Pears", "2.0"), (140.0, "Plums", "3.0")] {
        body += &line(&(word(20.0, 60.0, y, label, "Serif") + &word(160.0, 190.0, y, amount, "Serif")));
        if y == 100.0 {
            body += &line(&word(160.0, 195.0, 112.0, "crates", "Serif"));
        }
    }
    let (md, _) = to_markdown_report(&page(&body), &Params::default());
    assert_eq!(md, ["Stock\n\n| Apples | 1.0 crates |\n| --- | --- |\n| Pears | 2.0 |\n| Plums | 3.0 |"]);
    let (unfolded, report) = to_markdown_report(&page(&body), &Params { wrapped_rows: false, ..Params::default() });
    assert_eq!(unfolded, md);
    assert!(report.degraded.is_empty());
    // gutter-table runs also charge their words twice (columns, then grid): 5 + 2 x 7, plus
    // 5 lines and 8 words laid out (232)
    // (and 26 for the amount reader: twice the region's lines and words)
    assert_eq!((report.doc_work, report.page_work_max), (282, 277));
}

fn overlapping_regions() -> String {
    let mut body = String::new();
    for (i, (label, amount)) in [("A", "10"), ("B", "20"), ("C", "30")].into_iter().enumerate() {
        let y = 100.0 + 14.0 * i as f64;
        body += &line(&(word(20.0, 40.0, y, label, "Serif") + &word(80.0, 100.0, y, amount, "Serif")));
        if i == 0 {
            body += &line(&word(100.5, 100.5, y, "shared", "Serif"));
        }
        body += &line(&word(101.0, 400.0, y, &format!("Right column sentence {i}."), "Serif"));
    }
    page(&body)
}

#[test]
fn narrow_gutter_membership_belongs_to_each_overlapping_region() {
    // The sub-two-point gutter intentionally puts the zero-width shared line in both
    // regions. It belongs to a table on the left and prose on the right (Python behavior).
    let p = Params { column_gutter: 0.05, table_align: 2.0, wrapped_rows: false, ..Params::default() };
    let on = Params { wrapped_rows: true, ..p.clone() };
    assert_eq!(to_markdown_report(&overlapping_regions(), &on).0, to_markdown_report(&overlapping_regions(), &p).0);
    let (md, report) = to_markdown_report(&overlapping_regions(), &p);
    assert_eq!(
        md,
        [concat!(
            "| A | 10 shared |\n| --- | --- |\n| B | 20 |\n| C | 30 |\n\n",
            "shared Right column sentence 0. Right column sentence 1. Right column sentence 2."
        )]
    );
    assert!(report.degraded.is_empty());
    // 39 layout units as in Python v24, plus 2 x 7 words for the gutter-table run, plus 7 lines
    // and 10 words laid out (320)
    // (and 34 for the amount reader: twice each region's lines and words)
    assert_eq!((report.doc_work, report.page_work_max), (414, 407));
}

#[test]
fn exhausted_layout_discards_all_partial_assignments() {
    let p = Params {
        column_gutter: 0.05,
        table_align: 2.0,
        max_page_work: 358.0,
        wrapped_rows: false,
        ..Params::default()
    };
    let (md, report) = to_markdown_report(&overlapping_regions(), &p);
    assert_eq!(
        md,
        ["A 10\nshared\nRight column sentence 0.\nB 20\nRight column sentence 1.\nC 30\nRight column sentence 2."]
    );
    assert_eq!(report.degraded, [(0, Degraded::PageWork)]);
    // (the amount reader's charge comes first now and the page stops sooner)
    assert_eq!((report.doc_work, report.page_work_max), (368, 361));
}

/// Two narrow text columns share a grid, but the right paragraph can start
/// below a separate heading while the left paragraph runs uninterrupted.
fn aligned_blocks(offset: usize, numeric: bool) -> String {
    let mut body = String::new();
    for (x, label, start) in [(40.0, "Left", 0), (230.0, "Right", offset)] {
        body += "<block>";
        for i in 0..16 {
            if i == start && start > 0 {
                body += "</block><block>";
            }
            let y = 80.0 + 12.0 * i as f64;
            let value = if numeric { "125" } else { "text" };
            let name = if i == 15 && label == "Left" { "Last" } else { label };
            body += &format!(
                "<line>{}{}</line>",
                word(x, x + 30.0, y, name, "Serif"),
                word(x + 33.0, x + 62.0, y, value, "Serif")
            );
        }
        body += "</block>";
    }
    let (md, report) = to_markdown_report(&page(&body), &Params::default());
    assert!(report.degraded.is_empty());
    md.join("\n")
}

#[test]
fn narrow_paragraphs_with_independent_starts_read_down_each_column() {
    let md = aligned_blocks(2, false);
    assert!(md.find("Last").unwrap() < md.find("Right").unwrap(), "{md}");
    assert_eq!(md.matches("Right").count(), 16);
    assert_eq!(md.matches("Left").count(), 15);
}

#[test]
fn aligned_cells_and_numeric_columns_still_read_by_row() {
    for md in [aligned_blocks(0, false), aligned_blocks(2, true)] {
        assert!(md.find("Right").unwrap() < md.find("Last").unwrap(), "{md}");
    }
}

/// Labels beside their values: a heading row sits in the label column only, so the two
/// sides start their blocks at different heights, yet every label still belongs to the
/// value on its baseline. Nothing wraps, and the value column is not a multiple of the
/// label column.
#[test]
fn labels_beside_values_with_a_one_sided_heading_still_read_by_row() {
    let mut body = String::new();
    for (x, width, label, start) in [(40.0, 62.0, "Label", 0), (130.0, 120.0, "Value", 2)] {
        body += "<block>";
        for i in 0..16 {
            if i == start && start > 0 {
                body += "</block><block>";
            }
            let y = 80.0 + 12.0 * i as f64;
            let name = if i == 15 && label == "Label" { "Last" } else { label };
            body += &format!(
                "<line>{}{}</line>",
                word(x, x + 30.0, y, name, "Serif"),
                word(x + 33.0, x + width, y, "Text", "Serif")
            );
        }
        body += "</block>";
    }
    let (md, report) = to_markdown_report(&page(&body), &Params::default());
    assert!(report.degraded.is_empty());
    let md = md.join("\n");
    assert!(md.find("Value").unwrap() < md.find("Last").unwrap(), "{md}");
}
