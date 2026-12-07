//! Unit tests for the pieces where Python semantics are easiest to get wrong. Expected values
//! were cross-checked against doppler_md.py.

use std::rc::Rc;

use doppler_md::layout::{Budget, Elem, bands, regions, regions_within};
use doppler_md::model::{Line, Word};
use doppler_md::pyc::{self, html_unescape, median, round0, round1};
use doppler_md::tables::{Row, build_grid, gutter_columns, segments};
use doppler_md::{Params, to_markdown};

fn word(x0: f64, x1: f64, y: f64, text: &str) -> Word {
    Word {
        x0,
        y0: y,
        x1,
        y1: y + 10.0,
        text: Rc::from(text),
        bold: false,
        italic: false,
        math_font: false,
        size: 10.0,
        base: y + 8.0,
        space: true,
        color: Rc::from("#000000"),
        glyphs: Default::default(),
        invisible: false,
        shown: None,
        rot: 0,
        link: None,
    }
}

#[test]
fn median_matches_statistics_median() {
    assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(vec![4.0, 1.0, 3.0, 2.0]), 2.5); // mean of the two middle values
    assert_eq!(median(vec![7.0]), 7.0);
    assert!(median(vec![]).is_nan()); // Python raises; NaN compares false everywhere
}

#[test]
fn python_rounding() {
    assert_eq!(round0(2.5), 2.0);
    assert_eq!(round0(3.5), 4.0);
    assert_eq!(round0(-0.5), -0.0);
    assert_eq!(round1(0.25), 0.2);
    assert_eq!(round1(0.75), 0.8);
    assert_eq!(round1(2.45), 2.5); // 2.45 is stored as 2.4500000000000001776...
    assert_eq!(round1(72.25), 72.2);
}

#[test]
fn python_strings() {
    assert_eq!(pyc::strip("\u{1f}\u{a0} x \u{3000}"), "x");
    assert_eq!(pyc::split_count(" a\u{2003}b  c "), 3);
    assert_eq!(pyc::py_float(" 1_000.5 "), Some(1000.5));
    assert_eq!(pyc::py_float("1__0"), None);
    assert_eq!(pyc::py_float("nan"), None);
    assert_eq!(pyc::py_hex(" f"), Some(15));
    assert_eq!(pyc::cp_slice("#\u{e9}0a", 1, 3), "\u{e9}0");
}

#[test]
fn float_fast_path_matches_std_parse() {
    let mut cases: Vec<String> = [
        "0",
        "-0",
        "-0.0",
        "5.",
        "0.000001",
        "254.380000",
        "999999999999999",
        "9999999999999999",
        "0.1234567890123456789",
        "123456789012345.6",
        "-12.5e3",
        ".5",
        "-.5",
        "1.2.3",
        "",
        "-",
        ".",
        "00012.50",
        "1e400",
        "1,5",
        "12a",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    // deterministic pseudo-random decimals of every digit count and point position
    let mut x: u64 = 0x9e3779b97f4a7c15;
    for _ in 0..20000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let digits = 1 + (x % 24) as usize;
        let mut s: String = (0..digits).map(|k| char::from(b'0' + ((x >> (k % 60)) % 10) as u8)).collect();
        let point = ((x >> 40) as usize) % (digits + 2);
        if point <= digits {
            s.insert(point, '.');
        }
        if x & 1 == 1 {
            s.insert(0, '-');
        }
        cases.push(s);
    }
    for s in &cases {
        let want = s.parse::<f64>().ok().filter(|v| v.is_finite());
        let got = pyc::py_float(s);
        assert_eq!(got.map(f64::to_bits), want.map(f64::to_bits), "{s:?}");
    }
}

#[test]
fn unescape_matches_html_module() {
    assert_eq!(html_unescape("a &amp; b &lt;c&gt; &quot;&apos;"), "a & b <c> \"'");
    assert_eq!(html_unescape("&#65;&#x42;&#0;&#128;&#xD800;&#1;"), "AB\u{fffd}\u{20ac}\u{fffd}");
    assert_eq!(html_unescape("&ampx &notit; &zzz;"), "&x ¬it; &zzz;");
}

