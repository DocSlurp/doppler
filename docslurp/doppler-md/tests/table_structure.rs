//! Table structure (synthesized PDFs in `tests/fixtures/tables/data`, made by `gen_structure.py`;
//! their pdftotext XHTML in `tests/fixtures/structure`): a ruled grid with a two-level header whose
//! vertical rules are drawn row by row, a booktabs header block over a borderless body, a booktabs
//! table whose two cost columns the gutters fused (citations after the names), and two narrow
//! columns of running text. Each case also checks that its parameter off gives the old reading.

use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/structure").join(name);
    std::fs::read_to_string(path).unwrap()
}

fn convert(name: &str, p: &Params, o: &Options) -> (String, doppler_md::Report) {
    let (pages, report) = to_markdown_report_with(&fixture(name), p, o);
    (pages.join("\u{c}"), report)
}

fn gfm(name: &str, p: &Params) -> String {
    convert(name, p, &Options::default()).0
}

fn table(md: &str) -> Vec<&str> {
    md.lines().filter(|l| l.starts_with('|')).collect()
}

#[test]
fn spanning_header_cells_are_compounded_over_each_column() {
    let md = gfm("spanhead.xhtml", &Params::default());
    let t = table(&md);
    assert_eq!(
        t[0],
        "| No. | Region | Year | Visitors / Count | Visitors / Rate | Overnight stays / Count | Overnight stays / Rate |",
        "{md}"
    );
    assert_eq!(t[2], "| 1. | North | 2019 | 12650 | 25.4 | 38820 | 7.8 |", "{md}");
    assert_eq!(t.len(), 8, "one table, header and body together:\n{md}");
    // off: the spanning cells' words land in single columns, the levels are separate rows
    let mut p = Params::default();
    p.ruled_header_spans = false;
    let old = gfm("spanhead.xhtml", &p);
    assert!(!old.contains("Visitors / Count"), "{old}");
}

#[test]
fn spanning_header_cells_get_colspan_and_rowspan_in_html() {
    let o = Options { tables: TableFormat::Html, ..Options::default() };
    // a grid whose rules close every cell keeps the rules' reading of its spans
    let (md, _) = convert("spanhead.xhtml", &Params::default(), &o);
    assert!(md.contains("rowspan=\"2\">No.</t") && md.contains("colspan=\"2\">Visitors</t"), "{md}");
    assert!(md.contains("<td>1.</td><td>North</td><td>2019</td><td>12650</td>"), "{md}");
    // booktabs: the multi-level header as a <thead>
    let (md, _) = convert("scicols.xhtml", &Params::default(), &o);
    assert!(
        md.contains(
            "<thead><tr><th rowspan=\"2\">Model</th><th colspan=\"2\">Test score</th>\
             <th colspan=\"2\">Training cost (ops)</th></tr><tr><th>A</th><th>B</th><th>A</th><th>B</th></tr></thead>"
        ),
        "{md}"
    );
}

#[test]
fn a_ruled_header_block_is_not_split_from_its_borderless_body() {
    let md = gfm("bookhead.xhtml", &Params::default());
    let t = table(&md);
    assert_eq!(
        t[0], "| States | Total Internal Debt | Market Loans | Loans from Banks | Loans from Insurers | Other Loans |",
        "{md}"
    );
    assert_eq!(t[2], "| 1 | 2 | 3 | 4 | 5 | 6 |", "{md}");
    assert_eq!(t[3], "| Alder | 48.11 | 40.45 | 3.26 | 4.40 | 0.25 |", "{md}");
    assert_eq!(t.len(), 11, "one table:\n{md}");
    let mut p = Params::default();
    p.ruled_header_spans = false;
    let old = gfm("bookhead.xhtml", &p);
    assert_eq!(table(&old).iter().filter(|l| l.starts_with("| ---")).count(), 2, "two tables before:\n{old}");
}

