//! Statements of amounts: labels with columns of amounts set flush right, no rules, uneven rows.
use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

/// A word of 10 pt text, five points a character, starting at `x`.
fn word(text: &str, x: usize, y: usize) -> String {
    let width = text.chars().filter(|c| *c != '\u{200b}').count() * 5;
    format!(
        r#"<word xMin="{x}" xMax="{}" yMin="{}" yMax="{y}" fontSize="10" baseline="{y}">{text}</word>"#,
        x + width,
        y - 8
    )
}

/// A line: its label from the left margin, then each amount ending at its column's edge (a
/// closing bracket hangs past it), a currency sign set apart to the left where `signs` asks.
fn row(label: &str, amounts: &[&str], signs: bool, y: usize) -> String {
    let mut out = String::from("<block><line>");
    let mut x = 40;
    for w in label.split_whitespace() {
        out += &word(w, x, y);
        x += w.len() * 5 + 3;
    }
    for (amount, edge) in amounts.iter().zip([330, 420, 510, 600]) {
        let hang = if amount.ends_with(')') { 5 } else { 0 };
        if signs {
            // (some producers set zero-width spaces around the sign)
            out += &word("\u{200b}$", edge - 60, y);
        }
        out += &word(amount, edge + hang - amount.chars().count() * 5, y);
    }
    out + "</line></block>"
}

fn statement() -> String {
    let mut page = String::from(r#"<page width="500" height="700">"#);
    page += &row("", &["2026", "2025"], false, 100);
    page += &row("Revenue:", &[], false, 116);
    page += &row("Bulk GPU orders", &["1,200", "900"], true, 130);
    page += &row("Leather jackets shipped under export", &[], false, 150);
    page += &row("licence exceptions", &["310", "(45)"], false, 161);
    page += &row("Shipping manifests filed", &["75", "\u{2014}"], false, 190);
    page += &row("Total", &["1,585", "855"], true, 204);
    page + "</page>"
}

fn html(page: &str, p: &Params) -> String {
    let options = Options { tables: TableFormat::Html, ..Options::default() };
    to_markdown_report_with(page, p, &options).0.join("\n")
}

#[test]
fn a_statement_is_one_table_with_signs_and_wrapped_labels_joined() {
    let md = html(&statement(), &Params::default());
    assert_eq!(md.matches("<table>").count(), 1, "{md}");
    assert!(md.contains("<th>2026</th><th>2025</th>"), "{md}");
    assert!(md.contains("<td>Revenue:</td><td></td><td></td>"), "{md}");
    assert!(md.contains("<td>Bulk GPU orders</td><td>$1,200</td><td>$900</td>"), "{md}");
    assert!(
        md.contains("<td>Leather jackets shipped under export licence exceptions</td><td>310</td><td>(45)</td>"),
        "{md}"
    );
    assert!(md.contains("<td>Shipping manifests filed</td><td>75</td><td>\u{2014}</td>"), "{md}");
    assert!(md.contains("<td>Total</td><td>$1,585</td><td>$855</td>"), "{md}");
}

#[test]
fn the_statement_reader_can_be_switched_off() {
    let p = Params { amount_tables: false, ..Params::default() };
    assert_ne!(html(&statement(), &p), html(&statement(), &Params::default()));
}

#[test]
fn a_plain_table_of_numbers_is_left_to_the_other_readers() {
    // no label standing alone, no currency sign: nothing says this is a statement
    let mut page = String::from(r#"<page width="500" height="700">"#);
    for (i, name) in ["Plates", "Frames", "Braces", "Panels"].iter().enumerate() {
        page += &row(name, &["45", "76"], false, 100 + 14 * i);
    }
    page += "</page>";
    let p = Params { amount_tables: false, ..Params::default() };
    assert_eq!(html(&page, &p), html(&page, &Params::default()));
}

#[test]
fn a_wide_label_respects_its_underline() {
    let mut page = String::from(r#"<page width="700" height="700">"#);
    page += &format!("<block><line>{}</line></block>", word("Quarterly shipment totals", 295, 84));
    let rule = |a, b| format!(r##"<rule xMin="{a}" xMax="{b}" yMin="86" yMax="87" color="#000000"/>"##);
    page += &rule(350, 435);
    page += &rule(290, 350);
    page += &rule(320, 360);
    page += &rule(439, 620);
    page += &row("", &["2026", "2025", "2024", "2023"], false, 100);
    page += &row("Revenue:", &[], false, 116);
    page += &row("GPU orders", &["120", "140", "160", "180"], true, 130);
    page += &row("Jackets", &["110", "130", "150", "170"], true, 148);
    page += "</page>";
    let md = html(&page, &Params::default());
    assert!(md.contains(r#"colspan="2">Quarterly shipment totals</th>"#), "{md}");
    // Bridging the four-point gap makes a single underline across all four amounts.
    let connected = page.replace("</page>", &format!("{}</page>", rule(435, 439)));
    let md = html(&connected, &Params::default());
    assert!(md.contains(r#"colspan="4">Quarterly shipment totals</th>"#), "{md}");
}