#[test]
fn rtl_line_reads_right_to_left_keeping_ltr_runs() {
    // visual order: [shalom] [2026] [x] [olam]
    let words = vec![
        word(10.0, 30.0, 0.0, "שלום"),
        word(35.0, 55.0, 0.0, "2026"),
        word(60.0, 65.0, 0.0, "x"),
        word(70.0, 90.0, 0.0, "עולם"),
    ];
    let line = Line::new(words, 0, 0);
    assert!(line.rtl());
    assert_eq!(line.text(), "עולם 2026 x שלום");
    // ",28" drawn left of a number in a right-to-left line reads "28,"
    let line = Line::new(vec![word(10.0, 30.0, 0.0, ",28"), word(35.0, 55.0, 0.0, "מספר")], 0, 0);
    assert_eq!(line.text(), "מספר 28,");
    // a mostly Latin line stays left to right
    let line = Line::new(vec![word(10.0, 30.0, 0.0, "hello"), word(35.0, 55.0, 0.0, "שלום")], 0, 0);
    assert!(!line.rtl());
    assert_eq!(line.text(), "hello שלום");
}

fn elem(x0: f64, x1: f64, y0: f64, y1: f64, line: usize) -> Elem {
    Elem { line: Some(line), table: 0, x0, x1, y0, y1 }
}

#[test]
fn bands_split_where_nothing_overlaps() {
    // boxes overlap by less than 20% of their height: still separate bands
    let es = vec![
        elem(0.0, 10.0, 0.0, 10.0, 0),
        elem(20.0, 30.0, 1.0, 11.0, 1),
        elem(0.0, 10.0, 9.0, 19.0, 2),
        elem(0.0, 10.0, 30.0, 40.0, 3),
    ];
    let b = bands(&es);
    let ids: Vec<Vec<usize>> = b.iter().map(|band| band.iter().map(|e| e.line.unwrap()).collect()).collect();
    assert_eq!(ids, vec![vec![0, 1], vec![2], vec![3]]);
}

fn prose_line(x0: f64, x1: f64, y: f64) -> Rc<Line> {
    let n = 6;
    let step = (x1 - x0) / n as f64;
    let words = (0..n).map(|k| word(x0 + k as f64 * step, x0 + (k + 1) as f64 * step - 3.0, y, "word")).collect();
    Rc::new(Line::new(words, 0, 0))
}

#[test]
fn gutter_follows_columns_and_narrows() {
    // three two-column bands; the third left line reaches into the gutter (300 -> 312), which
    // narrows it but keeps it wider than column_gutter x body; then a full-width line.
    let mut lines = Vec::new();
    let mut es = Vec::new();
    for (k, y) in [100.0, 112.0, 124.0].into_iter().enumerate() {
        let lx1 = if k == 2 { 312.0 } else { 300.0 };
        lines.push(prose_line(72.0, lx1, y));
        lines.push(prose_line(330.0, 560.0, y));
    }
    lines.push(prose_line(72.0, 560.0, 140.0));
    for (i, l) in lines.iter().enumerate() {
        es.push(elem(l.x0, l.x1, l.y0, l.y1, i));
    }
    let p = Params::default();
    let got: Vec<Vec<usize>> =
        regions(&es, &lines, 10.0, &p, 0).iter().map(|r| r.iter().map(|e| e.line.unwrap()).collect()).collect();
    assert_eq!(got, vec![vec![0, 2, 4], vec![1, 3, 5], vec![6]]);

    // reaching to 325 leaves a 5pt gutter: the run stops above that band, and two bands with
    // two lines a side are still a column split
    let mut lines2 = lines.clone();
    lines2[4] = prose_line(72.0, 325.0, 124.0);
    let mut es2 = es.clone();
    es2[4] = elem(lines2[4].x0, lines2[4].x1, lines2[4].y0, lines2[4].y1, 4);
    let got: Vec<Vec<usize>> =
        regions(&es2, &lines2, 10.0, &p, 0).iter().map(|r| r.iter().map(|e| e.line.unwrap()).collect()).collect();
    assert_eq!(got, vec![vec![0, 2], vec![1, 3], vec![4, 5, 6]]);
}