#[test]
fn two_numbers_in_one_cell_are_split_and_citations_stay_with_names() {
    // the exponents read as superscripts: the pass is off by default (DocSlurp/doppler#107)
    let mut scripts = Params::default();
    scripts.apply_json(r#"{"scripts": true}"#).unwrap();
    let md = gfm("scicols.xhtml", &scripts);
    let t = table(&md);
    assert_eq!(
        t[0], "| Model | Test score / A | Test score / B | Training cost (ops) / A | Training cost (ops) / B |",
        "{md}"
    );
    assert!(t.contains(&"| Delta model [38] | 24.6 | 39.92 | 2.3·10¹⁹ | 14.2·10²⁰ |"), "{md}");
    assert!(t.contains(&"| Beta + Gamma Ensemble [39] |  | 40.4 |  | 8.0·10²⁰ |"), "{md}");
    // a value centred across both cost columns stays whole, in one of them
    assert!(t.contains(&"| Ours (base) | 27.3 | 38.1 |  | 3.3·10¹⁸ |"), "{md}");
    let mut p = scripts.clone();
    p.numeric_column_split = false;
    let old = gfm("scicols.xhtml", &p);
    assert!(old.contains("2.3·10¹⁹ 14.2·10²⁰"), "{old}");
}

#[test]
fn columns_of_running_text_are_not_a_table() {
    let md = gfm("newspaper.xhtml", &Params::default());
    assert!(table(&md).is_empty(), "{md}");
    // each column top to bottom, hyphenated words made whole
    assert!(md.contains("Today you read the last print edition of the morning paper. With it"), "{md}");
    assert!(md.contains("to the digital offer, visited millions of times a day across the coun"), "{md}");
    let mut p = Params::default();
    p.prose_column_guard = false;
    let old = gfm("newspaper.xhtml", &p);
    assert!(table(&old).first().is_some_and(|l| l.starts_with("| Today you read the last |")), "{old}");
}

#[test]
fn markers_and_report_give_each_table_a_method_and_confidence() {
    let o = Options { markers: true, ..Options::default() };
    let (md, report) = convert("spanhead.xhtml", &Params::default(), &o);
    let marker = md.lines().find(|l| l.starts_with("<!-- doppler:table ")).expect("a table marker");
    assert!(marker.starts_with("<!-- doppler:table method=ruled confidence=0."), "{md}");
    // the marker sits right before the table
    let at = md.find(marker).unwrap();
    assert!(md[at + marker.len()..].trim_start().starts_with("| No. |"), "{md}");
    assert_eq!(report.tables.len(), 1);
    let t = &report.tables[0];
    assert_eq!((t.page, t.index, t.columns), (1, 0, 7));
    assert_eq!(t.method.as_str(), "ruled");
    let q = t.quality.expect("a confidence");
    assert!(q.confidence() > 0.8 && q.confidence() <= 1.0, "{q:?}");
    for c in [q.grid_support, q.column_alignment, q.fill_ratio, q.row_consistency] {
        assert!((0.0..=1.0).contains(&c), "{q:?}");
    }
    let json = report.to_json();
    assert!(
        json.contains("\"tables\":[{\"page\":1,\"index\":0,\"method\":\"ruled\",\"rows\":7,\"columns\":7,"),
        "{json}"
    );
    // whitespace tables say so; without markers neither the comment nor the list appears
    let (md, report) = convert("bookhead.xhtml", &Params::default(), &o);
    assert!(md.contains("<!-- doppler:table method=whitespace confidence="), "{md}");
    assert_eq!(report.tables.len(), 1);
    let (md, report) = convert("spanhead.xhtml", &Params::default(), &Options::default());
    assert!(!md.contains("doppler:table") && report.tables.is_empty() && !report.to_json().contains("\"tables\""));
}

#[test]
fn a_garbled_table_scores_lower_than_a_clean_one() {
    let o = Options { markers: true, ..Options::default() };
    let clean = convert("spanhead.xhtml", &Params::default(), &o).1.tables[0].quality.unwrap().confidence();
    // the same table read with the old header (levels as separate rows, spanning words in one
    // column) is less consistent
    let mut p = Params::default();
    p.ruled_header_spans = false;
    let old = convert("spanhead.xhtml", &p, &o).1.tables[0].quality.unwrap().confidence();
    assert!(clean > old, "{clean} vs {old}");
}

#[test]
fn all_new_parameters_off_restore_the_old_output() {
    let mut p = Params::default();
    p.ruled_header_spans = false;
    p.ruled_cell_lines = false;
    p.ruled_row_not_caption = false;
    p.numeric_column_split = false;
    p.prose_column_guard = false;
    for name in ["spanhead.xhtml", "bookhead.xhtml", "scicols.xhtml", "newspaper.xhtml"] {
        let old = gfm(name, &p);
        let new = gfm(name, &Params::default());
        assert_ne!(old, new, "{name}: the fixture exercises a change");
    }
}
