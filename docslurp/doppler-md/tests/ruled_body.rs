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

/// A word printed at another size (a footnote mark, a superscript), at the same baseline.
fn small_word(x: usize, y: usize, text: &str) -> String {
    format!(
        r#"<block><line><word xMin="{x}" xMax="{}" yMin="{}" yMax="{}" fontSize="6" baseline="{}" spaceAfter="1">{text}</word></line></block>"#,
        x + text.len() * 3,
        y - 10,
        y - 4,
        y - 4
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
    assert!(!md.contains("2.0 3.0") && !md.contains("2.0 3.0 4.0"), "{md}");
    for i in 0..9 {
        let row = format!("| 2.{i} | 3.{i} | 4.{i} | 5.{i} |");
        assert_eq!(md.matches(&row).count(), 1, "row {i}: {md}");
        assert!(!md.contains(&format!("2.{i} 3.{i}")), "row {i}: {md}");
    }
    // the same in HTML output
    let html = Options { tables: TableFormat::Html, ..Options::default() };
    let md = to_markdown_report_with(&with_body(&[90, 104, 120], &head, &words), &Params::default(), &html).0.join("");
    for i in 0..9 {
        assert!(md.contains(&format!("<td>2.{i}</td><td>3.{i}</td><td>4.{i}</td><td>5.{i}</td>")), "row {i}: {md}");
        assert!(!md.contains(&format!("2.{i} 3.{i}")), "row {i}: {md}");
    }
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

const HEAD: [(usize, usize, &str); 4] =
    [(64, 101, "Over"), (164, 101, "Group"), (264, 101, "Total"), (64, 116, "Name")];

/// Nine body rows whose first cell is `first` (words at the given x), then "35" and "7.0".
fn first_column(first: &[(usize, &str)]) -> Vec<(usize, usize, String)> {
    let mut words = Vec::new();
    for i in 0..9 {
        let y = 151 + 14 * i;
        for &(x, t) in first {
            words.push((x, y, t.to_string()));
        }
        words.push((164, y, "35".into()));
        words.push((264, y, "7.0".into()));
    }
    words
}

fn recovered(md: &str) -> bool {
    // the header's last line and the first body row share one table
    md.contains("| Name |")
        && !md.contains("| Name |\n\n")
        && md.contains("| --- |")
        && md.matches('\n').count() > 0
        && md.lines().skip_while(|l| !l.contains("Name")).nth(1).is_some_and(|l| l.starts_with('|'))
}

#[test]
fn a_dashed_range_in_the_first_column_and_fractions_do_not_block_recovery() {
    // `58,000 – 59,000` and `58,000 to 59,000`: one value, however the gaps fall
    for join in ["\u{2013}", "to", "-"] {
        // the dash sits within a space of both numbers
        let next = 97 + join.chars().count() * 5 + 3;
        let words = first_column(&[(64, "58,000"), (97, join), (next, "59,000")]);
        let md = markdown(&with_body(&[90, 104, 120], &HEAD, &words));
        assert_eq!(md.matches(&format!("| 58,000 {join} 59,000 | 35 | 7.0 |")).count(), 9, "{md}");
        assert!(recovered(&md), "{md}");
    }
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    for i in 0..9 {
        let y = 151 + 14 * i;
        words.push((64, y, "2020".into()));
        words.push((164, y, "35".into()));
        // a typeset fraction: the numerator and denominator touch the whole number
        words.push((264, y, "2".into()));
        words.push((269, y - 4, "1".into()));
        words.push((274, y, "2".into()));
    }
    let md = markdown(&with_body(&[90, 104, 120], &HEAD, &words));
    assert_eq!(md.matches("| 2020 | 35 |").count(), 9, "{md}");
}

#[test]
fn separately_spaced_numbers_in_the_first_column_decline_recovery() {
    // two years, or three numbers, with no dash or "to" between them: not one value
    for first in [vec![(64, "2019"), (110, "2020")], vec![(64, "58,000"), (100, "59,000"), (136, "60,000")]] {
        let words = first_column(&first);
        let md = markdown(&with_body(&[90, 104, 120], &HEAD, &words));
        for pair in ["2019 2020", "58,000 59,000", "59,000 60,000"] {
            assert!(!md.contains(pair), "{pair}: {md}");
        }
        assert!(!recovered(&md), "{md}");
        // no digits were lost on the way
        assert_eq!(md.matches("35").count(), 9, "{md}");
    }
}

fn ruled_frame() -> String {
    let mut s = String::from(r#"<page width="500" height="700">"#);
    for &y in &[90, 104, 120, 280] {
        s += &rule(60, y, 360, y);
    }
    for x in [160, 260] {
        s += &rule(x, 90, x, 280);
    }
    for &(x, y, t) in &HEAD {
        s += &word(x, y, t);
    }
    s
}

#[test]
fn footnote_marks_and_touching_pieces_stay_one_value() {
    // a value, then its footnote mark (smaller, raised, abutting: a superscript, or plain text
    // with the superscript pass off, its default: DocSlurp/doppler#107), or a grouped thousand
    let mut scripts = Params::default();
    scripts.apply_json(r#"{"scripts": true}"#).unwrap();
    let cases = [
        ("| 2014 | 1.5¹ | 7.0 |", 0, &scripts),
        ("| 2014 | 1.5 1 | 7.0 |", 0, &Params::default()),
        ("| 2014 | 1 234 | 7.0 |", 1, &Params::default()),
    ];
    for (expect, k, params) in cases {
        let mut s = ruled_frame();
        for i in 0..9 {
            let y = 151 + 14 * i;
            s += &word(64, y, "2014");
            if k == 0 {
                s += &word(164, y, "1.5~");
                s += &small_word(181, y, "1");
            } else {
                s += &word(164, y, "1");
                s += &word(170, y, "234");
            }
            s += &word(264, y, "7.0");
        }
        s += "</page>";
        let md = to_markdown_report_with(&s, params, &Options::default()).0.join("");
        assert_eq!(md.matches(expect).count(), 9, "case {k}: {md}");
        assert!(recovered(&md), "case {k}: {md}");
    }
}

/// Nine rows with `pieces` (x, text, small) in the middle ruled column.
fn middle_column(pieces: &[(usize, &str, bool)]) -> String {
    let mut s = ruled_frame();
    for i in 0..9 {
        let y = 151 + 14 * i;
        s += &word(64, y, "Gauge");
        for &(x, t, small) in pieces {
            s += &if small { small_word(x, y, t) } else { word(x, y, t) };
        }
        s += &word(264, y, "7.0");
    }
    s + "</page>"
}

#[test]
fn separate_numbers_in_one_ruled_column_decline_whatever_they_look_like() {
    // each pair could be read as one value if the rules were relaxed; none is one, so no digits fuse
    let cases: [(&str, Vec<(usize, &str, bool)>); 6] = [
        ("5 100", vec![(164, "5", false), (172, "100", false)]),
        ("1,234 (567)", vec![(164, "1,234", false), (200, "(567)", false)]),
        ("12.5 (3.2)", vec![(164, "12.5", false), (200, "(3.2)", false)]),
        ("12.5 3", vec![(164, "12.5", false), (200, "3", true)]),
        ("58,000 \u{2013} 59,000", vec![(164, "58,000", false), (212, "\u{2013}", false), (230, "59,000", false)]),
        ("1.5 2.5", vec![(164, "1.5", false), (230, "2.5", false)]),
    ];
    for (label, pieces) in cases {
        let md = markdown(&middle_column(&pieces));
        assert!(!recovered(&md), "{label}: {md}");
        assert!(!md.contains(&format!("| {label} |")), "{label}: {md}");
    }
}

#[test]
fn one_or_two_stray_rows_with_two_numbers_decline_the_whole_recovery() {
    // `3` and `4` in one ruled column in a row or two of nine: still two numbers
    for stray in [1, 2, 3] {
        let mut s = ruled_frame();
        for i in 0..9 {
            let y = 151 + 14 * i;
            s += &word(64, y, "Gauge");
            if i < stray {
                s += &word(164, y, "3");
                s += &word(230, y, "4");
            } else {
                s += &word(164, y, "1.5");
            }
            s += &word(264, y, "7.0");
        }
        s += "</page>";
        let md = markdown(&s);
        assert!(!recovered(&md), "{stray}: {md}");
        assert!(!md.contains("| 3 4 |"), "{stray}: {md}");
    }
}

#[test]
fn wrapped_header_words_join_without_a_space_before_closing_punctuation() {
    for mark in [".", ",", ";", ":", ")"] {
        let head = [
            (64, 101, "Period"),
            (164, 101, "Group"),
            (264, 101, "Total"),
            (164, 113, "Seasonally~"),
            (214, 124, mark),
        ];
        let body = body_rows(&[("2014", "1.5", "7.0"); 9], 151);
        let md = markdown(&with_body(&[90, 104, 130], &head, &body));
        assert!(md.contains(&format!("Seasonally{mark}")), "{mark}: {md}");
    }
}

#[test]
fn rows_continuing_beside_the_ruled_block_leave_it_unrecovered() {
    // The labels of the body rows stand outside the rules, on the same baselines: the ruled block
    // is only part of the table, and the body is not attached to its header.
    let mut words = first_column(&[(64, "2014")]);
    let control = markdown(&with_body(&[90, 104, 120], &HEAD, &words));
    assert!(recovered(&control), "{control}");
    for i in 0..9 {
        words.push((20, 151 + 14 * i, "Row".to_string()));
    }
    let md = markdown(&with_body(&[90, 104, 120], &HEAD, &words));
    assert!(!recovered(&md), "{md}");
    assert_eq!(md.matches("Row").count(), 9, "{md}");
}

#[test]
fn numeric_rows_going_on_under_the_closing_rule_leave_the_block_unrecovered() {
    // the table is longer than the block the rules enclose: its last rows would be cut off
    let page = |extra: &[usize]| {
        let mut s = ruled_frame();
        for y in (161..=273).step_by(14).chain(extra.iter().copied()) {
            s += &word(64, y, "Gauge");
            s += &word(164, y, "23");
            s += &word(264, y, "48");
        }
        s + "</page>"
    };
    let control = markdown(&page(&[]));
    assert!(recovered(&control), "{control}");
    let md = markdown(&page(&[287, 301]));
    assert!(!recovered(&md), "{md}");
    assert_eq!(md.matches("Gauge").count(), 11, "{md}");
}

/// A word at a fractional x, at font size 10 (or 6, raised, when `small`).
fn word_f(x: f64, y: usize, text: &str, small: bool) -> String {
    let (size, step, top) = if small { (6, 3.0, y - 10) } else { (10, 5.0, y - 8) };
    let bottom = if small { y - 4 } else { y };
    format!(
        r#"<block><line><word xMin="{x}" xMax="{}" yMin="{top}" yMax="{bottom}" fontSize="{size}" baseline="{bottom}" spaceAfter="1">{text}</word></line></block>"#,
        x + text.len() as f64 * step
    )
}

/// Nine body rows (y 161..273) with the middle column built by `middle`, then `after`.
fn nine_rows(middle: impl Fn(usize) -> String, after: &str, extra_rule: Option<usize>) -> String {
    let mut s = ruled_frame();
    if let Some(y) = extra_rule {
        s += &rule(60, y, 360, y);
    }
    for i in 0..9 {
        let y = 161 + 14 * i;
        s += &word(64, y, "Gauge");
        s += &middle(y);
        s += &word(264, y, "7.0");
    }
    s + after + "</page>"
}

#[test]
fn a_source_line_under_the_closing_rule_stays_prose_and_the_body_recovers() {
    let source =
        [word(64, 293, "Source:"), word(100, 293, "2019"), word(135, 293, "data"), word(170, 293, "2020")].concat();
    let md = markdown(&nine_rows(|y| word(164, y, "1.5"), &source, None));
    assert!(recovered(&md), "{md}");
    assert!(md.lines().any(|l| l.contains("Source:") && !l.starts_with('|')), "{md}");
    // a total row under the rule is a row of the table: the block is left alone
    let total = [word(64, 291, "Total"), word(164, 291, "9.5"), word(264, 291, "9.9")].concat();
    let md = markdown(&nine_rows(|y| word(164, y, "1.5"), &total, None));
    assert!(!recovered(&md), "{md}");
}

#[test]
fn a_continuing_row_followed_closely_by_another_rule_is_the_next_band() {
    let total = [word(64, 291, "Total"), word(164, 291, "9.5"), word(264, 291, "9.9")].concat();
    let md = markdown(&nine_rows(|y| word(164, y, "1.5"), &total, Some(301)));
    assert!(recovered(&md), "{md}");
}

#[test]
fn two_rows_recover_only_when_they_leave_the_same_ruled_columns_empty() {
    let page = |label_second: bool| {
        let mut s = ruled_frame();
        for (i, y) in [161, 175].into_iter().enumerate() {
            if label_second && i == 1 {
                s += &word(64, y, "Gauge");
            }
            s += &word(164, y, "1.5");
            s += &word(264, y, "7.0");
        }
        s + "</page>"
    };
    // the label column is empty in both rows: the same two columns carry the numbers
    assert!(recovered(&markdown(&page(false))), "{}", markdown(&page(false)));
    // empty in one only: two rows of numbers are too little evidence
    assert!(!recovered(&markdown(&page(true))), "{}", markdown(&page(true)));
}

#[test]
fn one_numeric_row_never_recovers_and_two_or_three_do() {
    let page = |rows: usize| {
        let mut s = ruled_frame();
        for i in 0..rows {
            let y = 161 + 14 * i;
            s += &word(164, y, "1.5");
            s += &word(264, y, "7.0");
        }
        s + "</page>"
    };
    assert!(!recovered(&markdown(&page(1))), "{}", markdown(&page(1)));
    assert!(recovered(&markdown(&page(2))), "{}", markdown(&page(2)));
    assert!(recovered(&markdown(&page(3))), "{}", markdown(&page(3)));
}

#[test]
fn a_dash_abutting_one_number_joins_a_range_in_a_tab_aligned_label() {
    // `$0 -` then a column-aligned space then `9,999`: a range; with the dash in a wide gap it is not
    let page = |dash_x: f64| {
        let mut s = ruled_frame();
        for i in 0..9 {
            let y = 161 + 14 * i;
            s += &word_f(64.0, y, "$0", false);
            s += &word_f(dash_x, y, "-", false);
            s += &word_f(92.0, y, "9,999", false);
            s += &word(164, y, "1.5");
            s += &word(264, y, "7.0");
        }
        s + "</page>"
    };
    assert!(recovered(&markdown(&page(75.0))), "{}", markdown(&page(75.0)));
    assert!(!recovered(&markdown(&page(80.0))), "{}", markdown(&page(80.0)));
}

#[test]
fn a_grouped_thousand_joins_only_within_a_hair_space() {
    let page = |gap: f64| {
        let mut s = ruled_frame();
        for i in 0..9 {
            let y = 161 + 14 * i;
            s += &word(64, y, "Gauge");
            s += &word_f(164.0, y, "1", false);
            s += &word_f(169.0 + gap, y, "234", false);
            s += &word(264, y, "7.0");
        }
        s + "</page>"
    };
    assert!(recovered(&markdown(&page(1.4))), "{}", markdown(&page(1.4)));
    assert!(!recovered(&markdown(&page(1.6))), "{}", markdown(&page(1.6)));
}

#[test]
fn a_run_of_footnote_marks_after_a_value_is_one_value() {
    let mut s = ruled_frame();
    for i in 0..9 {
        let y = 161 + 14 * i;
        s += &word(64, y, "Gauge");
        s += &word_f(164.0, y, "2014", false);
        s += &word_f(184.0, y, "21,", true);
        s += &word_f(194.8, y, "22", true);
        s += &word(264, y, "7.0");
    }
    s += "</page>";
    assert!(recovered(&markdown(&s)), "{}", markdown(&s));
}

#[test]
fn a_wide_note_under_the_closing_rule_keeps_the_ordinary_reading() {
    // footnotes spanning the table, with numbers, right under it: not cut off from the table by
    // taking the ruled block alone (the notes and the next title then form odd rows)
    let note = words_at_x(
        "1 Includes other groups, not shown separately. 2 Source: Census Bureau, 2009 American Survey, 2011",
        64,
        290,
    );
    let md = markdown(&nine_rows(|y| word(164, y, "1.5"), &note, None));
    assert!(!recovered(&md), "{md}");
    // a short source line is still prose beside a recovered body
    let short =
        [word(64, 293, "Source:"), word(100, 293, "2019"), word(135, 293, "data"), word(170, 293, "2020")].concat();
    assert!(recovered(&markdown(&nine_rows(|y| word(164, y, "1.5"), &short, None))));
}

/// The words of `text` laid out from `x` on one baseline, five points to a letter.
fn words_at_x(text: &str, mut x: usize, y: usize) -> String {
    let mut s = String::new();
    for w in text.split(' ') {
        s += &word(x, y, w);
        x += w.len() * 5 + 2;
    }
    s
}

#[test]
fn a_small_number_far_from_the_value_is_not_its_footnote_mark() {
    let mut s = ruled_frame();
    for i in 0..9 {
        let y = 161 + 14 * i;
        s += &word(64, y, "Gauge");
        s += &word_f(164.0, y, "1.5", false);
        // smaller and raised, but a clear gap away: a second number, not a mark
        s += &word_f(196.0, y, "1", true);
        s += &word(264, y, "7.0");
    }
    s += "</page>";
    assert!(!recovered(&markdown(&s)), "{}", markdown(&s));
}
