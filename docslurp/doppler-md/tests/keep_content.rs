//! Content that plain word text loses: superscripts and subscripts, form field values and check
//! boxes, links, and words broken at a line-end hyphen. XHTML fixtures in the producer's form
//! (`pdftotext -bbox-layout -wordmeta -rules -annots`); the end-to-end test builds a PDF and
//! needs the DocSlurp pdftotext (`$PDFTOTEXT`; skipped without it, see tests/toolchain).

mod toolchain;

use doppler_md::{Options, Params, TableFormat, to_markdown_report_with};

/// A word: (text, x0, x1, size, baseline, space after).
type W<'a> = (&'a str, f64, f64, f64, f64, bool);

fn word(w: &W, extra: &str) -> String {
    let (text, x0, x1, size, base, space) = *w;
    format!(
        r##"<word xMin="{x0}" yMin="{}" xMax="{x1}" yMax="{}" fontName="Times-Roman" fontSize="{size}" rotation="0" spaceAfter="{}" invisible="0" color="#000000" baseline="{base}"{extra}>{text}</word>"##,
        base - size,
        base + 0.25 * size,
        space as u8
    )
}

fn line(words: &[W]) -> String {
    let ws: String = words.iter().map(|w| word(w, "")).collect();
    format!("<line>{ws}</line>")
}

/// A line of words at `base`, 10 points, from x = 72, a word per `text` word.
fn text_line(text: &str, base: f64) -> Vec<W<'_>> {
    let mut x = 72.0;
    let mut out = Vec::new();
    for t in text.split(' ') {
        let w = 5.0 * t.chars().count() as f64;
        out.push((t, x, x + w, 10.0, base, true));
        x += w + 2.5;
    }
    out
}