#[test]
fn staggered_columns_read_down_each_column() {
    // a definition list in two columns whose lines never share a band: the right column starts
    // most of a line lower, so every band holds one line and none has a gutter of its own. A
    // full-width heading above, and a footer with a page number far below the columns.
    let mut lines = vec![prose_line(72.0, 560.0, 80.0)];
    for k in 0..6 {
        lines.push(prose_line(72.0, 250.0, 100.0 + 16.0 * k as f64));
    }
    for k in 0..6 {
        lines.push(prose_line(320.0, 500.0, 108.0 + 16.0 * k as f64));
    }
    lines.push(prose_line(72.0, 240.0, 700.0));
    lines.push(prose_line(530.0, 550.0, 700.0));
    let es: Vec<Elem> = lines.iter().enumerate().map(|(i, l)| elem(l.x0, l.x1, l.y0, l.y1, i)).collect();
    let ids = |p: &Params| -> Vec<Vec<usize>> {
        regions(&es, &lines, 10.0, p, 0).iter().map(|r| r.iter().map(|e| e.line.unwrap()).collect()).collect()
    };
    let p = Params::default();
    assert_eq!(ids(&p), vec![vec![0], vec![1, 2, 3, 4, 5, 6], vec![7, 8, 9, 10, 11, 12], vec![13, 14]]);
    // with the search off the lines interleave by height, as before
    let mut off = Params::default();
    off.column_stagger_window = 0.0;
    let flat: Vec<usize> = ids(&off).into_iter().flatten().collect();
    assert_eq!(&flat[1..5], &[1, 7, 2, 8]);
    // two lines a side are too few to call columns (a letter's address beside its date)
    let few: Vec<Elem> = [0usize, 1, 2, 7, 8].iter().map(|&i| es[i]).collect();
    let got: Vec<Vec<usize>> =
        regions(&few, &lines, 10.0, &p, 0).iter().map(|r| r.iter().map(|e| e.line.unwrap()).collect()).collect();
    assert_eq!(got, vec![vec![0, 1, 7, 2, 8]]);
    // staggered lines that run into rows across the gutter are a table's header (a label
    // column beside column heads): no split
    let mut rows = es[..13].to_vec();
    let mut row_lines = lines[..13].to_vec();
    for k in 0..3 {
        let y = 210.0 + 16.0 * k as f64;
        for (x0, x1) in [(72.0, 250.0), (320.0, 500.0)] {
            let l = prose_line(x0, x1, y);
            rows.push(elem(l.x0, l.x1, l.y0, l.y1, row_lines.len()));
            row_lines.push(l);
        }
    }
    let got = regions(&rows, &row_lines, 10.0, &p, 0);
    assert!(
        got.iter().all(|r| !(r.len() == 6 && r.iter().all(|e| e.line.unwrap() >= 1 && e.line.unwrap() <= 6))),
        "{got:?}"
    );
}

#[test]
fn region_recursion_is_capped() {
    // deeply nested gutters: recursion stops at the cap without overflowing the stack
    let mut lines = Vec::new();
    let mut es = Vec::new();
    for col in 0..64 {
        for row in 0..4 {
            let x0 = col as f64 * 40.0;
            let l = prose_line(x0, x0 + 20.0, row as f64 * 12.0);
            es.push(elem(l.x0, l.x1, l.y0, l.y1, lines.len()));
            lines.push(l);
        }
    }
    let r = regions(&es, &lines, 10.0, &Params::default(), 0);
    assert_eq!(r.iter().map(Vec::len).sum::<usize>(), es.len());
}

fn row(base: f64, cells: &[(f64, f64, &str)]) -> Row {
    let cells: Vec<Rc<Line>> =
        cells.iter().map(|&(a, b, t)| Rc::new(Line::new(vec![word(a, b, base - 8.0, t)], 0, 0))).collect();
    let multi = cells.len() >= 2;
    Row { base, ids: vec![], cells, size: 10.0, multi, last: base, wraps: vec![], leader: None }
}

