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
    // (the pieces of one table are joined again by `table_fragments`)
    p.table_fragments = false;
    let old = gfm("bookhead.xhtml", &p);
    assert_eq!(table(&old).iter().filter(|l| l.starts_with("| ---")).count(), 2, "two tables before:\n{old}");
}

#[test]
fn two_numbers_in_one_cell_are_split_and_citations_stay_with_names() {
    let md = gfm("scicols.xhtml", &Params::default());
    let t = table(&md);
    assert_eq!(
        t[0], "| Model | Test score / A | Test score / B | Training cost (ops) / A | Training cost (ops) / B |",
        "{md}"
    );
    assert!(t.contains(&"| Delta model [38] | 24.6 | 39.92 | 2.3·10¹⁹ | 14.2·10²⁰ |"), "{md}");
    assert!(t.contains(&"| Beta + Gamma Ensemble [39] |  | 40.4 |  | 8.0·10²⁰ |"), "{md}");
    // a value centred across both cost columns stays whole, in one of them
    assert!(t.contains(&"| Ours (base) | 27.3 | 38.1 |  | 3.3·10¹⁸ |"), "{md}");
    let mut p = Params::default();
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

#[test]
fn continuous_divider_preserves_group_labels() {
    // Row-by-row strokes, including a full divider between the parent and leaf bands.
    let mut xml = String::from("<doc><page width=\"612\" height=\"792\">");
    for y in [100, 120, 140, 160, 180] {
        xml.push_str(&format!(r##"<rule xMin="72" yMin="{y}" xMax="472" yMax="{}" color="#000000"/>"##, y + 1));
        if y == 180 {
            break;
        }
        for x in [72, 172, 272, 372, 472] {
            if y == 100 && (x == 172 || x == 372) {
                continue;
            }
            xml.push_str(&format!(
                r##"<rule xMin="{x}" yMin="{y}" xMax="{}" yMax="{}" color="#000000"/>"##,
                x + 1,
                y + 20
            ));
        }
    }
    for (y, cells) in [
        (100, vec![(135, "Bulk"), (178, "GPUs"), (345, "Jackets")]),
        (120, vec![(80, "Count"), (180, "Cost"), (280, "Count"), (380, "Cost")]),
        (140, vec![(80, "10"), (180, "50"), (280, "20"), (380, "80")]),
        (160, vec![(80, "12"), (180, "60"), (280, "22"), (380, "88")]),
    ] {
        for (x, text) in cells {
            xml.push_str(&format!(r##"<line xMin="{x}" yMin="{a}" xMax="{b}" yMax="{c}"><word xMin="{x}" yMin="{a}" xMax="{b}" yMax="{c}" fontSize="10" baseline="{c}" spaceAfter="1">{text}</word></line>"##,a=y+4,b=x+40,c=y+14));
        }
    }
    xml.push_str("</page></doc>");
    let render = |input: &str, tables| {
        to_markdown_report_with(input, &Params::default(), &Options { tables, ..Options::default() }).0.join("")
    };
    let md = render(&xml, TableFormat::Gfm);
    assert!(md.contains("| Bulk GPUs / Count | Bulk GPUs / Cost | Jackets / Count | Jackets / Cost |"), "{md}");
    assert_eq!(&table(&md)[2..], &["| 10 | 50 | 20 | 80 |", "| 12 | 60 | 22 | 88 |"]);
    let html = render(&xml, TableFormat::Html);
    assert!(html.contains(r#"<thead><tr><th colspan="2">Bulk GPUs</th><th colspan="2">Jackets</th></tr>"#), "{html}");
    let long = "X".repeat(129);
    let oversized = xml.replace("Jackets", &long);
    assert_eq!(render(&oversized, TableFormat::Gfm).matches(&long).count(), 1);
    let broken = xml.replace("xMin=\"172\" yMin=\"140\" xMax=\"173\"", "xMin=\"192\" yMin=\"140\" xMax=\"193\"");
    assert!(!render(&broken, TableFormat::Gfm).contains("Bulk GPUs / Count"));
    assert!(render(&broken, TableFormat::Gfm).contains("Bulk GPUs"));
    let truncated = xml.replace("<page ", "<page rulesTruncated=\"1\" ");
    assert!(!render(&truncated, TableFormat::Gfm).contains("Bulk GPUs / Count"));
    let separated = xml.replace("xMin=\"135\"", "xMin=\"80\"").replace("xMax=\"175\"", "xMax=\"120\"");
    assert!(!render(&separated, TableFormat::Gfm).contains("Bulk GPUs / Count"));
}

#[test]
fn horizontal_rules_group_repeated_leaf_labels() {
    // A narrow header above a long unruled body. Small changes to the body
    // size can make layout discover the header and body separately.
    let mut xml = String::from(r#"<page width="612" height="792">"#);
    for y in [100, 118, 136, 413] {
        xml += &format!(r##"<rule xMin="40" yMin="{y}" xMax="390" yMax="{}" color="#000000"/>"##, y as f64 + 0.5);
    }
    let mut word = |x: i32, y: i32, width: i32, text: &str| {
        xml += &format!(
            r#"<line><word xMin="{x}" yMin="{}" xMax="{}" yMax="{}" baseline="{y}" fontSize="9" fontName="Arial">{text}</word></line>"#,
            y - 7,
            x + width,
            y + 2
        );
    };
    for (x, w, s) in [(70, 40, "Ordering"), (185, 27, "Metric"), (215, 14, "mm"), (295, 35, "Imperial"), (333, 9, "in")]
    {
        word(x, 112, w, s);
    }
    for (x, w, s) in [
        (46, 18, "Part"),
        (67, 30, "number"),
        (111, 12, "Oil"),
        (131, 7, "C"),
        (165, 6, "A"),
        (200, 6, "B"),
        (235, 6, "C"),
        (275, 6, "A"),
        (320, 6, "B"),
        (365, 6, "C"),
    ] {
        word(x, 130, w, s);
    }
    word(126, 127, 4, "◦");
    for k in 0..21 {
        for (x, w, s) in [
            (46, 50, "GPU-X"),
            (125, 13, "20"),
            (160, 11, "35"),
            (195, 11, "55"),
            (230, 11, "30"),
            (270, 11, "12"),
            (315, 11, "32"),
            (360, 11, "11"),
        ] {
            word(x, 148 + k * 13, w, s);
        }
    }
    xml += "</page>";
    let render = |s: &str, fmt| {
        to_markdown_report_with(s, &Params::default(), &Options { tables: fmt, ..Options::default() }).0.join("")
    };
    let md = render(&xml, TableFormat::Gfm);
    assert!(md.contains("| Ordering / Part number | Ordering / Oil °C | Metric mm / A | Metric mm / B | Metric mm / C | Imperial in / A | Imperial in / B | Imperial in / C |"),"{md}");
    assert_eq!(table(&md).len(), 23);
    let html = render(&xml, TableFormat::Html);
    assert_eq!(html.matches("<table>").count(), 1);
    assert!(
        html.contains(r#"<th colspan="2">Ordering</th><th colspan="3">Metric mm</th><th colspan="3">Imperial in</th>"#),
        "{html}"
    );
    let truncated = xml.replacen("<page ", "<page rulesTruncated=\"1\" ", 1);
    assert!(!render(&truncated, TableFormat::Gfm).contains("Metric mm / A"));
    let shifted = xml.replace("xMin=\"200\"", "xMin=\"216\"").replacen("xMax=\"206\"", "xMax=\"222\"", 1);
    assert!(!render(&shifted, TableFormat::Gfm).contains("Metric mm / A"));
}