fn page(body: &str, extra: &str) -> String {
    format!(r#"<doc><page width="612" height="792">{extra}<flow><block>{body}</block></flow></page></doc>"#)
}

fn convert(xhtml: &str) -> String {
    convert_with(xhtml, &Options::default())
}

fn convert_with(xhtml: &str, o: &Options) -> String {
    to_markdown_report_with(xhtml, &Params::default(), o).0.join("\u{c}")
}

#[test]
fn superscripts_and_subscripts() {
    let body = line(&[
        ("costs", 72.0, 97.0, 10.0, 100.0, true),
        ("1.0", 100.0, 112.0, 10.0, 100.0, true),
        ("·", 114.0, 117.0, 10.0, 100.0, true),
        ("10", 120.0, 130.0, 10.0, 100.0, false),
        ("20", 130.0, 138.0, 7.0, 96.4, true),
        ("and", 141.0, 156.0, 10.0, 100.0, true),
        ("d", 159.0, 164.0, 10.0, 100.0, false),
        ("model", 164.0, 181.0, 7.0, 101.5, true),
        (",", 181.6, 184.0, 10.0, 100.0, true),
        ("O(log", 187.0, 212.0, 10.0, 100.0, false),
        ("k", 212.0, 216.0, 7.0, 101.5, true),
        ("(n))", 216.7, 234.0, 10.0, 100.0, true),
    ]);
    let md = convert(&page(&body, ""));
    assert_eq!(md, "costs 1.0 · 10²⁰ and d<sub>model</sub>, O(log<sub>k</sub>(n))");
    // off by parameter: the old text
    let mut p = Params::default();
    p.apply_json(r#"{"scripts": false}"#).unwrap();
    let old = to_markdown_report_with(&page(&body, ""), &p, &Options::default()).0.join("");
    assert_eq!(old, "costs 1.0 · 1020 and dmodel , O(logk (n))");
}

#[test]
fn a_script_split_onto_its_own_line_rejoins_its_word() {
    // pdftotext wrote the raised "21" as a line of its own
    let body = format!(
        "{}{}",
        line(&[
            ("total", 72.0, 95.0, 10.0, 100.0, true),
            ("1.1", 98.0, 110.0, 10.0, 100.0, true),
            ("·", 112.0, 115.0, 10.0, 100.0, true),
            ("10", 118.0, 128.0, 10.0, 100.0, true),
            ("FLOPs", 140.0, 165.0, 10.0, 100.0, true),
        ]),
        line(&[("21", 128.0, 136.0, 7.0, 96.4, true)]),
    );
    assert_eq!(convert(&page(&body, "")), "total 1.1 · 10²¹ FLOPs");
    let mut off = Params::default();
    off.scripts = false;
    assert_eq!(to_markdown_report_with(&page(&body, ""), &off, &Options::default()).0[0], "21\n\ntotal 1.1 · 10 FLOPs");
    // a word of letters on its own line stays a line of its own
    let body = format!(
        "{}{}",
        line(&[("No.", 72.0, 90.0, 10.0, 100.0, true), ("None", 120.0, 145.0, 10.0, 100.0, true)]),
        line(&[("STOP", 90.0, 110.0, 7.0, 96.4, true)]),
    );
    assert!(!convert(&page(&body, "")).contains("<sup>"));
}

#[test]
fn html_tables_keep_script_tags() {
    let mut body = String::new();
    for (i, (a, b)) in [("d", "model"), ("x", "i"), ("y", "j")].iter().enumerate() {
        let base = 100.0 + 14.0 * i as f64;
        body += &line(&[
            ("row", 72.0, 90.0, 10.0, base, true),
            (a, 200.0, 205.0, 10.0, base, false),
            (b, 205.0, 205.0 + 3.5 * b.len() as f64, 7.0, base + 1.5, true),
            ("42", 320.0, 330.0, 10.0, base, true),
        ]);
    }
    let md = convert_with(&page(&body, ""), &Options { tables: TableFormat::Html, ..Options::default() });
    assert!(md.contains("<td>d<sub>model</sub></td>"), "{md}");
    assert!(!md.contains("&lt;sub&gt;"), "{md}");
}

#[test]
fn a_pdfs_own_script_tags_stay_text_in_html_tables() {
    let mut body = String::new();
    for i in 0..3 {
        let base = 100.0 + 14.0 * i as f64;
        body += &line(&[
            ("row", 72.0, 90.0, 10.0, base, true),
            ("&lt;sup&gt;x&lt;/sup&gt;", 200.0, 240.0, 10.0, base, true),
            ("42", 320.0, 330.0, 10.0, base, true),
        ]);
    }
    let md = convert_with(&page(&body, ""), &Options { tables: TableFormat::Html, ..Options::default() });
    assert!(md.contains("&lt;sup&gt;x&lt;/sup&gt;"), "{md}");
    assert!(!md.contains("<sup>"), "{md}");
}

#[test]
fn many_glued_hyphen_breaks_stay_linear() {
    // 20,000 lines `ab-` in one paragraph: each join is one word longer
    let mut body = String::new();
    for i in 0..20_000 {
        body += &line(&[("ab-", 72.0, 87.0, 10.0, 100.0 + 0.01 * i as f64 + 12.0 * i as f64, true)]);
    }
    let t = std::time::Instant::now();
    let md = convert(&page(&body, ""));
    assert!(t.elapsed().as_secs() < 30, "{:?}", t.elapsed());
    assert!(!md.is_empty());
}

#[test]
fn hyphen_broken_paragraphs_join() {
    // a list item whose wrapped line the layout made a paragraph of its own
    let a = text_line("- Benefits under a dependent-care assis-", 100.0);
    let b: Vec<W> = text_line("tance program.", 124.0)
        .into_iter()
        .map(|(t, x0, x1, s, y, sp)| (t, x0 + 10.0, x1 + 10.0, s, y, sp))
        .collect();
    let body = format!("{}</block><block>{}", line(&a), line(&b));
    let md = convert(&page(&body, ""));
    assert_eq!(md, "- Benefits under a dependent-care assistance program.");
}

#[test]
fn line_end_hyphens_follow_the_document() {
    let lines = [
        text_line("Hyphenated: dependent-care costs are", 100.0),
        text_line("listed here as the first paragraph text", 112.0),
        text_line("that goes on with a care for dependent-", 124.0),
        text_line("care and a com-", 136.0),
        text_line("puting example, public- and private", 148.0),
        text_line("sector- or division-wide.", 160.0),
    ];
    let body: String = lines.iter().map(|l| line(l)).collect();
    let md = convert(&page(&body, ""));
    assert!(md.contains("for dependent-care and a computing example"), "{md}");
    assert!(md.contains("public- and private sector- or division-wide."), "{md}");
}

#[test]
fn links_become_markdown_links() {
    let body = line(&text_line("See example.org for details and here.", 100.0));
    let links = r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="https://example.org/a b(c)"/><link xMin="200" yMin="88" xMax="240" yMax="103" uri="javascript:alert(1)"/>"#;
    let md = convert(&page(&body, links));
    assert_eq!(md, "[See example.org](https://example.org/a%20b%28c%29) for details and here.");
    for bad in
        ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "JaVaScRiPt:x", "/relative", "vbscript:x"]
    {
        let l = format!(r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="{bad}"/>"#);
        let md = convert(&page(&body, &l));
        assert_eq!(md, "See example.org for details and here.", "{bad}");
    }
    let l = r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="MAILTO:a@b.org"/>"#;
    assert_eq!(convert(&page(&body, l)), "[See example.org](MAILTO:a@b.org) for details and here.");
    // a URI that tries to close the link and start another stays inside it
    let l = r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="https://x.org/)[a](javascript:b"/>"#;
    assert_eq!(
        convert(&page(&body, l)),
        "[See example.org](https://x.org/%29%5Ba%5D%28javascript:b) for details and here."
    );
    // too long
    let l = format!(r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="https://x.org/{}"/>"#, "a".repeat(3000));
    assert_eq!(convert(&page(&body, &l)), "See example.org for details and here.");
}

/// One conversion per marker option.
fn each_marker_option() -> [(&'static str, Options); 3] {
    [
        ("markers", Options { markers: true, ..Options::default() }),
        ("table_markers", Options { table_markers: true, ..Options::default() }),
        ("page_markers", Options { page_markers: true, ..Options::default() }),
    ]
}

fn assert_no_seal(md: &str) {
    assert!(!md.chars().any(|c| ('\u{F0000}'..='\u{FFFFD}').contains(&c)), "{md:?}");
}

#[test]
fn links_survive_the_marker_options() {
    // a link annotation over the first two words; the text itself spells another link
    let body = line(&text_line("See example.org for details and [here](https://text.example/x) now.", 100.0));
    let links = r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="https://example.org/a b(c)"/>"#;
    let mail = r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="MAILTO:a@b.org"/>"#;
    for (name, o) in each_marker_option() {
        let md = convert_with(&page(&body, links), &o);
        assert_no_seal(&md);
        assert!(md.contains("[See example.org](https://example.org/a%20b%28c%29) for details"), "{name}: {md}");
        // only the annotation's link is one: the text's is still broken
        assert!(md.contains("[here]\u{200b}(https://text.example/x) now."), "{name}: {md}");
        assert_eq!(md.matches("](").count(), 1, "{name}: {md}");
        let md = convert_with(&page(&body, mail), &o);
        assert_no_seal(&md);
        assert!(md.contains("[See example.org](MAILTO:a@b.org) for details"), "{name}: {md}");
    }
}

#[test]
fn a_link_that_could_be_a_path_stays_broken_beside_markers() {
    // `http:` or `https:` without `//` is a relative reference on an http(s) page, and a
    // renderer decodes `%2D`: beside markers such a link could name one of the document's images
    let body = line(&text_line("See example.org for details and here.", 100.0));
    for uri in ["http:images/page%2D0001/image-001.webp", "https:/images/page%2D0001/image-001.webp", "HTTPS:x"] {
        let l = format!(r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="{uri}"/>"#);
        // without a marker option the link is written as before
        assert_eq!(convert(&page(&body, &l)), format!("[See example.org]({uri}) for details and here."), "{uri}");
        for (name, o) in each_marker_option() {
            let md = convert_with(&page(&body, &l), &o);
            assert_no_seal(&md);
            assert!(md.contains(&format!("[See example.org]\u{200b}({uri}) for details")), "{name} {uri}: {md}");
            assert_eq!(md.matches("](").count(), 0, "{name} {uri}: {md}");
        }
    }
}

#[test]
fn the_text_cannot_make_a_kept_link_an_image() {
    // the text opens an image (`![a\`, `![x` and a code span) right before a linked word, so
    // its `![` would pair with the `](` of the link the converter keeps
    let l = r#"<link xMin="93" yMin="88" xMax="111" yMax="103" uri="https://text.example/t.png"/>"#;
    let glued = line(&[
        ("![a\\", 72.0, 92.0, 10.0, 100.0, false),
        ("b", 92.0, 112.0, 10.0, 100.0, true),
        ("tail", 115.0, 135.0, 10.0, 100.0, true),
    ]);
    let code = line(&[
        ("![x", 72.0, 87.0, 10.0, 100.0, true),
        ("`", 89.0, 91.0, 10.0, 100.0, true),
        ("q`r", 93.0, 111.0, 10.0, 100.0, true),
        ("tail", 115.0, 135.0, 10.0, 100.0, true),
    ]);
    for (name, o) in each_marker_option() {
        let md = convert_with(&page(&glued, l), &o);
        assert!(md.contains("!\u{200b}[a\\[b](https://text.example/t.png) tail"), "{name}: {md}");
        assert!(!md.contains("!["), "{name}: {md}");
        let md = convert_with(&page(&code, l), &o);
        assert!(md.contains("!\u{200b}[x ` [q`r](https://text.example/t.png) tail"), "{name}: {md}");
        assert!(!md.contains("!["), "{name}: {md}");
        // the opener at the end of one page, the link at the start of the next: no page holds
        // an `![` for a caller's join to complete
        let first = line(&text_line("Some words and then ![x `", 100.0));
        let second = line(&[("q`r", 93.0, 111.0, 10.0, 100.0, true), ("tail", 115.0, 135.0, 10.0, 100.0, true)]);
        let two = format!(
            r#"<doc><page width="612" height="792"><flow><block>{first}</block></flow></page><page width="612" height="792">{l}<flow><block>{second}</block></flow></page></doc>"#
        );
        let md = convert_with(&two, &o);
        assert_no_seal(&md);
        assert!(md.contains("[q`r](https://text.example/t.png)"), "{name}: {md}");
        assert!(!md.contains("!["), "{name}: {md}");
    }
}

#[test]
fn a_link_without_a_host_of_its_own_stays_broken_beside_markers() {
    // an empty or dotted host is a path beside the document to some resolvers
    let body = line(&text_line("See example.org for details and here.", 100.0));
    for uri in
        ["https:///images/page%2D0001/image-001.webp", "https://%2e/images/page%2D0001/image-001.webp", "http://"]
    {
        let l = format!(r#"<link xMin="70" yMin="88" xMax="140" yMax="103" uri="{uri}"/>"#);
        assert_eq!(convert(&page(&body, &l)), format!("[See example.org]({uri}) for details and here."), "{uri}");
        for (name, o) in each_marker_option() {
            let md = convert_with(&page(&body, &l), &o);
            assert_no_seal(&md);
            assert_eq!(md.matches("](").count(), 0, "{name} {uri}: {md}");
        }
    }
}

#[test]
fn script_tags_survive_the_marker_options() {
    let body = line(&[
        ("d", 72.0, 77.0, 10.0, 100.0, false),
        ("model", 77.0, 94.0, 7.0, 101.5, true),
        ("and", 97.0, 112.0, 10.0, 100.0, true),
        ("x", 115.0, 120.0, 10.0, 100.0, false),
        ("a", 120.0, 124.0, 7.0, 96.4, true),
        ("then", 127.0, 147.0, 10.0, 100.0, true),
        ("&lt;sup", 150.0, 170.0, 10.0, 100.0, true),
        ("onclick=x&gt;", 173.0, 223.0, 10.0, 100.0, true),
        ("&lt;a", 226.0, 236.0, 10.0, 100.0, true),
        ("href=x&gt;", 239.0, 274.0, 10.0, 100.0, true),
    ]);
    let plain = convert(&page(&body, ""));
    assert_eq!(plain, "d<sub>model</sub> and x<sup>a</sup> then <sup onclick=x> <a href=x>");
    for (name, o) in each_marker_option() {
        let md = convert_with(&page(&body, ""), &o);
        assert_no_seal(&md);
        // the converter's tags as written; a tag with an attribute and any other tag broken
        assert!(
            md.contains("d<sub>model</sub> and x<sup>a</sup> then <\u{200b}sup onclick=x> <\u{200b}a href=x>"),
            "{name}: {md}"
        );
    }
}

#[test]
fn links_leave_layout_and_tables_alone() {
    // the same words with and without a link: the same paragraphs and table, links only in prose
    let mut body = line(&text_line("A short heading line", 80.0));
    for i in 0..3 {
        let base = 100.0 + 14.0 * i as f64;
        body += &line(&[
            ("item", 72.0, 92.0, 10.0, base, true),
            ("12", 200.0, 210.0, 10.0, base, true),
            ("34", 320.0, 330.0, 10.0, base, true),
        ]);
    }
    let plain = convert(&page(&body, ""));
    let l = r#"<link xMin="195" yMin="80" xMax="215" yMax="140" uri="https://example.org"/>"#;
    let linked = convert(&page(&body, l));
    assert_eq!(plain, linked);
}

#[test]
fn filled_form_fields() {
    // the AcroForm sample: a text field right of its label, check boxes left of theirs; the
    // check mark the appearance drew is marked widget="1" and goes
    let body = format!(
        "{}{}{}{}{}",
        line(&[("Full", 72.0, 91.3, 12.0, 97.0, true), ("name:", 94.7, 128.0, 12.0, 97.0, false)]),
        format!("<line>{}</line>", word(&("✓", 74.1, 83.9, 13.0, 152.2, true), r#" widget="1""#)),
        line(
            &text_line("I agree to the terms", 149.0)
                .into_iter()
                .map(|(t, x0, x1, _, y, sp)| (t, x0 + 23.0, x1 + 23.0, 12.0, y, sp))
                .collect::<Vec<_>>()
        ),
        line(
            &text_line("Subscribe to newsletter", 179.0)
                .into_iter()
                .map(|(t, x0, x1, _, y, sp)| (t, x0 + 23.0, x1 + 23.0, 12.0, y, sp))
                .collect::<Vec<_>>()
        ),
        line(
            &text_line("Monthly mail digest", 209.0)
                .into_iter()
                .map(|(t, x0, x1, _, y, sp)| (t, x0 + 23.0, x1 + 23.0, 12.0, y, sp))
                .collect::<Vec<_>>()
        ),
    );
    let fields = concat!(
        r#"<field xMin="150" yMin="82" xMax="400" yMax="102" kind="text" value="Ada Lovelace"/>"#,
        r#"<field xMin="72" yMin="140" xMax="86" yMax="154" kind="checkbox" checked="1"/>"#,
        r#"<field xMin="72" yMin="170" xMax="86" yMax="184" kind="checkbox" checked="0"/>"#,
        r#"<field xMin="72" yMin="200" xMax="86" yMax="214" kind="checkbox" checked="1"/>"#,
    );
    let md = convert(&page(&body, fields));
    assert_eq!(
        md,
        "Full name: Ada Lovelace\n\n- [x] I agree to the terms\n\n- [ ] Subscribe to newsletter\n\n- [x] Monthly mail digest"
    );
}

#[test]
fn a_value_below_its_label_and_a_lone_value() {
    let body =
        format!("{}{}", line(&text_line("Mailing address", 100.0)), line(&text_line("Other text far below", 300.0)));
    let fields = concat!(
        r#"<field xMin="72" yMin="104" xMax="300" yMax="122" kind="text" value="12 Main St"/>"#,
        r#"<field xMin="72" yMin="400" xMax="300" yMax="418" kind="choice" value="Red, Blue"/>"#,
    );
    let md = convert(&page(&body, fields));
    assert!(md.starts_with("Mailing address"), "{md}");
    let a = md.find("12 Main St").unwrap();
    let b = md.find("Other text").unwrap();
    let c = md.find("Red, Blue").unwrap();
    assert!(a < b && b < c, "{md}");
}

#[test]
fn hostile_annotations_are_bounded() {
    // thousands of fields and links on one page: kept to the page caps, linear
    // a huge value and values that try to forge lines and tags (first: the page keeps the
    // first 1,000 fields)
    let mut extra =
        format!(r#"<field xMin="72" yMin="700" xMax="300" yMax="710" kind="text" value="{}"/>"#, "v".repeat(50_000));
    extra += r#"<field xMin="72" yMin="720" xMax="300" yMax="730" kind="text" value="a&#10;b&#13;| c"/>"#;
    extra += r#"<field xMin="72" yMin="740" xMax="300" yMax="750" kind="bogus" value="never"/>"#;
    for i in 0..5000 {
        let y = 100.0 + (i % 50) as f64 * 12.0;
        extra +=
            &format!(r#"<field xMin="300" yMin="{y}" xMax="320" yMax="{}" kind="checkbox" checked="1"/>"#, y + 10.0);
        extra += &format!(r#"<link xMin="72" yMin="{y}" xMax="90" yMax="{}" uri="https://x.org/{i}"/>"#, y + 10.0);
    }
    let body = line(&text_line("Some text", 100.0));
    let t = std::time::Instant::now();
    let md = convert(&page(&body, &extra));
    assert!(t.elapsed().as_secs() < 20);
    assert!(md.matches("[x]").count() <= 1000, "{}", md.matches("[x]").count());
    assert!(!md.contains("never"));
    assert!(
        md.contains(&"v".repeat(1000)) && !md.contains(&"v".repeat(1001)),
        "{}",
        &md[md.len().saturating_sub(300)..]
    );
    assert!(md.contains("a b | c"), "line breaks in a value are spaces");
}

#[test]
fn widget_words_without_records_are_still_dropped_only_when_marked() {
    let body = format!(
        "<line>{}{}</line>",
        word(&("Name:", 72.0, 100.0, 10.0, 100.0, true), ""),
        word(&("typed", 110.0, 140.0, 10.0, 100.0, true), r#" widget="1""#)
    );
    assert_eq!(convert(&page(&body, "")), "Name:");
}

/// A PDF with an AcroForm (a text field, check boxes, a password field), links (https,
/// javascript, an internal destination), superscripts and a hyphen-broken word, through
/// pdftomarkdown (needs the DocSlurp pdftotext).
#[test]
fn end_to_end() {
    use std::path::PathBuf;
    use std::process::Command;
    let Some(exe) = std::env::var_os("PDFTOTEXT").filter(|p| !p.is_empty()).map(PathBuf::from) else {
        toolchain::skip("keep_content", "PDFTOTEXT set to the DocSlurp pdftotext");
        return;
    };
    let content = concat!(
        "BT /F1 12 Tf 72 695 Td (Full name:) Tj ET ",
        "BT /F1 12 Tf 95 643 Td (I agree to the terms) Tj ET ",
        "BT /F1 12 Tf 95 613 Td (Subscribe to newsletter) Tj ET ",
        "BT /F1 12 Tf 72 563 Td (See example.org for details) Tj ET ",
        "BT /F1 12 Tf 72 533 Td (Bad link here) Tj ET ",
        "BT /F1 12 Tf 72 503 Td (Go to page one) Tj ET ",
        "BT /F1 12 Tf 72 473 Td (Training cost 1.0 x 10) Tj /F1 8 Tf 4 Ts (20) Tj /F1 12 Tf 0 Ts ( FLOPs) Tj ET ",
        "BT /F1 12 Tf 72 443 Td (Secret:) Tj ET ",
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 7 0 R 8 0 R 12 0 R] /DR << /Font << /Helv 5 0 R >> >> /DA (/Helv 0 Tf 0 g) >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R] >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len() + 1),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada Lovelace) /F 4 /Rect [150 690 400 710] /P 3 0 R /DA (/Helv 12 Tf 0 g) >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /F 4 /Rect [72 638 86 652] /P 3 0 R >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (news) /V /Off /AS /Off /F 4 /Rect [72 608 86 622] /P 3 0 R >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 558 230 573] /Border [0 0 0] /A << /S /URI /URI (https://example.org) >> >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 528 230 543] /Border [0 0 0] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 498 230 513] /Border [0 0 0] /Dest [3 0 R /XYZ 0 792 0] >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 8192 /T (pw) /V (hunter2) /F 4 /Rect [150 438 400 458] /P 3 0 R /DA (/Helv 12 Tf 0 g) >>".into(),
    ];
    let mut pdf = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for o in offsets {
        tail += &format!("{o:010} 00000 n \n");
    }
    tail += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
    pdf.extend_from_slice(tail.as_bytes());
    let path = std::env::temp_dir().join(format!("keep-content-{}.pdf", std::process::id()));
    std::fs::write(&path, pdf).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pdftomarkdown")).arg(&path).env("PDFTOTEXT", &exe).output().unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let md = String::from_utf8_lossy(&out.stdout);
    assert!(md.contains("Full name: Ada Lovelace"), "{md}");
    assert!(md.contains("- [x] I agree to the terms"), "{md}");
    assert!(md.contains("- [ ] Subscribe to newsletter"), "{md}");
    assert!(md.contains("[See example.org for details](https://example.org)"), "{md}");
    assert!(md.contains("Bad link here") && !md.contains("javascript"), "{md}");
    assert!(md.contains("Go to page one") && !md.contains("](#"), "{md}");
    assert!(md.contains("10²⁰ FLOPs"), "{md}");
    assert!(!md.contains("hunter2"), "a password field's value is never written: {md}");
    assert!(!md.contains('✓') && !md.contains('✔'), "{md}");
}

#[test]
fn a_link_cut_by_a_paragraph_break_stays_plain_text() {
    // one link over the end of a line and the start of the next, then another link
    let lines = |second: f64| {
        let a = format!(
            r#"<link xMin="116" yMin="88" xMax="172" yMax="103" uri="https://a.example/ref"/><link xMin="70" yMin="{}" xMax="133" yMax="{}" uri="https://a.example/ref"/>"#,
            second - 12.0,
            second + 3.0
        );
        let b = format!(
            r#"<link xMin="178" yMin="{}" xMax="242" yMax="{}" uri="https://b.example/"/>"#,
            second - 12.0,
            second + 3.0
        );
        let body = format!(
            "{}</block><block>{}",
            line(&text_line("Ends with a reference", 100.0)),
            line(&text_line("that goes on here. See example.org.", second))
        );
        convert(&page(&body, &(a + &b)))
    };
    // the two lines are separate paragraphs: `](uri)` cannot sit between them
    let md = lines(160.0);
    assert!(md.contains("\n\n"), "{md}");
    assert!(!md.contains("a.example"), "{md}");
    assert!(md.contains("[example.org.](https://b.example/)"), "{md}");
    // lines of one paragraph keep the link over both
    let md = lines(112.0);
    assert!(md.contains("[a reference that goes on](https://a.example/ref)"), "{md}");
}

#[test]
fn scripts_leave_two_column_layout_and_work_unchanged() {
    let mut body = String::new();
    for x in [72., 330.] {
        for i in 0..12 {
            let y = 100. + 14. * i as f64;
            body += &line(&[
                (if x < 300. { "Left" } else { "Right" }, x, x + 24., 10., y, true),
                ("acceleration", x + 28., x + 84., 10., y, true),
                ("in", x + 87., x + 95., 10., y, true),
                ("m/s", x + 98., x + 114., 10., y, false),
                ("2", x + 114., x + 118., 7., y - 3.6, false),
                (".", x + 118., x + 120., 10., y, false),
            ]);
        }
    }
    let xml = page(&body, "");
    let mut params = Params::default();
    let options = Options { tables: TableFormat::Html, table_markers: true, ..Options::default() };
    let (on, formatted) = to_markdown_report_with(&xml, &params, &options);
    params.scripts = false;
    let (off, plain) = to_markdown_report_with(&xml, &params, &options);
    assert!(on[0].contains("m/s²."), "{}", on[0]);
    assert_eq!(on[0].replace('²', "2"), off[0]);
    assert_eq!(formatted.doc_work, plain.doc_work);
}

#[test]
fn a_script_beside_a_link_preserves_both() {
    let body = line(&[
        ("Volume", 72., 105., 10., 100., true),
        ("cm", 110., 120., 10., 100., false),
        ("3", 120., 124., 7., 96.4, true),
    ]);
    let link = r#"<link xMin="72" yMin="88" xMax="105" yMax="103" uri="https://example.org"/>"#;
    assert_eq!(convert(&page(&body, link)), "[Volume](https://example.org) cm³");
}
