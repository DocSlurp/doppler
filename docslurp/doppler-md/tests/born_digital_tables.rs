//! Borderless financial tables in born-digital PDFs: column labels stacked above the body, `$`
//! signs set flush left in their cells, a single vertical rule down one column, and the
//! `--table-markers` confidence markers.

use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

fn word(x0: f64, y: f64, text: &str) -> String {
    format!(
        "<word xMin=\"{x0}\" xMax=\"{}\" yMin=\"{y}\" yMax=\"{}\" fontSize=\"8\" fontName=\"Serif\" baseline=\"{}\">{text}</word>",
        x0 + 4.5 * text.chars().count() as f64,
        y + 8.0,
        y + 6.5
    )
}

/// One line per (x, text) cell, as pdftotext writes far-apart words.
fn cells(y: f64, cells: &[(f64, &str)]) -> String {
    cells.iter().map(|(x, t)| format!("<block><line>{}</line></block>", word(*x, y, t))).collect()
}

/// Words of one line, a word space apart from `x`.
fn words(x: f64, y: f64, text: &str) -> String {
    let mut x = x;
    let mut out = String::new();
    for t in text.split(' ') {
        out += &word(x, y, t);
        x += 4.5 * t.chars().count() as f64 + 2.0;
    }
    format!("<block><line>{out}</line></block>")
}

fn page(body: &str) -> String {
    format!("<page width=\"612\" height=\"792\">{body}</page>")
}

fn rule(x0: f64, x1: f64, y0: f64, y1: f64) -> String {
    format!("<rule xMin=\"{x0}\" xMax=\"{x1}\" yMin=\"{y0}\" yMax=\"{y1}\"/>")
}

fn convert(xhtml: &str, p: &Params, o: Options) -> String {
    to_markdown_report_with(xhtml, p, &o).0.join("")
}

fn html() -> Options {
    Options { tables: TableFormat::Html, ..Options::default() }
}

const BODY: [(&str, &str, &str); 5] = [
    ("Opening balance", "310", "285"),
    ("Additions", "142", "96"),
    ("Transfers", "37", "64"),
    ("Write-offs", "9", "5"),
    ("Closing balance", "498", "450"),
];

/// `September 30,` over both amount columns, `2031` and `2030` over one each, `(in millions)`
/// over both, then a borderless body of a label column and two amount columns.
fn stacked_header_page() -> String {
    let mut body = words(338.0, 100.0, "September 30,");
    body += &cells(112.0, &[(330.0, "2031"), (377.0, "2030")]);
    body += &words(333.0, 124.0, "(in millions)");
    for (i, (label, a, b)) in BODY.iter().enumerate() {
        let y = 142.0 + 12.0 * i as f64;
        body += &words(72.0, y, label);
        body += &cells(y, &[(348.0 - 4.5 * a.len() as f64, a), (395.0 - 4.5 * b.len() as f64, b)]);
    }
    page(&body)
}

#[test]
fn stacked_column_labels_above_a_borderless_table_are_its_header() {
    let md = convert(&stacked_header_page(), &Params::default(), html());
    assert!(
        md.contains(concat!(
            "<thead><tr><th></th><th colspan=\"2\">September 30,</th></tr>",
            "<tr><th></th><th>2031</th><th>2030</th></tr>",
            "<tr><th></th><th colspan=\"2\">(in millions)</th></tr></thead>"
        )),
        "{md}"
    );
    assert!(md.contains("<tr><td>Opening balance</td><td>310</td><td>285</td></tr>"), "{md}");
    // the labels are not left above the table as prose
    assert!(!md.starts_with("September"), "{md}");
    // pipe tables get the compound header row
    let gfm = convert(&stacked_header_page(), &Params::default(), Options::default());
    assert!(
        gfm.contains("|  | September 30, / 2031 / (in millions) | September 30, / 2030 / (in millions) |"),
        "{gfm}"
    );
}

#[test]
fn header_block_is_off_with_its_parameter() {
    let mut p = Params::default();
    p.table_header_block = false;
    let md = convert(&stacked_header_page(), &p, html());
    assert!(!md.contains("<thead>"), "{md}");
    assert!(md.contains("September 30,"), "{md}");
}

#[test]
fn a_sentence_or_a_value_above_a_table_is_not_its_header() {
    // a sentence over the amount columns, and a line with an amount
    for top in ["Amounts are in millions.", "Total 1,234"] {
        let mut body = words(330.0, 112.0, top);
        for (i, (label, a, b)) in BODY.iter().enumerate() {
            let y = 130.0 + 12.0 * i as f64;
            body += &words(72.0, y, label);
            body += &cells(y, &[(348.0 - 4.5 * a.len() as f64, a), (428.0 - 4.5 * b.len() as f64, b)]);
        }
        let md = convert(&page(&body), &Params::default(), html());
        assert!(!md.contains("<thead>"), "{top}: {md}");
    }
}

