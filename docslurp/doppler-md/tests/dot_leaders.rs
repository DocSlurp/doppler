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
fn short_leaders_are_dropped_like_long_ones() {
    let extract = |n| to_markdown_report_with(&sample(n), &Params::default(), &Options::default()).0.join("");
    assert_eq!(extract(4), extract(0), "{}", extract(4));
}

#[test]
fn dollar_signs_between_amount_columns_do_not_fuse_two_amounts_into_a_cell() {
    let mut page = String::new();
    for (i, label) in ["Revenue", "Costs", "Margin", "Tax", "Net"].into_iter().enumerate() {
        let y = 100 + i * 14;
        let mut words: Vec<(String, usize)> = words_at(label, 15);
        words.extend(dots(70, 20).into_iter().map(|(d, x)| (d.to_string(), x)));
        words.push(("$".to_string(), 190));
        words.push((format!("{}5,100", i + 1), 198));
        words.push(("$".to_string(), 250));
        words.push((format!("{}4,200", i + 1), 258));
        page += &line(&refs(&words), y);
    }
    let md = extract(&page);
    for i in 0..5 {
        assert!(!md.contains(&format!("{}5,100 $ {}4,200", i + 1, i + 1)), "{md}");
        assert!(!md.contains(&format!("{}5,100 {}4,200", i + 1, i + 1)), "{md}");
    }
}

#[test]
fn a_leader_run_that_is_no_table_without_its_leaders_keeps_the_table_it_was() {
    let mut page = String::new();
    for (i, (label, amount)) in [
        ("65 or older or blind", "$1,650"),
        ("65 or older and blind", "$3,300"),
        ("Both spouses 65 or older", "$3,300*"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut words: Vec<(String, usize)> = words_at(label, 15);
        words.extend(dots(150, 20).into_iter().map(|(d, x)| (d.to_string(), x)));
        words.push((amount.to_string(), 260));
        page += &line(&refs(&words), 100 + i * 12);
    }
    let md = extract(&page);
    // one cell per label and amount, or the lines as they were: never an amount without its label
    assert!(md.contains("$1,650") && md.contains("$3,300*"), "{md}");
    assert!(md.lines().filter(|l| l.contains("$1,650")).all(|l| l.contains("65 or older or blind")), "{md}");
}

#[test]
fn entries_whose_leaders_leave_no_table_stay_one_row_each() {
    // contents entries (label, leader, page): without the leaders they are no table, so each
    // keeps its own row as before, and never run together into one paragraph
    let mut page = String::new();
    for (i, (label, number)) in
        [("Chicago; Smith v.", "1115"), ("Chief Judge; Kaufman v.", "1280"), ("Chicago Comm'n; Little v.", "1036")]
            .into_iter()
            .enumerate()
    {
        let mut words: Vec<(String, usize)> = words_at(label, 20);
        words.extend(dots(160, 20).into_iter().map(|(d, x)| (d.to_string(), x)));
        words.push((number.to_string(), 270));
        page += &line(&refs(&words), 100 + i * 12);
    }
    let md = extract(&page);
    for n in ["1115", "1280", "1036"] {
        assert!(!md.contains(&format!("{n} Chi")), "{md}");
    }
}
