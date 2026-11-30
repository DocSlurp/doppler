//! A ruled header can continue into a numeric body with column dividers but no row rules.
use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

fn rule(x0: usize, y0: usize, x1: usize, y1: usize) -> String {
    format!(r##"<rule xMin="{x0}" yMin="{y0}" xMax="{x1}" yMax="{y1}" color="#000000"/>"##)
}

fn row(y: usize, cells: [&str; 3]) -> String {
    [64, 180, 280].into_iter().zip(cells).map(|(x, text)| format!(
        r#"<block><line><word xMin="{x}" xMax="{}" yMin="{}" yMax="{y}" fontSize="10" baseline="{y}">{text}</word></line></block>"#,
        x + text.len() * 5, y - 8
    )).collect()
}

fn page(interrupt: bool) -> String {
    let mut s = String::from(r#"<page width="500" height="700">"#);
    for y in [90, 104, 120, 270] {
        s += &rule(60, y, 360, y);
    }
    for x in [160, 260] {
        s += &rule(x, 90, x, 120);
        for y in (120..270).step_by(15) {
            if !(interrupt && y == 150) {
                s += &rule(x, y, x, y + 15);
            }
        }
    }
    s += &row(101, ["Trial", "Group", "Group"]);
    s += &row(116, ["Name", "Start", "End"]);
    for i in 0..9 {
        s += &row(151 + 14 * i, ["Gauge", "23", "48"]);
    }
    s += &row(296, ["Outside", "77", "99"]);
    s + "</page>"
}

#[test]
fn recover_numeric_body_only_with_continuing_dividers() {
    for format in [TableFormat::Gfm, TableFormat::Html] {
        let opt = Options { tables: format, ..Options::default() };
        for interrupt in [true, false] {
            let md = to_markdown_report_with(&page(interrupt), &Params::default(), &opt).0.join("");
            let in_table = if format == TableFormat::Html {
                "<td>Gauge</td><td>23</td><td>48</td>"
            } else {
                "| Gauge | 23 | 48 |"
            };
            let header_and_body = if format == TableFormat::Html {
                "<td>End</td></tr>\n<tr><td>Gauge</td>"
            } else {
                "| End |\n| Gauge |"
            };
            assert_eq!(md.contains(header_and_body), !interrupt, "{md}");
            if !interrupt {
                assert_eq!(md.matches(in_table).count(), 9, "{md}");
                assert!(!md.contains("<td>Outside</td>") && !md.contains("| Outside |"), "{md}");
            }
        }
    }
}

#[test]
fn incomplete_evidence_and_prose_do_not_extend_the_header() {
    let original = page(false);
    let prose = original.replace(">23</word>", ">up</word>").replace(">48</word>", ">ok</word>");
    let truncated = original.replacen("<page ", "<page rulesTruncated=\"1\" ", 1);
    let crossed = original.replace("xMin=\"180\" xMax=\"190\"", "xMin=\"150\" xMax=\"190\"");
    assert_ne!(crossed, original);
    let html = Options { tables: TableFormat::Html, ..Options::default() };
    for sample in [&prose, &truncated, &crossed] {
        let md = to_markdown_report_with(sample, &Params::default(), &html).0.join("");
        assert!(!md.contains("<td>End</td></tr>\n<tr><td>Gauge</td>"), "{md}");
        assert_eq!(md.matches("Gauge").count(), 9, "{md}");
    }
}

fn word(x: usize, y: usize, text: &str) -> String {
    // a trailing "~" marks a word printed with no space after it
    let (text, space) = text.strip_suffix('~').map_or((text, 1), |t| (t, 0));
    format!(
        r#"<block><line><word xMin="{x}" xMax="{}" yMin="{}" yMax="{y}" fontSize="10" baseline="{y}" spaceAfter="{space}">{text}</word></line></block>"#,
        x + text.len() * 5,
        y - 8
    )
}

/// A ruled header band (`header_rules`) over three columns, dividers continuing down to a closing
/// rule at 280 with no row rules, then `body` words, each as (x, y, text).
fn ruled_page(header_rules: &[usize], words: &[(usize, usize, &str)]) -> String {
    let mut s = String::from(r#"<page width="500" height="700">"#);
    for &y in header_rules.iter().chain(&[280]) {
        s += &rule(60, y, 360, y);
    }
    for x in [160, 260] {
        s += &rule(x, 90, x, 280);
    }
    for &(x, y, text) in words {
        s += &word(x, y, text);
    }
    s + "</page>"
}

fn markdown(page: &str) -> String {
    to_markdown_report_with(page, &Params::default(), &Options::default()).0.join("")
}

fn body_rows(per_row: &[(&str, &str, &str)], from: usize) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for (i, row) in per_row.iter().enumerate() {
        let y = from + 14 * i;
        out.push((64, y, row.0.to_string()));
        out.push((164, y, row.1.to_string()));
        out.push((264, y, row.2.to_string()));
    }
    out
}

fn with_body(header_rules: &[usize], head: &[(usize, usize, &str)], body: &[(usize, usize, String)]) -> String {
    let mut all: Vec<(usize, usize, &str)> = head.to_vec();
    all.extend(body.iter().map(|(x, y, t)| (*x, *y, t.as_str())));
    ruled_page(header_rules, &all)
}

#[test]
fn whitespace_aligned_numbers_in_one_ruled_cell_stay_separate_cells() {
    // Four numbers per row sit between two dividers: the dividers are not the table's columns.
    let head = [(64, 101, "Item"), (164, 101, "Group"), (264, 101, "Total"), (64, 116, "Name")];
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    for i in 0..9 {
        let y = 151 + 14 * i;
        words.push((64, y, "Gauge".into()));
        for (k, x) in [164, 189, 214, 239].into_iter().enumerate() {
            words.push((x, y, format!("{}.{}", 2 + k, i)));
        }
        words.push((264, y, "9.5".into()));
    }
    let md = markdown(&with_body(&[90, 104, 120], &head, &words));
    assert!(md.contains("| 2.0 |") || md.contains("| Gauge | 2.0 |"), "{md}");
    assert!(!md.contains("2.0 3.0") && !md.contains("2.0 3.0 4.0"), "{md}");
    assert_eq!(md.matches("| 2.0 | 3.0 | 4.0 | 5.0 |").count(), 1, "{md}");
}

#[test]
fn wrapped_header_words_in_a_recovered_body_keep_their_space() {
    let head = [
        (64, 101, "Period"),
        (164, 101, "Group"),
        (264, 101, "Total"),
        (164, 113, "Seasonally~"),
        (214, 124, "adjusted"),
    ];
    let body = body_rows(&[("2014", "1.5", "7.0"); 9], 151);
    let md = markdown(&with_body(&[90, 104, 130], &head, &body));
    assert!(md.contains("Seasonally adjusted"), "{md}");
    assert!(!md.contains("Seasonallyadjusted"), "{md}");
    assert_eq!(md.matches("| 2014 | 1.5 | 7.0 |").count(), 9, "{md}");
}

#[test]
fn stacked_value_lines_in_a_header_band_stay_separate_rows() {
    // The second band holds the last header line and the first two body rows.
    let head = [
        (64, 101, "IF"),
        (164, 101, "AND"),
        (264, 101, "THEN"),
        (64, 116, "status"),
        (164, 116, "box"),
        (264, 116, "deduction"),
        (64, 130, "Single"),
        (164, 130, "1"),
        (264, 130, "17,750"),
        (164, 142, "2"),
        (264, 142, "19,750"),
    ];
    let body = body_rows(&[("Joint", "1", "33,100"); 9], 171);
    let md = markdown(&with_body(&[90, 104, 148], &head, &body));
    assert!(md.contains("| Single | 1 | 17,750 |"), "{md}");
    assert!(md.contains("| 2 | 19,750 |"), "{md}");
    assert!(!md.contains("17,750 19,750") && !md.contains("1 2 |"), "{md}");
}

#[test]
fn a_range_in_the_first_column_and_fractions_do_not_block_recovery() {
    let head = [(64, 101, "Over"), (164, 101, "Group"), (264, 101, "Total"), (64, 116, "Name")];
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    for i in 0..9 {
        let y = 151 + 14 * i;
        words.push((64, y, "58,000".into()));
        words.push((110, y, "59,000".into()));
        words.push((164, y, "35".into()));
        // a typeset fraction: the numerator and denominator touch the whole number
        words.push((264, y, "2".into()));
        words.push((269, y - 4, "1".into()));
        words.push((274, y, "2".into()));
    }
    let md = markdown(&with_body(&[90, 104, 120], &head, &words));
    assert_eq!(md.matches("| 58,000 59,000 | 35 |").count(), 9, "{md}");
}