/// A body whose `$` signs sit flush left in their cells, a gutter before the right-aligned
/// amount, with header words reaching over those narrow gutters; and one vertical rule down
/// the table between the third and fourth amount columns, under top, header and bottom rules.
fn currency_page(vertical: bool) -> String {
    let rights = [300.0, 366.0, 431.0, 495.0, 551.0];
    let signs = [243.0, 310.0, 377.0, 441.0, 506.0];
    let mut body = String::new();
    // each label ends a few points past its amounts' right edge, over the next `$`'s gutter
    body += &cells(
        115.0,
        &[(267.0, "Electric"), (355.5, "Gas"), (389.0, "Reportable"), (475.5, "Other"), (531.0, "Total")],
    );
    let rows: [(&str, [&str; 5], bool); 5] = [
        ("Total revenues", ["412", "263", "675", "—", "675"], true),
        ("Cost of supplies", ["—", "21", "21", "—", "21"], false),
        ("Operations", ["88", "47", "135", "6", "141"], false),
        ("Interest expense", ["29", "14", "43", "(2)", "41"], false),
        ("Net income", ["63", "9", "72", "(2)", "70"], true),
    ];
    for (i, (label, amounts, dollars)) in rows.iter().enumerate() {
        let y = 140.0 + 14.0 * i as f64;
        body += &words(57.0, y, label);
        for k in 0..5 {
            if *dollars {
                body += &cells(y, &[(signs[k], "$")]);
            }
            body += &cells(y, &[(rights[k] - 4.5 * amounts[k].chars().count() as f64, amounts[k])]);
        }
    }
    body += &rule(56.0, 555.0, 110.0, 110.5);
    body += &rule(56.0, 555.0, 126.0, 126.5);
    body += &rule(56.0, 555.0, 212.0, 212.5);
    if vertical {
        body += &rule(434.0, 434.5, 110.0, 212.0);
    }
    page(&body)
}

#[test]
fn currency_signs_join_their_amounts() {
    let md = convert(&currency_page(false), &Params::default(), html());
    assert!(
        md.contains("<td>Total revenues</td><td>$412</td><td>$263</td><td>$675</td><td>$—</td><td>$675</td>"),
        "{md}"
    );
    assert!(!md.contains("<td>$</td>"), "{md}");
    assert!(md.contains("<td>Interest expense</td><td>29</td><td>14</td><td>43</td><td>(2)</td><td>41</td>"), "{md}");
}

#[test]
fn one_vertical_rule_does_not_hide_the_gutter_columns() {
    let md = convert(&currency_page(true), &Params::default(), html());
    assert!(md.contains("<td>Interest expense</td><td>29</td><td>14</td><td>43</td><td>(2)</td><td>41</td>"), "{md}");
    // without the parameter the one rule makes two columns
    let mut p = Params::default();
    p.sparse_vertical_rules = false;
    let md = convert(&currency_page(true), &p, html());
    assert!(!md.contains("<td>Interest expense</td><td>29</td><td>14</td>"), "{md}");
}

#[test]
fn table_markers_mark_tables_only() {
    let o = Options { tables: TableFormat::Html, table_markers: true, ..Options::default() };
    let (pages, report) = to_markdown_report_with(&stacked_header_page(), &Params::default(), &o);
    let md = pages.join("");
    assert!(md.starts_with("<!-- doppler:table method=whitespace confidence=0."), "{md}");
    assert_eq!(md.matches("<!-- doppler:").count(), 1, "{md}");
    assert_eq!(report.tables.len(), 1);
    assert!(report.tables[0].quality.is_some());
    // off by default
    assert!(!convert(&stacked_header_page(), &Params::default(), html()).contains("<!--"));
}

#[test]
fn stacked_column_labels_above_a_horizontally_ruled_table_are_its_header() {
    // the same table between a top rule and a bottom rule (booktabs-style, no vertical rules)
    let xhtml = stacked_header_page()
        .replace("</page>", &(rule(70.0, 400.0, 138.0, 138.5) + &rule(70.0, 400.0, 202.0, 202.5) + "</page>"));
    let md = convert(&xhtml, &Params::default(), html());
    assert!(md.contains("<th>2031</th><th>2030</th>"), "{md}");
    let mut p = Params::default();
    p.header_block_ruled = false;
    let md = convert(&xhtml, &p, html());
    assert!(!md.contains("<th>2031</th>"), "{md}");
}

#[test]
fn a_title_line_above_a_ruled_table_is_not_its_header() {
    // `Cash flow highlights` over the label column and `(in millions)` over the last amount
    // column only, then the table between a top and a bottom rule
    let mut body = words(72.0, 124.0, "Cash flow highlights");
    body += &words(366.0, 124.0, "(in millions)");
    for (i, (label, a, b)) in BODY.iter().enumerate() {
        let y = 142.0 + 12.0 * i as f64;
        body += &words(72.0, y, label);
        body += &cells(y, &[(348.0 - 4.5 * a.len() as f64, a), (425.0 - 4.5 * b.len() as f64, b)]);
    }
    body += &rule(70.0, 430.0, 138.0, 138.5);
    body += &rule(70.0, 430.0, 202.0, 202.5);
    let md = convert(&page(&body), &Params::default(), html());
    assert!(!md.contains("<th>Cash flow highlights</th>"), "{md}");
    assert!(!md.contains("<td>Cash flow highlights</td>"), "{md}");
    assert!(md.contains("<tr><td>Opening balance</td><td>310</td><td>285</td></tr>"), "{md}");
}
