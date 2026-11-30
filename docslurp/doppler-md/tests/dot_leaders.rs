//! Printed leaders between labels and numeric columns must not seed columns.
use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

fn word(text: &str, x: usize, y: usize) -> String {
    format!(
        r#"<word xMin="{x}" xMax="{}" yMin="{}" yMax="{y}" fontSize="10" baseline="{y}">{text}</word>"#,
        x + text.len() * 3,
        y - 8
    )
}

fn sample(n: usize) -> String {
    let mut page = String::from(r#"<page width="400" height="700">"#);
    for (i, name) in ["Plates", "Frames", "Braces", "Panels", "Posts", "Gates"].iter().enumerate() {
        let y = 80 + i * 14;
        page += "<block><line>";
        page += &word(name, 15, y);
        for j in 0..n {
            page += &word(".", 56 + j * 5, y);
        }
        page += "</line></block>";
        for (x, value) in [(180, "45.6"), (260, "76")] {
            page += "<block><line>";
            page += &word(value, x, y);
            page += "</line></block>";
        }
    }
    page + "</page>"
}

#[test]
fn dot_runs_connect_labels_to_amounts_without_becoming_cells() {
    for tables in [TableFormat::Html, TableFormat::Gfm] {
        let options = Options { tables, ..Options::default() };
        let extract = |n| to_markdown_report_with(&sample(n), &Params::default(), &options).0.join("");
        let actual = extract(15);
        assert_eq!(actual, extract(0), "{actual}");
        assert!(actual.contains("<td>Plates</td><td>45.6</td>") || actual.contains("| Plates | 45.6 |"), "{actual}");
        assert_ne!(extract(3), actual, "ordinary ellipses should survive");
    }
}

#[test]
fn keep_punctuation_before_text_and_inside_decimals() {
    let plain = sample(12).replace(">45.6</word>", ">open</word>");
    let html = Options { tables: TableFormat::Html, ..Options::default() };
    let md = to_markdown_report_with(&plain, &Params::default(), &html).0.join("");
    assert!(md.matches('.').count() >= 12, "{md}");
    let numeric = to_markdown_report_with(&sample(12), &Params::default(), &html).0.join("");
    assert_eq!(numeric.matches("45.6").count(), 6, "{numeric}");
}

#[test]
fn a_single_dotted_word_keeps_its_column_extent() {
    let page = sample(1).replace(">.<", ">......<");
    let options = Options { tables: TableFormat::Html, ..Options::default() };
    let md = to_markdown_report_with(&page, &Params::default(), &options).0.join("");
    assert_eq!(md.matches("......").count(), 6, "{md}");
}

// Dotted worksheet lines and contents entries are prose with leaders. Dropping the leaders must
// not turn them into columns, reorder their words, or pull a heading into a cell.

/// One line of words at `y`: (text, x) pairs.
fn line(words: &[(&str, usize)], y: usize) -> String {
    let mut s = String::from("<block><line>");
    for (text, x) in words {
        s += &word(text, *x, y);
    }
    s + "</line></block>"
}

/// The words of `text` laid out from `x` with a word space between them.
fn words_at(text: &str, mut x: usize) -> Vec<(String, usize)> {
    text.split(' ')
        .map(|w| {
            let at = x;
            x += w.len() * 3 + 2;
            (w.to_string(), at)
        })
        .collect()
}

fn refs(words: &[(String, usize)]) -> Vec<(&str, usize)> {
    words.iter().map(|(t, x)| (t.as_str(), *x)).collect()
}

fn dots(from: usize, n: usize) -> Vec<(&'static str, usize)> {
    (0..n).map(|j| (".", from + j * 5)).collect()
}

fn extract(page: &str) -> String {
    let options = Options { tables: TableFormat::Gfm, ..Options::default() };
    to_markdown_report_with(&format!(r#"<page width="400" height="700">{page}</page>"#), &Params::default(), &options)
        .0
        .join("")
}

#[test]
fn wrapped_worksheet_entries_keep_their_leaders_instead_of_gaining_columns() {
    let mut page = String::new();
    for (i, y) in [100usize, 140, 180].into_iter().enumerate() {
        let n = format!("{}.", i + 1);
        let mut first = vec![(n.clone(), 46)];
        first.extend(words_at("Enter the value of your home and land", 59));
        let mut last = words_at("improvement", 59);
        last.extend(dots(115, 15).into_iter().map(|(d, x)| (d.to_string(), x)));
        last.push((n, 190));
        page += &line(&refs(&first), y);
        page += &line(&refs(&words_at("immediately after the work was done and paid", 59)), y + 11);
        page += &line(&refs(&last), y + 22);
    }
    // read with the leaders in place, as before: with them dropped, the gap they filled becomes a
    // column gutter that cuts through the entries' other lines ("your home" lands in it)
    let md = extract(&page);
    assert!(md.contains(". . . . . . . . . . . . . . . 1."), "{md}");
}

#[test]
fn a_heading_beside_the_columns_stays_out_of_leader_rows() {
    let mut page = String::new();
    for (label, amount, y) in [("Cost", "10,000", 100), ("Basis", "9,000", 115), ("Rate", "0.1429", 130)] {
        let mut words = vec![(label, 20)];
        words.extend(dots(70, 20));
        words.push((amount, 200));
        page += &line(&words, y);
    }
    page += &line(&[("Part", 90), ("II", 106)], 148);
    for (label, amount, y) in [("Total", "10,000", 165), ("Tax", "1,429", 180)] {
        let mut words = vec![(label, 20)];
        words.extend(dots(70, 20));
        words.push((amount, 200));
        page += &line(&words, y);
    }
    let md = extract(&page);
    assert!(!md.lines().any(|l| l.starts_with('|') && l.contains("Part")), "{md}");
    assert!(md.contains("Part II"), "{md}");
}

#[test]
fn four_dots_alone_are_kept_as_a_marker_and_under_longer_leaders_are_a_leader() {
    // `. . . .` in a statistics table stands for "not available": a cell, not a leader
    let extract = |n| to_markdown_report_with(&sample(n), &Params::default(), &Options::default()).0.join("");
    assert!(extract(4).contains(". . . ."), "{}", extract(4));
    assert_eq!(extract(5), extract(0), "{}", extract(5));
    // where longer leaders of the same run sit, four dots are a leader too (a contents page)
    let mut page = String::new();
    for (i, n) in [15usize, 15, 15, 4, 4, 15].into_iter().enumerate() {
        let y = 80 + i * 14;
        page += "<block><line>";
        page += &word(["Plates", "Frames", "Braces", "Panels", "Posts", "Gates"][i], 15, y);
        for j in 0..n {
            page += &word(".", 56 + j * 5, y);
        }
        page += "</line></block>";
        for (x, value) in [(180, "45.6"), (260, "76")] {
            page += "<block><line>";
            page += &word(value, x, y);
            page += "</line></block>";
        }
    }
    let md = extract_page(&page);
    assert!(!md.contains(". . . ."), "{md}");
}

fn extract_page(page: &str) -> String {
    let options = Options { tables: TableFormat::Gfm, ..Options::default() };
    to_markdown_report_with(&format!(r#"<page width="400" height="700">{page}</page>"#), &Params::default(), &options)
        .0
        .join("")
}

/// Rows of `label ..... $ a $ b`, amounts right-aligned, `$` only on some rows, under a header
/// word that spans both amount columns.
fn dollar_page(rows: usize) -> String {
    let mut page = line(&[("Item", 15), ("Year-ended-December-2008-vs-2007-end", 190)], 86);
    for i in 0..rows {
        let y = 100 + i * 14;
        let (a, b) = (format!("{}5,100", "1".repeat(i % 3)), format!("{}4,200", "2".repeat(i % 2)));
        let mut words: Vec<(String, usize)> = vec![(format!("Row{i}"), 15)];
        words.extend(dots(70, 20).into_iter().map(|(d, x)| (d.to_string(), x)));
        if i % 3 == 0 {
            words.push(("$".to_string(), 190));
        }
        words.push((a.clone(), 232 - a.len() * 3));
        if i % 3 == 0 {
            words.push(("$".to_string(), 250));
        }
        words.push((b.clone(), 292 - b.len() * 3));
        page += &line(&refs(&words), y);
    }
    page
}

#[test]
fn dollar_signs_between_amount_columns_do_not_fuse_two_amounts_into_a_cell() {
    let md = extract(&dollar_page(8));
    // the leaders are dropped (the gutters were found again), not left in the cells
    assert!(!md.contains(". . . ."), "{md}");
    for line in md.lines().filter(|l| l.starts_with("| Row")) {
        for cell in line.trim_matches('|').split('|') {
            let amounts = cell.split_whitespace().filter(|t| t.bytes().any(|b| b.is_ascii_digit())).count();
            assert!(amounts <= 1, "{cell:?} in {md}");
        }
    }
}

#[test]
fn a_rejected_leader_run_under_an_ordinary_table_loses_and_repeats_no_line() {
    // an ordinary table, then wrapped worksheet entries whose leader-free reading is rejected
    let mut page = String::new();
    for (i, name) in ["Alpha", "Beta", "Gamma", "Delta"].into_iter().enumerate() {
        let y = 60 + i * 14;
        page += &line(&[(name, 15), ("10.5", 180), ("77", 260)], y);
    }
    for (i, y) in [140usize, 180, 220].into_iter().enumerate() {
        let n = format!("{}.", i + 1);
        let mut first = vec![(n.clone(), 46)];
        first.extend(words_at("Enter the value of your home and land", 59));
        let mut last = words_at("improvement", 59);
        last.extend(dots(115, 15).into_iter().map(|(d, x)| (d.to_string(), x)));
        last.push((n, 190));
        page += &line(&refs(&first), y);
        page += &line(&refs(&words_at("immediately after the work was done and paid", 59)), y + 11);
        page += &line(&refs(&last), y + 22);
    }
    let md = extract(&page);
    for (word, times) in [("Alpha", 1), ("Delta", 1), ("improvement", 3), ("immediately", 3), ("Enter", 3)] {
        assert_eq!(md.matches(word).count(), times, "{word}: {md}");
    }
}