#[test]
fn table_grid_from_gutters() {
    let p = Params::default();
    let rows = vec![
        row(10.0, &[(72.0, 100.0, "Item"), (240.0, 260.0, "Qty"), (360.0, 390.0, "Price")]),
        row(24.0, &[(72.0, 110.0, "Widget"), (240.0, 250.0, "12"), (360.0, 380.0, "4.50")]),
        row(38.0, &[(72.0, 110.0, "Gadget"), (240.0, 245.0, "7"), (360.0, 385.0, "11.25")]),
        // a continuation line in the first column only, close under the row above
        row(45.0, &[(72.0, 105.0, "(blue)")]),
    ];
    let cols = gutter_columns(&rows, &p);
    assert_eq!(cols, vec![(72.0, 110.0), (240.0, 260.0), (360.0, 390.0)]);
    let grid = build_grid(&rows, &cols, &p);
    assert_eq!(
        grid.rows,
        vec![vec!["Item", "Qty", "Price"], vec!["Widget", "12", "4.50"], vec!["Gadget (blue)", "7", "11.25"],]
    );
    // the kept column intervals travel with the rows (for header lines above the table)
    assert_eq!(grid.cols, cols);
}

#[test]
fn booktabs_wrapped_word_does_not_create_a_column() {
    let mut source = String::from(
        r##"<doc><page width="600" height="620">
        <rule xMin="40" yMin="175" xMax="385" yMax="175" color="#000000"/>
        <rule xMin="40" yMin="204" xMax="385" yMax="204" color="#000000"/>
        <rule xMin="40" yMin="340" xMax="385" yMax="340" color="#000000"/>
        <flow><block>"##,
    );
    let rows = [
        (194., &[(60., "Name"), (150., "Note"), (310., "Score")][..]),
        (225., &[(60., "A"), (150., "Alpha"), (310., "12")][..]),
        (261., &[(60., "B"), (150., "Beta and"), (310., "32")][..]),
        (276., &[(150., "|"), (241., "Gamma")][..]),
        (311., &[(60., "C"), (150., "Delta"), (310., "42")][..]),
    ];
    for (baseline, cells) in rows {
        source.push_str("<line>");
        for &(x, word) in cells {
            source.push_str(&format!(
                "<word xMin=\"{x}\" xMax=\"{}\" yMin=\"{}\" yMax=\"{}\" fontName=\"Helvetica\" fontSize=\"12\" baseline=\"{baseline}\">{word}</word>",
                x + word.len() as f64 * 6., baseline - 8., baseline + 3.,
            ));
        }
        source.push_str("</line>");
    }
    source.push_str("</block></flow></page></doc>");
    let markdown = to_markdown(&source, &Params::default()).join("\n");
    assert!(markdown.contains("| Name | Note | Score |"), "{markdown}");
    assert!(markdown.contains(r"| B | Beta and \| Gamma | 32 |"), "{markdown}");
}

#[test]
fn stacked_math_numerals_do_not_split_a_table_row() {
    use doppler_md::model::parse;
    use doppler_md::tables::visual_rows;

    let params = Params::default();
    let cols = [(10., 70.), (100., 170.), (200., 270.)];
    let data = [
        (20., &[(10., "Formula"), (100., "Ratio"), (200., "Limit")][..]),
        (45., &[(10., "A"), (100., "12"), (200., "9")][..]),
        (52., &[(100., "4"), (200., "2")][..]),
        (75., &[(10., "B"), (100., "34"), (200., "7")][..]),
    ];
    for (font, expected) in [("ABCDEF+CMMI10", 3), ("Helvetica", 4)] {
        let mut source = String::from("<doc><page width=\"300\" height=\"300\"><flow><block>");
        for (baseline, words) in data {
            source.push_str("<line>");
            for &(x, word) in words {
                let name = if baseline == 52. { font } else { "Helvetica" };
                source.push_str(&format!(
                    "<word xMin=\"{x}\" xMax=\"{}\" yMin=\"{}\" yMax=\"{}\" fontName=\"{name}\" fontSize=\"10\" baseline=\"{baseline}\">{word}</word>",
                    x + 20., baseline - 8., baseline + 2.,
                ));
            }
            source.push_str("</line>");
        }
        source.push_str("</block></flow></page></doc>");
        let pages = parse(&source);
        let page = &pages[0];
        let rows = visual_rows(page, &(0..page.lines.len()).collect::<Vec<_>>(), &params);
        let grid = build_grid(&rows, &cols, &params);
        assert_eq!(grid.rows.len(), expected, "{font}: {:?}", grid.rows);
        if expected == 3 {
            assert_eq!(grid.rows[1], ["A", "12 4", "9 2"]);
        }
    }
}

