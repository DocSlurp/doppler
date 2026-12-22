//! A short label in the margin beside a paragraph (a callout icon's word, a side label) that
//! the producer read as the start of one of its lines is a paragraph of its own before it.

use doppler_md::{Params, to_markdown};

fn word(x0: f64, x1: f64, y: f64, size: f64, font: &str, text: &str) -> String {
    format!(
        "<word xMin=\"{x0}\" xMax=\"{x1}\" yMin=\"{y}\" yMax=\"{}\" fontSize=\"{size}\" fontName=\"{font}\" baseline=\"{}\">{text}</word>",
        y + size,
        y + 0.8 * size
    )
}

/// Words of `text` from `x0`, the last one running to 206 pt (a justified line).
fn words(x0: f64, y: f64, text: &str) -> String {
    let ws: Vec<&str> = text.split(' ').collect();
    let mut x = x0;
    let mut out = String::new();
    for (i, w) in ws.iter().enumerate() {
        let natural = 5.0 * w.chars().count() as f64;
        let end = if i == ws.len() - 1 { 206f64.max(x + natural) } else { x + natural };
        out += &word(x, end, y, 10.0, "Times-Italic", w);
        x = end + 2.75;
    }
    out
}

/// A three-line paragraph at x 78 whose second line starts with `label` (in `size` and
/// `font`) at x 47, `gap` points before the text; the first line ends with `end`, the second
/// starts with `start`.
fn page(end: &str, label: &str, size: f64, font: &str, gap: f64, start: &str) -> String {
    let first = words(78.0, 95.0, &format!("Your refund can be split and {end}"));
    let label_end = 78.0 - gap;
    let second = word(label_end - 6.0 * label.chars().count() as f64, label_end, 107.0, size, font, label)
        + &words(78.0, 106.0, &format!("{start} deposited into up to three"));
    let third = words(78.0, 118.0, "accounts in your name on that form.");
    let lines = [first, second, third].map(|l| format!("<block><line>{l}</line></block>")).concat();
    format!("<page width=\"612\" height=\"792\">{lines}</page>")
}

fn convert(xhtml: &str, labels: bool) -> Vec<String> {
    let p = Params { margin_labels: labels, ..Params::default() };
    to_markdown(xhtml, &p).join("\n\n").split("\n\n").map(str::to_string).collect()
}

fn tip(end: &str, start: &str) -> String {
    page(end, "TIP", 11.25, "Helvetica-Black", 10.0, start)
}

#[test]
fn a_margin_label_inside_a_sentence_goes_before_the_paragraph_and_the_word_is_made_whole() {
    let xhtml = tip("di-", "rectly");
    let before = convert(&xhtml, false);
    assert!(before.concat().contains("di- TIP rectly"), "{before:?}");
    let after = convert(&xhtml, true);
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(after[0].ends_with("TIP"), "{after:?}");
    assert!(after[1].contains("split and directly deposited") && after[1].ends_with("form."), "{after:?}");
}

#[test]
fn a_label_beside_a_lowercase_continuation_is_split_off_too() {
    let after = convert(&tip("then", "is"), true);
    assert!(after[0].ends_with("TIP"), "{after:?}");
    assert!(after[1].contains("and then is deposited"), "{after:?}");
}

#[test]
fn a_label_that_heads_a_new_sentence_stays() {
    // after an end of sentence, or before a capital without a hyphen, the label may head what
    // follows (a run-in "Note:"), so the line is left as it was
    for (end, start) in [("done.", "rectly"), ("then", "Rectly")] {
        let after = convert(&tip(end, start), true);
        assert_eq!(after, convert(&tip(end, start), false), "{end:?} {start:?}");
    }
}

#[test]
fn numbers_bullets_and_text_in_the_same_style_are_not_labels() {
    for xhtml in [
        page("di-", "D.5", 11.25, "Helvetica-Black", 10.0, "rectly"),
        page("di-", "o", 11.25, "Helvetica-Black", 10.0, "rectly"),
        page("di-", "TIP", 10.0, "Times-Italic", 10.0, "rectly"),
        // set at ordinary word spacing: part of the line
        page("di-", "TIP", 11.25, "Helvetica-Black", 2.75, "rectly"),
    ] {
        let after = convert(&xhtml, true);
        assert_eq!(after, convert(&xhtml, false));
    }
}