#[test]
fn huge_coordinates_do_not_allocate_by_width() {
    // xMax=1e9 would make Python allocate a billion-slot coverage list; the run-length scan is
    // proportional to the number of words.
    let p = Params::default();
    let rows = vec![
        row(10.0, &[(72.0, 100.0, "a"), (240.0, 1e9, "b")]),
        row(24.0, &[(72.0, 100.0, "c"), (240.0, 1e9, "d")]),
        row(38.0, &[(72.0, 100.0, "e"), (240.0, 1e9, "f")]),
    ];
    let cols = gutter_columns(&rows, &p);
    assert_eq!(cols, vec![(72.0, 100.0), (240.0, 1e9)]);
    let rows = vec![
        row(10.0, &[(-1e300, 0.0, "a"), (240.0, 1e300, "b")]),
        row(24.0, &[(-1e300, 0.0, "c"), (240.0, 1e300, "d")]),
    ];
    assert_eq!(gutter_columns(&rows, &p).len(), 2);
}

#[test]
fn segments_split_at_wide_gaps() {
    let line = Line::new(vec![word(0.0, 20.0, 0.0, "a"), word(23.0, 40.0, 0.0, "b"), word(60.0, 80.0, 0.0, "c")], 0, 0);
    let segs = segments(&line, &Params::default());
    assert_eq!(segs.iter().map(|s| s.text().to_string()).collect::<Vec<_>>(), vec!["a b", "c"]);
}

#[test]
fn hostile_inputs_do_not_panic() {
    let p = Params::default();
    for s in [
        "",
        "<",
        "<page",
        "<page width=\"x\"><line><word xMin=\"1\">t</word></line>",
        "<line><word xMin=\"1\" yMin=\"1\" xMax=\"2\" yMax=\"2\">orphan</word></line>",
        "<page><rule xMin=\"nan\"/><box xMin=\"1\" yMin=\"1\" xMax=\"1e308\" yMax=\"1e308\" color=\"#\u{e9}\"/></page>",
        "<page width=\"1e308\" height=\"-1\"><flow><block><line><word xMin=\"-1e308\" yMin=\"0\" xMax=\"1e308\" yMax=\"1\" fontSize=\"0\">&#99999999999999;&bogus</word></line></block></flow></page>",
        "<page><line><word xMin=\"1\" yMin=\"1\" xMax=\"0\" yMax=\"0\" fontSize=\"-3\" baseline=\"\">\u{5d0}</word></line></line></page>",
    ] {
        let _ = to_markdown(s, &p);
    }
}

#[test]
fn rtl_grid_reverses_columns_only_when_mostly_rtl() {
    use doppler_md::tables::grid_markdown;
    let g =
        |rows: &[&[&str]]| rows.iter().map(|r| r.iter().map(|c| c.to_string()).collect()).collect::<Vec<Vec<String>>>();
    assert_eq!(grid_markdown(&g(&[&["1", "שלום"], &["2", "עולם"]])), "| שלום | 1 |\n| --- | --- |\n| עולם | 2 |");
    // more Latin letters than Hebrew ones: left to right
    assert_eq!(grid_markdown(&g(&[&["one", "שלום"], &["two", "x"]])), "| one | שלום |\n| --- | --- |\n| two | x |");
    // digits alone are neither
    assert_eq!(grid_markdown(&g(&[&["1", "2"]])), "| 1 | 2 |\n| --- | --- |");
}

#[test]
fn py_lower_matches_python() {
    // expected values from Python 3.14 (Unicode 16) str.lower()
    let cases = [
        ("AΣ", "aς"),
        ("ΣA", "σa"),
        ("Σ", "σ"),
        ("A'Σ", "a'ς"),
        ("AΣ'b", "aσ'b"),
        ("İSTANBUL", "i\u{307}stanbul"),
        ("ΟΔΥΣΣΕΥΣ", "οδυσσευς"),
        // Unicode 17 capitals (Rust lowercases them, Python 3.14 does not)
        ("\u{a7ce}\u{a7cf}", "\u{a7ce}\u{a7cf}"),
        ("\u{1e900}", "\u{1e922}"),
        ("ǅ", "ǆ"),
        ("ﬃ", "ﬃ"),
        ("A\u{301}Σ.", "a\u{301}ς."),
        ("ΣΣ", "σς"),
        ("aΣ\u{345}", "aς\u{345}"),
        ("MİXED Case ẞ", "mi\u{307}xed case ß"),
        ("Serif-BoldItalic", "serif-bolditalic"),
    ];
    for (s, want) in cases {
        assert_eq!(doppler_md::pyc::py_lower(s), want, "{s:?}");
    }
}

/// Line ids of each region `regions_within` reads, with the work it charged.
fn staggered_regions(lines: &[Rc<Line>], p: &Params) -> (Vec<Vec<usize>>, u64) {
    let es: Vec<Elem> = lines.iter().enumerate().map(|(i, l)| elem(l.x0, l.x1, l.y0, l.y1, i)).collect();
    let mut budget = Budget::new(1e7);
    let got = regions_within(&es, lines, 10.0, p, 0, &mut budget).expect("within budget");
    (got.iter().map(|r| r.iter().map(|e| e.line.unwrap()).collect()).collect(), budget.used)
}

#[test]
fn alternating_rows_that_never_overlap_stay_in_order() {
    let mut off = Params::default();
    off.column_stagger_window = 0.0;
    let same_as_off = |lines: &[Rc<Line>]| {
        assert_eq!(staggered_regions(lines, &Params::default()).0, staggered_regions(lines, &off).0);
    };
    // a form: each label, then its value a line lower on the right
    let mut form = Vec::new();
    for k in 0..8 {
        let y = 100.0 + 24.0 * k as f64;
        form.push(prose_line(72.0, 180.0, y));
        form.push(prose_line(300.0, 450.0, y + 12.0));
    }
    same_as_off(&form);
    // a chat: messages alternating sides
    let chat: Vec<Rc<Line>> = (0..14)
        .map(|k| {
            let x = if k % 2 == 0 { (72.0, 250.0) } else { (330.0, 520.0) };
            prose_line(x.0, x.1, 100.0 + 20.0 * k as f64)
        })
        .collect();
    same_as_off(&chat);
    // a timeline: a year on the left, its two-line event starting a line lower on the right
    let mut timeline = Vec::new();
    for k in 0..8 {
        let y = 100.0 + 40.0 * k as f64;
        timeline.push(prose_line(72.0, 130.0, y));
        timeline.push(prose_line(300.0, 500.0, y + 14.0));
        timeline.push(prose_line(300.0, 500.0, y + 27.0));
    }
    same_as_off(&timeline);
}

#[test]
fn a_rejected_staggered_run_is_walked_once() {
    // thousands of short lines alternating sides: no columns, and the search must not restart at
    // every band of the run (quadratic work)
    let lines: Vec<Rc<Line>> = (0..3000)
        .map(|k| {
            let x = if k % 2 == 0 { (72.0, 200.0) } else { (300.0, 500.0) };
            prose_line(x.0, x.1, 100.0 + 12.0 * k as f64)
        })
        .collect();
    let mut off = Params::default();
    off.column_stagger_window = 0.0;
    let (on_regions, on_work) = staggered_regions(&lines, &Params::default());
    let (off_regions, off_work) = staggered_regions(&lines, &off);
    assert_eq!(on_regions, off_regions);
    assert!(on_work < 4 * off_work + 100_000, "on {on_work} off {off_work}");
}