fn entry(x: f64, term: &str, y: f64, body: &str) -> String {
    let end = x + term.len() as f64 * 5.0;
    let label = word(x, end, y, 10.0, "Times-Bold", term);
    let body = words(end + 6.0, y, body);
    format!("<line>{label}{body}</line>")
}

#[test]
fn adjacent_terms_keep_their_definitions() {
    let a = entry(42.0, "crate", 90.0, "holds the GPUs for export");
    let b = entry(42.0, "case", 112.0, "holds the leather jackets");
    let page = format!("<page width=\"612\" height=\"792\"><block>{a}</block><block>{b}</block></page>");
    let result = convert(&page, true);
    assert_eq!(result, ["crate holds the GPUs for export", "case holds the leather jackets"]);
}

#[test]
fn hanging_definition_continues_only_with_close_plain_text_in_its_block() {
    let start = entry(42.0, "pallet", 90.0, "carries crates of GPUs for");
    let line = |y| format!("<line>{}</line>", words(65.0, y, "export by sea"));
    let convert_lines = |next: String| {
        convert(&format!("<page width=\"612\" height=\"792\"><block>{start}{next}</block></page>"), true)
    };
    assert_eq!(convert_lines(line(102.0)), ["pallet carries crates of GPUs for export by sea"]);
    assert_eq!(convert_lines(line(112.0)).len(), 2);
    assert_eq!(convert_lines(format!("</block><block>{}", line(102.0))).len(), 2);
    assert_eq!(convert_lines(entry(65.0, "crate", 102.0, "holds the GPUs")).len(), 2);
}

#[test]
fn larger_inline_type_does_not_promote_a_body_sized_term_to_a_heading() {
    let body = entry(42.0, "crate", 112.0, "a shipping container that protects the jackets during normal handling");
    let render = |size| {
        let term = word(42.0, 68.0, 90.0, size, "Times-Bold", "gross");
        let units = word(74.0, 94.0, 90.0, 10.75, "Times", "mass") + &word(97.0, 110.0, 90.0, 10.75, "Times", "kg");
        convert(
            &format!(
                "<page width=\"612\" height=\"792\"><block><line>{term}{units}</line></block><block>{body}</block></page>"
            ),
            true,
        )
    };
    assert_eq!(render(10.0)[0], "gross mass kg");
    assert_eq!(render(10.75)[0], "### gross mass kg");
}

#[test]
fn lettered_items_keep_wrapped_text_and_separate_aligned_choices() {
    let item = |y, marker, text| {
        let label = word(42.0, 50.0, y, 10.0, "Times-Italic", marker);
        format!("<line>{label}{}</line>", words(58.0, y, text))
    };
    let lines = [
        item(90.0, "a.", "MVIDIA ships GPUs in"),
        format!("<line>{}</line>", words(58.0, 102.0, "wooden crates")),
        item(114.0, "b.", "MVIDIA ships jackets"),
        item(126.0, "c.", "MVIDIA ships both"),
    ]
    .concat();
    let page = format!("<page width=\"612\" height=\"792\"><block>{lines}</block></page>");
    assert_eq!(
        convert(&page, true),
        ["- a. MVIDIA ships GPUs in wooden crates", "- b. MVIDIA ships jackets", "- c. MVIDIA ships both"]
    );
}

#[test]
fn ordinary_spacing_does_not_start_a_lettered_item() {
    for (marker, edge) in [("a.", 53.0), ("b.", 52.0)] {
        let start = word(42.0, 50.0, 90.0, 10.0, "Times-Italic", marker);
        let body = words(edge, 90.0, "on the manifest");
        let page = format!("<page width=\"612\" height=\"792\"><block><line>{start}{body}</line></block></page>");
        assert_eq!(convert(&page, true), [format!("{marker} on the manifest")]);
    }
}

#[test]
fn wrapped_measurement_is_not_a_subitem() {
    let render = |start| {
        let a = words(42.0, 90.0, start);
        let b = words(42.0, 102.0, "g) on the manifest");
        convert(
            &format!("<page width=\"612\" height=\"792\"><block><line>{a}</line><line>{b}</line></block></page>"),
            true,
        )
    };
    assert_eq!(render("MVIDIA GPU (mass 145"), ["MVIDIA GPU (mass 145 g) on the manifest"]);
    assert_eq!(render("MVIDIA GPU lot 145")[1], "- g) on the manifest");
}
