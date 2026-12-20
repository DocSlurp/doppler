//! `Converter::collect_furniture` and `pdftomarkdown --furniture-out FILE`: the lines removed as
//! running headers, footers and page numbers of the pages written, once each, in a JSON Lines
//! file (`doppler-furniture/1`), with the Markdown and report unchanged. The `pdftomarkdown`
//! tests need the DocSlurp pdftotext (`$PDFTOTEXT` or `../../build/utils/pdftotext`) and are
//! skipped (passing) without one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use doppler_md::furniture_lines::{Edge, FurnitureLine, FurnitureLines, MAX_LINE_CHARS, MAX_PAGE_LINES};
use doppler_md::model::Parser;
use doppler_md::{Converter, DocStatsPass, Options, Params, Report, Window};
use serde_json::Value;

mod toolchain;

fn esc(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A `<line>` of one word of size 10 whose box ends at `y` (top-down).
fn line(y: f64, t: &str) -> String {
    format!(
        "<line><word xMin=\"72\" yMin=\"{}\" xMax=\"{}\" yMax=\"{y}\" fontName=\"F\" fontSize=\"10\" baseline=\"{}\">{}</word></line>\n",
        y - 10.0,
        72.0 + 5.0 * t.chars().count() as f64,
        y - 2.0,
        esc(t)
    )
}

/// A page with `margin` lines (top-down y, text) and a few lines of its own body text.
fn page(i: usize, margin: &[(f64, &str)]) -> String {
    let mut s = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    for (y, t) in margin {
        s += &line(*y, t);
    }
    for k in 0..4 {
        s += &line(200.0 + 20.0 * k as f64, &format!("Body line {k} of page {i}, with words enough for prose."));
    }
    s += "</block>\n</flow>\n</page>\n";
    s
}

/// A document of `n` pages, each with the running header `head` and its page number.
fn doc(n: usize, head: &str) -> Vec<String> {
    (0..n).map(|i| page(i, &[(40.0, head), (770.0, &(i + 1).to_string())])).collect()
}

fn converted(pages: &[String], win: Window, o: Options, collect: bool) -> (Vec<String>, Report) {
    let p = Params::default();
    let mut conv = Converter::with(&p, o, win);
    if collect {
        conv.collect_furniture();
    }
    let mut parser = Parser::new();
    let mut out = Vec::new();
    let text = format!("<doc>\n{}</doc>\n", pages.concat());
    parser.push(&text, &mut |pg| conv.push(pg, &mut |_, md| out.push(md)));
    let parse = parser.finish(&mut |pg| conv.push(pg, &mut |_, md| out.push(md)));
    let report = conv.finish(parse, &mut |_, md| out.push(md));
    (out, report)
}

fn lines(report: &Report) -> &FurnitureLines {
    report.furniture.as_ref().expect("collected")
}

fn fl(page: u32, edge: Edge, text: &str) -> FurnitureLine {
    FurnitureLine { page, edge, text: text.to_string() }
}

/// The removed lines as (page, text), checked to be unique.
fn unique(f: &FurnitureLines) -> Vec<(u32, String)> {
    let v: Vec<(u32, String)> = f.lines.iter().map(|l| (l.page, l.text.clone())).collect();
    let mut s = v.clone();
    s.sort();
    s.dedup();
    assert_eq!(s.len(), v.len(), "duplicate lines: {v:?}");
    v
}

#[test]
fn a_running_header_on_two_pages_is_kept_for_each_page() {
    let head = "ACME Corp. Quarterly Report Q3 2025";
    let pages = vec![page(0, &[(40.0, head)]), page(1, &[(40.0, head)])];
    let (md, report) = converted(&pages, Window::default(), Options::default(), true);
    let (plain, plain_report) = converted(&pages, Window::default(), Options::default(), false);
    // the Markdown and the report JSON do not change
    assert_eq!(md, plain);
    assert_eq!(report.to_json(), plain_report.to_json());
    assert!(plain_report.furniture.is_none());
    assert!(!md.concat().contains("ACME"), "{md:?}");
    let f = lines(&report);
    assert_eq!(f.lines, vec![fl(1, Edge::Top, head), fl(2, Edge::Top, head)]);
    assert!(!f.truncated);
    assert_eq!(
        f.to_jsonl(),
        "{\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}\n\
         {\"type\":\"line\",\"page\":1,\"edge\":\"top\",\"text\":\"ACME Corp. Quarterly Report Q3 2025\"}\n\
         {\"type\":\"line\",\"page\":2,\"edge\":\"top\",\"text\":\"ACME Corp. Quarterly Report Q3 2025\"}\n\
         {\"type\":\"end\",\"lines\":2,\"truncated\":false}\n"
    );
}

#[test]
fn footers_and_page_numbers_are_bottom_lines() {
    let pages: Vec<String> =
        (0..3).map(|i| page(i, &[(40.0, "Head"), (760.0, "Confidential"), (775.0, &(i + 1).to_string())])).collect();
    let (_, report) = converted(&pages, Window::default(), Options::default(), true);
    let f = lines(&report);
    for n in 1..=3u32 {
        let on: Vec<_> = f.lines.iter().filter(|l| l.page == n).cloned().collect();
        assert_eq!(
            on,
            vec![fl(n, Edge::Top, "Head"), fl(n, Edge::Bottom, "Confidential"), fl(n, Edge::Bottom, &n.to_string())]
        );
    }
}

#[test]
fn caps_lines_per_page_and_characters_per_line() {
    let margin: Vec<(f64, String)> = (0..6)
        .map(|k| (12.0 + 10.0 * k as f64, format!("Top line {k}")))
        .chain((0..6).map(|k| (730.0 + 10.0 * k as f64, format!("Bottom line {k}"))))
        .collect();
    let margin: Vec<(f64, &str)> = margin.iter().map(|(y, t)| (*y, t.as_str())).collect();
    let pages: Vec<String> = (0..3).map(|i| page(i, &margin)).collect();
    let (md, report) = converted(&pages, Window::default(), Options::default(), true);
    assert_eq!(md, converted(&pages, Window::default(), Options::default(), false).0);
    let f = lines(&report);
    assert!(f.truncated);
    for n in 1..=3 {
        assert_eq!(f.lines.iter().filter(|l| l.page == n).count(), MAX_PAGE_LINES);
    }
    // exactly the cap: 8 removed lines a page (4 top, 4 bottom), nothing truncated
    let margin: Vec<(f64, String)> = (0..4)
        .map(|k| (12.0 + 10.0 * k as f64, format!("Top line {k}")))
        .chain((0..4).map(|k| (740.0 + 10.0 * k as f64, format!("Bottom line {k}"))))
        .collect();
    let margin: Vec<(f64, &str)> = margin.iter().map(|(y, t)| (*y, t.as_str())).collect();
    let pages: Vec<String> = (0..3).map(|i| page(i, &margin)).collect();
    let (_, report) = converted(&pages, Window::default(), Options::default(), true);
    let f = lines(&report);
    assert!(!f.truncated);
    for n in 1..=3 {
        assert_eq!(f.lines.iter().filter(|l| l.page == n).count(), MAX_PAGE_LINES);
    }
    assert!(f.to_jsonl().ends_with("{\"type\":\"end\",\"lines\":24,\"truncated\":false}\n"));

    // a line cut at 512 characters, on a character boundary (two-byte characters)
    let long = "\u{e9}".repeat(MAX_LINE_CHARS + 40);
    let pages: Vec<String> = (0..2).map(|i| page(i, &[(40.0, &long)])).collect();
    let (_, report) = converted(&pages, Window::default(), Options::default(), true);
    let f = lines(&report);
    assert!(f.truncated);
    assert_eq!(f.lines.len(), 2);
    assert!(f.lines.iter().all(|l| l.text == "\u{e9}".repeat(MAX_LINE_CHARS)));
    assert!(f.to_jsonl().ends_with("{\"type\":\"end\",\"lines\":2,\"truncated\":true}\n"));
    // exactly 512 characters is not cut
    let exact = "x".repeat(MAX_LINE_CHARS);
    let pages: Vec<String> = (0..2).map(|i| page(i, &[(40.0, &exact)])).collect();
    let (_, report) = converted(&pages, Window::default(), Options::default(), true);
    assert!(!lines(&report).truncated);
}

#[test]
fn caps_lines_per_document() {
    let margin: Vec<String> = (0..8).map(|k| format!("H{k}")).collect();
    let margin: Vec<(f64, &str)> =
        margin.iter().enumerate().map(|(k, t)| (12.0 + 7.0 * k as f64, t.as_str())).collect();
    let pages: Vec<String> = (0..2501).map(|i| page(i, &margin)).collect();
    // 2,500 pages of 8 removed lines: exactly 20,000, nothing truncated
    let (_, report) = converted(&pages[..2500], Window::furniture(Some(2)), Options::default(), true);
    let f = lines(&report);
    assert_eq!(f.lines.len(), doppler_md::furniture_lines::MAX_DOC_LINES);
    assert!(!f.truncated);
    assert!(f.to_jsonl().ends_with("{\"type\":\"end\",\"lines\":20000,\"truncated\":false}\n"));
    // 2,501 pages: 20,008, past the 20,000 cap
    let (_, report) = converted(&pages, Window::furniture(Some(2)), Options::default(), true);
    let f = lines(&report);
    assert_eq!(f.lines.len(), doppler_md::furniture_lines::MAX_DOC_LINES);
    assert!(f.truncated);
    assert_eq!(f.lines.last().unwrap().page, 2500);
    assert!(f.to_jsonl().ends_with("{\"type\":\"end\",\"lines\":20000,\"truncated\":true}\n"));
}

#[test]
fn text_is_escaped_to_ascii() {
    let head = "Soci\u{e9}t\u{e9} G\u{e9}n\u{e9}rale \u{2014} \u{65e5}\u{672c} <a&b> \"q\" back\\slash \u{1d538}";
    let pages = vec![page(0, &[(40.0, head)]), page(1, &[(40.0, head)])];
    let (_, report) = converted(&pages, Window::default(), Options::default(), true);
    let jsonl = lines(&report).to_jsonl();
    assert!(jsonl.is_ascii(), "{jsonl}");
    assert!(jsonl.contains(
        "Soci\\u00e9t\\u00e9 G\\u00e9n\\u00e9rale \\u2014 \\u65e5\\u672c \\u003ca\\u0026b\\u003e \\u0022q\\u0022 back\\u005cslash \\ud835\\udd38"
    ));
    let parsed: Vec<Value> = jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(parsed[1]["text"], head);
    assert_eq!(parsed[2]["text"], head);
}

#[test]
fn a_range_with_context_writes_only_its_pages() {
    let pages = doc(10, "Running head");
    for o in [Options::default(), Options { markers: true, ..Options::default() }] {
        // pages 4 to 6 with two context pages either side: pages 2 to 8 read
        let win = Window { furniture: Some(2), skip: 2, emit: Some(3), after: 2, first_page: 2, ..Window::default() };
        let o = Options { first_page: Some(4), ..o };
        let (md, report) = converted(&pages[1..8], win.clone(), o, true);
        assert_eq!(md.len(), 3);
        let (plain, plain_report) = converted(&pages[1..8], win, o, false);
        assert_eq!(md, plain);
        assert_eq!(report.to_json(), plain_report.to_json());
        let got = unique(lines(&report));
        let want: Vec<(u32, String)> =
            (4..=6).flat_map(|n| [(n, "Running head".to_string()), (n, n.to_string())]).collect();
        assert_eq!(got, want, "markers {}", o.markers);
        // the same lines as those pages of a whole run with the same window
        let (_, whole) = converted(&pages, Window::furniture(Some(2)), Options { first_page: None, ..o }, true);
        let whole: Vec<(u32, String)> =
            unique(lines(&whole)).into_iter().filter(|(p, _)| (4..=6).contains(p)).collect();
        assert_eq!(got, whole);
    }
}

#[test]
fn two_passes_add_each_line_once() {
    let pages = doc(12, "Two-pass head");
    let p = Params::default();
    let o = Options::default();
    let (want_md, want) = converted(&pages, Window::default(), o, true);
    let text = format!("<doc>\n{}</doc>\n", pages.concat());
    let mut stats = DocStatsPass::new(&p, o);
    let mut parser = Parser::new();
    parser.push(&text, &mut |pg| stats.push(pg));
    parser.finish(&mut |pg| stats.push(pg));
    let mut conv = Converter::with_doc_stats(&p, o, Window::default(), stats.finish()).unwrap();
    conv.collect_furniture();
    let mut md = Vec::new();
    let mut parser = Parser::new();
    parser.push(&text, &mut |pg| conv.push(pg, &mut |_, m| md.push(m)));
    let parse = parser.finish(&mut |pg| conv.push(pg, &mut |_, m| md.push(m)));
    let report = conv.finish(parse, &mut |_, m| md.push(m));
    assert_eq!(md, want_md);
    assert_eq!(lines(&report), lines(&want));
    assert_eq!(unique(lines(&report)).len(), 24);
}

#[test]
fn streaming_adds_each_written_page_once() {
    let pages = doc(12, "Streamed head");
    let (_, whole) = converted(&pages, Window::default(), Options::default(), true);
    for w in [0usize, 2, 4] {
        let (md, report) = converted(&pages, Window::furniture(Some(w)), Options::default(), true);
        assert_eq!(md, converted(&pages, Window::furniture(Some(w)), Options::default(), false).0);
        let got = unique(lines(&report));
        if w == 0 {
            // a window of 0 sees one page: page numbers only
            assert_eq!(got, (1..=12).map(|n| (n, n.to_string())).collect::<Vec<_>>());
        } else {
            assert_eq!(lines(&report), lines(&whole), "window {w}");
        }
    }
}

// pdftomarkdown --furniture-out

const PDFTOMARKDOWN: &str = env!("CARGO_BIN_EXE_pdftomarkdown");

fn pdftotext() -> Option<PathBuf> {
    let exe = match std::env::var_os("PDFTOTEXT").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/utils/pdftotext"),
    };
    let usage = Command::new(&exe).arg("-h").output().ok()?;
    let usage = String::from_utf8_lossy(&usage.stderr);
    (usage.contains("-compact-layout") && usage.contains("-max-memory")).then_some(exe)
}

fn need_pdftotext() -> Option<PathBuf> {
    let exe = pdftotext();
    if exe.is_none() {
        toolchain::skip("furniture_out", "the DocSlurp pdftotext (PDFTOTEXT)");
    }
    exe
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("pdftomarkdown-furniture-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The names in the folder, sorted (temporary files included).
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A PDF of `pages` pages (Helvetica, WinAnsi), each with the running header `head` (PDF
/// string syntax), a heading, a paragraph and its page number at the foot.
fn pdf(head: &str, pages: usize) -> Vec<u8> {
    pdf_with_body(head, pages, "")
}

fn pdf_with_body(head: &str, pages: usize, body: &str) -> Vec<u8> {
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut kids = Vec::new();
    for i in 0..pages {
        let mut c = format!("BT /F1 9 Tf 72 760 Td ({head}) Tj ET\n");
        c += &format!("BT /F1 18 Tf 72 720 Td (Section {}) Tj ET\n", i + 1);
        c += &format!("BT /F1 11 Tf 72 690 Td (These are the notes of page {} of the handbook.) Tj ET\n", i + 1);
        c += &format!("BT /F1 9 Tf 300 40 Td ({}) Tj ET\n", i + 1);
        c += body;
        let content = objects.len() + 1;
        objects.push(format!("<< /Length {} >>\nstream\n{c}endstream", c.len()));
        kids.push(objects.len() + 1);
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content} 0 R >>"
        ));
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {pages} >>",
        kids.iter().map(|k| format!("{k} 0 R")).collect::<Vec<_>>().join(" ")
    );
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    let mut tail = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for o in offsets {
        tail += &format!("{o:010} 00000 n \n");
    }
    tail += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1);
    out.extend_from_slice(tail.as_bytes());
    out
}

fn run(pdftotext: &Path, args: &[&Path], flags: &[&str]) -> Output {
    Command::new(PDFTOMARKDOWN)
        .args(flags)
        .args(args)
        .env("PDFTOTEXT", pdftotext)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Converts `input` with `flags`, with and without `--furniture-out`: (stdout, file contents).
/// Asserts that stdout, stderr (with `--report`) and the exit status are the same either way.
fn both(exe: &Path, dir: &Scratch, input: &Path, flags: &[&str], name: &str) -> (Vec<u8>, String) {
    let out = dir.path(name);
    let mut with: Vec<&str> = flags.to_vec();
    with.extend(["--report", "--furniture-out", out.to_str().unwrap()]);
    let mut without: Vec<&str> = flags.to_vec();
    without.push("--report");
    let a = run(exe, &[input], &with);
    let b = run(exe, &[input], &without);
    assert!(a.status.success(), "{}", String::from_utf8_lossy(&a.stderr));
    assert_eq!(a.status.code(), b.status.code());
    assert_eq!(a.stdout, b.stdout, "{flags:?}: the Markdown changed");
    assert_eq!(a.stderr, b.stderr, "{flags:?}: the report changed");
    (a.stdout, std::fs::read_to_string(&out).unwrap())
}

fn parse(jsonl: &str) -> (Vec<(u64, String, String)>, Value) {
    assert!(jsonl.is_ascii());
    let v: Vec<Value> = jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(v[0], serde_json::json!({"type": "header", "schema": "doppler-furniture/1"}));
    let end = v.last().unwrap().clone();
    assert_eq!(end["type"], "end");
    let lines: Vec<_> = v[1..v.len() - 1]
        .iter()
        .map(|l| {
            assert_eq!(l["type"], "line");
            (
                l["page"].as_u64().unwrap(),
                l["edge"].as_str().unwrap().to_string(),
                l["text"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(end["lines"].as_u64().unwrap() as usize, lines.len());
    (lines, end)
}

fn expect(pages: impl Iterator<Item = u64>, head: &str) -> Vec<(u64, String, String)> {
    pages.flat_map(|n| [(n, "top".to_string(), head.to_string()), (n, "bottom".to_string(), n.to_string())]).collect()
}

#[test]
fn pdftomarkdown_writes_the_removed_lines_and_the_same_markdown() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("two");
    let input = dir.path("two.pdf");
    std::fs::write(&input, pdf("Acme Corp. 10-K 2025", 2)).unwrap();
    let (md, file) = both(&exe, &dir, &input, &[], "two.jsonl");
    assert!(!String::from_utf8_lossy(&md).contains("Acme"));
    let (lines, end) = parse(&file);
    assert_eq!(lines, expect(1..=2, "Acme Corp. 10-K 2025"));
    assert_eq!(end["truncated"], false);
    // only the file: no temporary file is left beside it
    assert_eq!(dir.names(), ["two.jsonl", "two.pdf"]);
    // an existing file is replaced
    let (_, again) = both(&exe, &dir, &input, &["--page-markers"], "two.jsonl");
    assert_eq!(again, file);

    // non-ASCII text, escaped (WinAnsi \351 is e acute)
    let input = dir.path("accents.pdf");
    std::fs::write(&input, pdf("Soci\\351t\\351 G\\351n\\351rale", 2)).unwrap();
    let (_, file) = both(&exe, &dir, &input, &["--html"], "accents.jsonl");
    assert!(file.contains("Soci\\u00e9t\\u00e9 G\\u00e9n\\u00e9rale"), "{file}");
    assert_eq!(parse(&file).0, expect(1..=2, "Soci\u{e9}t\u{e9} G\u{e9}n\u{e9}rale"));
}

#[test]
fn pdftomarkdown_ranges_streams_and_two_passes_write_each_page_once() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("modes");
    let input = dir.path("eight.pdf");
    std::fs::write(&input, pdf("Field Manual", 8)).unwrap();
    let head = "Field Manual";
    let (_, whole) = both(&exe, &dir, &input, &[], "whole.jsonl");
    assert_eq!(parse(&whole).0, expect(1..=8, head));
    // two passes (forced by a small --spill-pages): the same file, no duplicates
    let (_, spilled) = both(&exe, &dir, &input, &["--spill-pages", "1"], "spill.jsonl");
    assert_eq!(spilled, whole);
    for flags in [&["--stream"][..], &["--window", "2"], &["--stream", "--markers"]] {
        let (_, f) = both(&exe, &dir, &input, flags, "stream.jsonl");
        assert_eq!(f, whole, "{flags:?}");
    }
    // a range with context: pages 3 and 4 only
    for flags in [&["--stream", "-f", "3", "-l", "4"][..], &["--stream", "--markers", "-f", "3", "-l", "4"]] {
        let (_, f) = both(&exe, &dir, &input, flags, "range.jsonl");
        assert_eq!(parse(&f).0, expect(3..=4, head), "{flags:?}");
    }
}

#[test]
fn pdftomarkdown_leaves_no_file_when_the_conversion_fails() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("fail");
    let broken = dir.path("broken.pdf");
    std::fs::write(&broken, b"%PDF-1.4\nthis is not a PDF\n").unwrap();
    let out = dir.path("broken.jsonl");
    let r = run(&exe, &[&broken], &["--furniture-out", out.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(1));
    assert_eq!(dir.names(), ["broken.pdf"]);
    // usage errors
    let good = dir.path("good.pdf");
    std::fs::write(&good, pdf("Head", 2)).unwrap();
    for flags in [&["--estimate-body", "--furniture-out", out.to_str().unwrap()][..], &["--furniture-out"]] {
        let r = run(&exe, &[&good], flags);
        assert_eq!(r.status.code(), Some(2), "{flags:?}");
    }
    // the input is never the output
    let r = run(&exe, &[&good], &["--furniture-out", good.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(2));
    assert_eq!(std::fs::read(&good).unwrap(), pdf("Head", 2));
}

fn batch_results(exe: &Path, manifest: &Path, lines: &[Value]) -> Vec<Value> {
    std::fs::write(manifest, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let r = run(exe, &[], &["--batch", manifest.to_str().unwrap()]);
    String::from_utf8(r.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn a_batch_takes_furniture_out_per_file() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("batch");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Batch head", 3)).unwrap();
    std::fs::create_dir(dir.path("sub")).unwrap();
    std::fs::create_dir(dir.path("real")).unwrap();
    std::os::unix::fs::symlink(dir.path("real"), dir.path("link")).unwrap();
    let (md, single) = both(&exe, &dir, &input, &[], "single.jsonl");
    let manifest = dir.path("manifest.jsonl");
    let p = |n: &str| dir.path(n).to_str().unwrap().to_string();
    let results = batch_results(
        &exe,
        &manifest,
        &[
            serde_json::json!({"input": input, "output": p("a.md"), "furniture_out": p("a.jsonl")}),
            // the Markdown's own output, however the option or the path is spelled
            serde_json::json!({"input": input, "output": p("b.md"), "furniture_out": p("b.md")}),
            serde_json::json!({"input": input, "output": p("c.md"), "args": ["--furniture-out", p("c.md")]}),
            serde_json::json!({"input": input, "output": p("d.md"), "furniture-out": p("d.md")}),
            serde_json::json!({"input": input, "output": p("e.md"), "furniture_out": p("sub/../e.md")}),
            serde_json::json!({"input": input, "output": p("sub/../f.md"), "furniture_out": p("f.md")}),
            // the output reached through a symbolic link to FILE's folder (the Markdown is
            // written following it), and FILE through one (refused as a link)
            serde_json::json!({"input": input, "output": p("link/g.md"), "furniture_out": p("real/g.md")}),
            serde_json::json!({"input": input, "output": p("real/h.md"), "furniture_out": p("link/h.md")}),
        ],
    );
    assert_eq!(results[1]["status"], "ok", "{results:?}");
    assert_eq!(std::fs::read(dir.path("a.md")).unwrap(), md);
    assert_eq!(std::fs::read_to_string(dir.path("a.jsonl")).unwrap(), single);
    for (k, name) in ["b.md", "c.md", "d.md", "e.md", "f.md", "real/g.md", "real/h.md"].iter().enumerate() {
        let r = &results[k + 2];
        assert_eq!((&r["status"], &r["exit_code"]), (&Value::from("failed"), &Value::from(2)), "{name}: {r}");
        assert!(r["messages"].to_string().contains("--furniture-out"), "{r}");
        assert!(!dir.path(name).exists(), "{name}");
    }
    assert_eq!(dir.names(), ["a.jsonl", "a.md", "a.pdf", "link", "manifest.jsonl", "real", "single.jsonl", "sub"]);
    assert_eq!(std::fs::read_dir(dir.path("real")).unwrap().count(), 0);
    // not on the batch's command line: it names one file's output
    let r = run(
        &exe,
        &[],
        &["--furniture-out", dir.path("x.jsonl").to_str().unwrap(), "--batch", manifest.to_str().unwrap()],
    );
    assert_eq!(r.status.code(), Some(2));
}

#[test]
fn a_batch_publishes_furniture_only_with_its_markdown() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("batch-order");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Batch head", 2)).unwrap();
    // the Markdown cannot be renamed over a folder: the conversion fails, and no furniture
    // file is published
    std::fs::create_dir(dir.path("out.md")).unwrap();
    let p = |n: &str| dir.path(n).to_str().unwrap().to_string();
    let results = batch_results(
        &exe,
        &dir.path("manifest.jsonl"),
        &[serde_json::json!({"input": input, "output": p("out.md"), "furniture_out": p("out.jsonl")})],
    );
    assert_eq!(results[1]["status"], "failed", "{results:?}");
    assert_eq!(dir.names(), ["a.pdf", "manifest.jsonl", "out.md"]);
}

#[test]
fn other_outputs_stdout_and_links_are_refused() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("alias");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Alias head", 2)).unwrap();
    let out = dir.path("out.jsonl");
    // stdout redirected to FILE: refused, FILE keeps what the shell left (empty)
    let r = Command::new(PDFTOMARKDOWN)
        .args(["--furniture-out", out.to_str().unwrap()])
        .arg(&input)
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&out).unwrap())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(String::from_utf8_lossy(&r.stderr).contains("standard output"));
    assert_eq!(std::fs::read(&out).unwrap(), b"");
    std::fs::remove_file(&out).unwrap();
    // stderr redirected to FILE: refused, and the refusal itself is what lands there
    let r = Command::new(PDFTOMARKDOWN)
        .args(["--report", "--furniture-out", out.to_str().unwrap()])
        .arg(&input)
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .stderr(std::fs::File::create(&out).unwrap())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2));
    let logged = String::from_utf8_lossy(&std::fs::read(&out).unwrap()).to_string();
    assert!(logged.contains("standard error") && !logged.contains("doppler-furniture"), "{logged}");
    std::fs::remove_file(&out).unwrap();
    // the page facts file, spelled differently
    let facts = dir.path("facts.jsonl");
    let alias = format!("{}/./facts.jsonl", dir.0.display());
    let r = run(&exe, &[&input], &["--page-facts", facts.to_str().unwrap(), "--furniture-out", &alias]);
    assert_eq!(r.status.code(), Some(2));
    // the input through a hard link
    std::fs::hard_link(&input, dir.path("link.pdf")).unwrap();
    let r = run(&exe, &[&input], &["--furniture-out", dir.path("link.pdf").to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(2));
    assert_eq!(std::fs::read(&input).unwrap(), pdf("Alias head", 2));
    // a symbolic link in the folder path, or as FILE: refused, nothing written through it
    std::fs::create_dir(dir.path("target")).unwrap();
    std::os::unix::fs::symlink(dir.path("target"), dir.path("via")).unwrap();
    std::os::unix::fs::symlink(dir.path("target/x.jsonl"), dir.path("leaf.jsonl")).unwrap();
    for f in [dir.path("via/f.jsonl"), dir.path("leaf.jsonl")] {
        let r = run(&exe, &[&input], &["--furniture-out", f.to_str().unwrap()]);
        assert_eq!(r.status.code(), Some(2), "{f:?}");
    }
    assert_eq!(std::fs::read_dir(dir.path("target")).unwrap().count(), 0);
    assert_eq!(dir.names(), ["a.pdf", "leaf.jsonl", "link.pdf", "target", "via"]);
}

#[test]
fn a_fatal_image_resume_error_publishes_no_furniture() {
    let Some(exe) = need_pdftotext() else { return };
    let regions = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/utils/pdfregions");
    let regions = std::env::var_os("PDFREGIONS_REAL").map(PathBuf::from).unwrap_or(regions);
    if !regions.exists() {
        toolchain::skip("furniture_out", "the real pdfregions (PDFREGIONS_REAL, else ../../build/utils/pdfregions)");
        return;
    }
    let dir = Scratch::new("resume");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Resume head", 2)).unwrap();
    let images = dir.path("images");
    let first = Command::new(PDFTOMARKDOWN)
        .args(["--images-dir", images.to_str().unwrap()])
        .arg(&input)
        .env("PDFTOTEXT", &exe)
        .env("PDFREGIONS", &regions)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(0), "{}", String::from_utf8_lossy(&first.stderr));
    // a resume range past the converted pages: exit 2 after the Markdown was written
    let out = dir.path("out.jsonl");
    let r = Command::new(PDFTOMARKDOWN)
        .args(["--images-resume", images.to_str().unwrap(), "--images-resume-pages", "50-60"])
        .args(["--furniture-out", out.to_str().unwrap()])
        .arg(&input)
        .env("PDFTOTEXT", &exe)
        .env("PDFREGIONS", &regions)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(dir.names(), ["a.pdf", "images"]);

    // FILE inside the images folder: its manifest, a page folder, a folder reached through a
    // link to it (refused as a link); for --images-resume and --images-dir alike
    let manifest = images.join("manifest.jsonl");
    let before = std::fs::read(&manifest).unwrap();
    std::fs::create_dir(images.join("page-0001")).unwrap();
    for (flag, file) in [
        ("--images-resume", manifest.clone()),
        ("--images-resume", images.join("page-0001/f.jsonl")),
        ("--images-dir", manifest.clone()),
        ("--images-dir", images.join("page-0001/f.jsonl")),
    ] {
        let r = Command::new(PDFTOMARKDOWN)
            .args([flag, images.to_str().unwrap(), "--furniture-out", file.to_str().unwrap()])
            .arg(&input)
            .env("PDFTOTEXT", &exe)
            .env("PDFREGIONS", &regions)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(r.status.code(), Some(2), "{flag} {file:?}: {}", String::from_utf8_lossy(&r.stderr));
        assert!(String::from_utf8_lossy(&r.stderr).contains("--furniture-out"), "{flag} {file:?}");
    }
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
    assert_eq!(std::fs::read_dir(images.join("page-0001")).unwrap().count(), 0);
}

#[test]
fn the_page_facts_descriptor_file_is_refused() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("facts-fd");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Facts head", 2)).unwrap();
    let out = dir.path("facts.jsonl");
    std::fs::write(&out, b"kept\n").unwrap();
    // a shell opens descriptor 5 on FILE (std::process cannot without unsafe)
    let r = Command::new("sh")
        .arg("-c")
        .arg(r#"exec "$0" --page-facts-fd 5 --furniture-out "$2" "$1" 5>>"$2""#)
        .arg(PDFTOMARKDOWN)
        .arg(&input)
        .arg(&out)
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(String::from_utf8_lossy(&r.stderr).contains("--page-facts-fd"));
    assert_eq!(std::fs::read(&out).unwrap(), b"kept\n");
    // another file on the descriptor: converted
    let other = dir.path("other.jsonl");
    let r = Command::new("sh")
        .arg("-c")
        .arg(r#"exec "$0" --page-facts-fd 5 --furniture-out "$2" "$1" 5>"$3""#)
        .arg(PDFTOMARKDOWN)
        .arg(&input)
        .arg(&out)
        .arg(&other)
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(0), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(std::fs::read_to_string(&out).unwrap().starts_with("{\"type\":\"header\""));
}

#[test]
fn a_batch_never_replaces_its_results_manifest_or_a_staging_name() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("batch-streams");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Stream head", 2)).unwrap();
    let p = |n: &str| dir.path(n).to_str().unwrap().to_string();
    let manifest = dir.path("m.jsonl");
    let results = dir.path("results.jsonl");
    std::fs::write(
        &manifest,
        format!(
            "{}\n{}\n{}\n",
            serde_json::json!({"input": input, "output": p("ra.md"), "furniture_out": p("results.jsonl")}),
            serde_json::json!({"input": input, "output": p("rb.md"), "furniture_out": p("m.jsonl")}),
            serde_json::json!({"input": input, "output": p("rc.md"), "furniture_out": p("ok.jsonl")}),
        ),
    )
    .unwrap();
    let before = std::fs::read(&manifest).unwrap();
    // the result lines go to a file: the first line may not name it
    let r = Command::new(PDFTOMARKDOWN)
        .args(["--batch", manifest.to_str().unwrap()])
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&results).unwrap())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(1));
    let lines: Vec<Value> =
        std::fs::read_to_string(&results).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines[0]["type"], "header", "{lines:?}");
    for k in [1, 2] {
        assert_eq!(
            (&lines[k]["status"], &lines[k]["exit_code"]),
            (&Value::from("failed"), &Value::from(2)),
            "{lines:?}"
        );
    }
    assert_eq!(lines[3]["status"], "ok");
    assert_eq!(std::fs::read(&manifest).unwrap(), before);
    assert!(!dir.path("ra.md").exists() && !dir.path("rb.md").exists());
    assert!(dir.path("ok.jsonl").exists());

    // an output at FILE's staging name (`.NAME.PID.furniture.part`, PID the batch's: the shell
    // writes the manifest with its own $$ and then execs the batch)
    let staged = dir.path("s.jsonl");
    let script = r#"printf '{"input":"%s","output":"%s/.s.jsonl.%s.furniture.part","furniture_out":"%s/s.jsonl"}\n' "$1" "$2" "$$" "$2" > "$2/m2.jsonl"; exec "$0" --batch "$2/m2.jsonl""#;
    let r = Command::new("sh")
        .args(["-c", script, PDFTOMARKDOWN, input.to_str().unwrap(), dir.0.to_str().unwrap()])
        .env("PDFTOTEXT", &exe)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let lines: Vec<Value> =
        String::from_utf8(r.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((&lines[1]["status"], &lines[1]["exit_code"]), (&Value::from("failed"), &Value::from(2)), "{lines:?}");
    assert!(lines[1]["messages"].to_string().contains("staged"), "{lines:?}");
    assert!(!staged.exists());
    assert!(!dir.names().iter().any(|n| n.ends_with(".part")), "{:?}", dir.names());
}

#[test]
fn an_unreadable_facts_descriptor_is_refused() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("facts-fd-closed");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Facts head", 2)).unwrap();
    let out = dir.path("out.jsonl");
    std::fs::write(&out, b"kept\n").unwrap();
    // descriptor 57 is not open: its file cannot be compared with FILE, so FILE is not replaced
    let r = run(&exe, &[&input], &["--page-facts-fd", "57", "--furniture-out", out.to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(2), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(String::from_utf8_lossy(&r.stderr).contains("--page-facts-fd 57"));
    assert_eq!(std::fs::read(&out).unwrap(), b"kept\n");
}

fn converted_margins(pages: &[String], win: Window, o: Options, p: &Params) -> (Vec<String>, Report) {
    let mut conv = Converter::with(p, o, win);
    conv.collect_furniture_margins();
    let mut parser = Parser::new();
    let mut out = Vec::new();
    let text = format!("<doc>\n{}</doc>\n", pages.concat());
    parser.push(&text, &mut |pg| conv.push(pg, &mut |_, md| out.push(md)));
    let parse = parser.finish(&mut |pg| conv.push(pg, &mut |_, md| out.push(md)));
    let report = conv.finish(parse, &mut |_, md| out.push(md));
    (out, report)
}

fn sized_line(x0: f64, y: f64, size: f64, t: &str) -> String {
    format!(
        "<line><word xMin=\"{x0}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{y}\" fontName=\"F\" fontSize=\"{size}\" baseline=\"{}\">{}</word></line>\n",
        y - size,
        x0 + 0.5 * size * t.chars().count() as f64,
        y - 0.2 * size,
        esc(t)
    )
}

fn h_rule(x0: f64, x1: f64, y: f64) -> String {
    format!("<rule xMin=\"{x0}\" yMin=\"{y}\" xMax=\"{x1}\" yMax=\"{y}\" color=\"#000000\" />\n")
}

#[test]
fn single_page_margin_header_and_footer_require_opt_in_and_emit_geometry() {
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    pg += &sized_line(72.0, 38.0, 9.0, "MVIDIA Quarterly Export Bulletin");
    for k in 0..8 {
        pg += &sized_line(72.0, 140.0 + 14.0 * k as f64, 10.0, &format!("Body paragraph line {k} with enough words."));
    }
    pg += &sized_line(72.0, 760.0, 8.5, "Confidential - Internal Distribution Only");
    pg += "</block>\n</flow>\n</page>\n";

    let pages = vec![pg];
    // Without opt-in (default collect_furniture): zero margin records, wire-compatible end line.
    let (plain, plain_report) = converted(&pages, Window::default(), Options::default(), false);
    let (default_md, default_report) = converted(&pages, Window::default(), Options::default(), true);
    assert_eq!(default_md, plain);
    let default_f = lines(&default_report);
    assert!(default_f.margins.is_empty());
    assert!(!default_f.margins_truncated);
    assert_eq!(
        default_f.to_jsonl(),
        "{\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}\n{\"type\":\"end\",\"lines\":0,\"truncated\":false}\n"
    );

    // With opt-in (collect_furniture_margins): emits margin geometry, Markdown & report unchanged.
    let (md, report) = converted_margins(&pages, Window::default(), Options::default(), &Params::default());
    assert_eq!(md, plain);
    assert_eq!(report.to_json(), plain_report.to_json());

    let f = lines(&report);
    assert!(f.lines.is_empty());
    assert!(!f.margins_truncated);
    assert_eq!(f.margins.len(), 2);
    let top = &f.margins[0];
    assert_eq!(top.page, 1);
    assert_eq!(top.edge, Edge::Top);
    assert_eq!(top.text, "MVIDIA Quarterly Export Bulletin");
    assert!(top.y0 > 0.03 && top.y1 < 0.06, "top y0={} y1={}", top.y0, top.y1);
    assert!((top.size_ratio - 0.9).abs() < 0.01, "size_ratio={}", top.size_ratio);
    assert!(top.gap_ratio > 5.0, "gap_ratio={}", top.gap_ratio);
    assert!(!top.rule_sep);

    let bot = &f.margins[1];
    assert_eq!(bot.page, 1);
    assert_eq!(bot.edge, Edge::Bottom);
    assert_eq!(bot.text, "Confidential - Internal Distribution Only");
    assert!(bot.y0 > 0.94 && bot.y1 < 0.97, "bot y0={} y1={}", bot.y0, bot.y1);
    assert!((bot.size_ratio - 0.85).abs() < 0.01, "size_ratio={}", bot.size_ratio);
    assert!(bot.gap_ratio > 5.0, "gap_ratio={}", bot.gap_ratio);
    assert!(!bot.rule_sep);

    let jsonl = f.to_jsonl();
    assert!(jsonl.is_ascii());
    let parsed: Vec<Value> = jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[1]["type"], "margin");
    assert_eq!(parsed[1]["edge"], "top");
    assert_eq!(parsed[2]["type"], "margin");
    assert_eq!(parsed[2]["edge"], "bottom");
    assert_eq!(parsed[3]["margins"], 2);
    assert_eq!(parsed[3]["marginsTruncated"], false);
}

#[test]
fn rule_separator_requires_wide_horizontal_rule() {
    // Wide rule (>= 50% width) triggers ruleSep even with tight gap; short footnote rule (< 50%) does not.
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n");
    pg += &h_rule(72.0, 540.0, 48.0); // 468pt wide = 76% of 612
    pg += &h_rule(72.0, 220.0, 742.0); // 148pt wide = 24% of 612 (short footnote rule)
    pg += "<flow>\n<block>\n";
    pg += &sized_line(72.0, 44.0, 9.0, "Running Header Above Wide Rule");
    // Continuous body prose all the way down to y=738 (no large vertical gap above the footnote rule).
    for k in 0..49 {
        pg += &sized_line(72.0, 62.0 + 14.0 * k as f64, 10.0, &format!("Body line {k} continuing normal prose."));
    }
    pg += &sized_line(72.0, 756.0, 9.0, "1 Footnote text directly under short rule.");
    pg += "</block>\n</flow>\n</page>\n";

    let (_, report) = converted_margins(&[pg], Window::default(), Options::default(), &Params::default());
    let f = lines(&report);
    assert_eq!(f.margins.len(), 1, "margins={:?}", f.margins);
    assert_eq!(f.margins[0].edge, Edge::Top);
    assert_eq!(f.margins[0].text, "Running Header Above Wide Rule");
    assert!(f.margins[0].rule_sep);
}

#[test]
fn dense_page_and_large_titles_emit_no_margins() {
    let p = Params::default();
    // Dense text starting near y=24 with uniform spacing (no gap): 0 margins.
    let mut dense = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    for k in 0..50 {
        dense += &sized_line(50.0, 24.0 + 12.0 * k as f64, 10.0, &format!("Dense text line {k} without margin gap."));
    }
    dense += "</block>\n</flow>\n</page>\n";
    let (_, report) = converted_margins(&[dense], Window::default(), Options::default(), &p);
    assert!(lines(&report).margins.is_empty());

    // Large title at top (16pt vs 10pt body => sizeRatio 1.6 > 1.25): 0 margins.
    let mut titled = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    titled += &sized_line(72.0, 48.0, 16.0, "Chapter 1: Leather Jacket Export Policy");
    for k in 0..6 {
        titled += &sized_line(72.0, 140.0 + 14.0 * k as f64, 10.0, &format!("Body prose line {k} explaining policy."));
    }
    titled += "</block>\n</flow>\n</page>\n";
    let (_, report) = converted_margins(&[titled], Window::default(), Options::default(), &p);
    assert!(lines(&report).margins.is_empty());
}

#[test]
fn first_gap_stops_peeling_and_multi_line_cluster_groups_together() {
    // 2-line tightly spaced header + big gap + body subtitle still inside top 13%:
    // only the 2-line header is emitted; the body subtitle is preserved.
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    pg += &sized_line(72.0, 26.0, 8.5, "Journal of Synthetic GPU Logistics");
    pg += &sized_line(72.0, 36.0, 8.5, "Vol. 14, Issue 3 (2025)");
    // Gap of 28pt to subtitle at y=74 (74/792 = 0.093, still inside 13%!)
    pg += &sized_line(72.0, 74.0, 10.0, "Section 2. Customs Manifest Requirements");
    for k in 0..6 {
        pg += &sized_line(72.0, 110.0 + 14.0 * k as f64, 10.0, &format!("Body line {k} with regular spacing."));
    }
    pg += "</block>\n</flow>\n</page>\n";

    let (_, report) = converted_margins(&[pg], Window::default(), Options::default(), &Params::default());
    let texts: Vec<&str> = lines(&report).margins.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, vec!["Journal of Synthetic GPU Logistics", "Vol. 14, Issue 3 (2025)"]);
}

#[test]
fn margin_caps_are_enforced_independently() {
    // 5 cells on each of 2 top rows = 10 margin lines on one page -> capped at MAX_PAGE_LINES (8).
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    for row in 0..2 {
        for col in 0..5 {
            pg += &sized_line(40.0 + 90.0 * col as f64, 24.0 + 11.0 * row as f64, 8.0, &format!("H{row}_{col}"));
        }
    }
    for k in 0..6 {
        pg += &sized_line(72.0, 140.0 + 14.0 * k as f64, 10.0, &format!("Body line {k} on crowded header page."));
    }
    pg += "</block>\n</flow>\n</page>\n";

    let (_, report) = converted_margins(&[pg], Window::default(), Options::default(), &Params::default());
    let f = lines(&report);
    assert_eq!(f.margins.len(), MAX_PAGE_LINES);
    assert!(f.margins_truncated);
    assert!(!f.truncated);
    assert!(f.to_jsonl().ends_with("\"margins\":8,\"marginsTruncated\":true}\n"));
}

#[test]
fn off_page_inverted_and_overlapping_geometry_is_rejected() {
    // Off-page text, inverted box, off-page wide rule, and overlapping rows with a rule inside overlap:
    // none should emit a false margin line.
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n");
    // Off-page wide rule (x0=-500..100 => clipped width only 100pt < 50% of 612)
    pg += &h_rule(-500.0, 100.0, 48.0);
    // Wide rule sitting inside vertically overlapping rows (row 0 y=30..50, row 1 y=40..55 => hi < lo - 2)
    pg += &h_rule(40.0, 560.0, 44.0);
    pg += "<flow>\n<block>\n";
    // Entirely above page
    pg += "<line><word xMin=\"72\" yMin=\"-40\" xMax=\"200\" yMax=\"-30\" fontName=\"F\" fontSize=\"9\" baseline=\"-32\">Above page</word></line>\n";
    // Inverted x box (x1 < x0)
    pg += "<line><word xMin=\"200\" yMin=\"20\" xMax=\"100\" yMax=\"30\" fontName=\"F\" fontSize=\"9\" baseline=\"28\">Inverted X</word></line>\n";
    // Row 0 and Row 1 overlapping vertically (y0=30..50 and y0=40..55, gap = 40 - 50 = -10 < -2)
    pg += "<line><word xMin=\"72\" yMin=\"30\" xMax=\"250\" yMax=\"50\" fontName=\"F\" fontSize=\"10\" baseline=\"48\">Overlap top row</word></line>\n";
    pg += "<line><word xMin=\"72\" yMin=\"40\" xMax=\"250\" yMax=\"55\" fontName=\"F\" fontSize=\"10\" baseline=\"53\">Overlap second row</word></line>\n";
    for k in 0..8 {
        pg += &sized_line(72.0, 65.0 + 12.0 * k as f64, 10.0, &format!("Body line {k} right below overlap."));
    }
    pg += "</block>\n</flow>\n</page>\n";

    let (_, report) = converted_margins(&[pg], Window::default(), Options::default(), &Params::default());
    let f = lines(&report);
    assert!(f.margins.is_empty(), "unexpected margins: {:?}", f.margins);
}

#[test]
fn scan_caps_and_degraded_pages_signal_margins_truncated() {
    use doppler_md::furniture_lines::{MAX_MARGIN_SCAN_LINES, MAX_MARGIN_SCAN_RULES};
    let p = Params::default();

    // 2000 lines: within scan cap -> emits top margin, margins_truncated = false
    let build_lines_page = |total: usize| {
        let mut pg = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
        pg += &sized_line(72.0, 34.0, 9.0, "Top Running Header");
        for k in 1..total {
            // Multiple lines per visual row so rows fit on page while line count hits cap
            let y = 120.0 + 12.0 * ((k / 50) as f64);
            let x = 20.0 + 10.0 * ((k % 50) as f64);
            pg += &sized_line(x, y, 8.0, "w");
        }
        pg += "</block>\n</flow>\n</page>\n";
        pg
    };
    let (_, rep_ok) =
        converted_margins(&[build_lines_page(MAX_MARGIN_SCAN_LINES)], Window::default(), Options::default(), &p);
    assert!(!lines(&rep_ok).margins_truncated);
    assert_eq!(lines(&rep_ok).margins.len(), 1);

    let (_, rep_over) =
        converted_margins(&[build_lines_page(MAX_MARGIN_SCAN_LINES + 1)], Window::default(), Options::default(), &p);
    assert!(lines(&rep_over).margins_truncated);
    assert!(lines(&rep_over).margins.is_empty());

    // 512 vs 513 rules: 512 succeeds with ruleSep; 513 sets margins_truncated = true
    let build_rules_page = |n_rules: usize| {
        let mut pg = String::from("<page width=\"612\" height=\"792\">\n");
        pg += &h_rule(72.0, 540.0, 48.0);
        for k in 1..n_rules {
            pg += &h_rule(72.0, 90.0, 200.0 + 0.5 * k as f64);
        }
        pg += "<flow>\n<block>\n";
        pg += &sized_line(72.0, 44.0, 9.0, "Rule Separated Header");
        for k in 0..8 {
            pg += &sized_line(72.0, 60.0 + 12.0 * k as f64, 10.0, &format!("Body line {k} closely below rule."));
        }
        pg += "</block>\n</flow>\n</page>\n";
        pg
    };
    let (_, rep_r_ok) =
        converted_margins(&[build_rules_page(MAX_MARGIN_SCAN_RULES)], Window::default(), Options::default(), &p);
    assert!(!lines(&rep_r_ok).margins_truncated);
    assert_eq!(lines(&rep_r_ok).margins.len(), 1);
    assert!(lines(&rep_r_ok).margins[0].rule_sep);

    let (_, rep_r_over) =
        converted_margins(&[build_rules_page(MAX_MARGIN_SCAN_RULES + 1)], Window::default(), Options::default(), &p);
    assert!(lines(&rep_r_over).margins_truncated);
    assert!(lines(&rep_r_over).margins.is_empty());

    // Degraded page (max_page_lines exceeded): sets margins_truncated = true
    let tight = Params { max_page_lines: 3.0, ..Params::default() };
    let mut pg = String::from("<page width=\"612\" height=\"792\">\n<flow>\n<block>\n");
    pg += &sized_line(72.0, 34.0, 9.0, "Header on Degraded Page");
    for k in 0..6 {
        pg += &sized_line(72.0, 140.0 + 14.0 * k as f64, 10.0, &format!("Body line {k}."));
    }
    pg += "</block>\n</flow>\n</page>\n";
    let (_, rep_deg) = converted_margins(&[pg], Window::default(), Options::default(), &tight);
    assert!(!rep_deg.degraded.is_empty());
    assert!(lines(&rep_deg).margins_truncated);
    assert!(lines(&rep_deg).margins.is_empty());
}

#[test]
fn furniture_margins_flag_needs_furniture_out_or_jsonl() {
    let dir = Scratch::new("margins-flag");
    let input = dir.path("a.pdf");
    std::fs::write(&input, pdf("Head", 1)).unwrap();
    let r =
        Command::new(PDFTOMARKDOWN).args(["--furniture-margins"]).arg(&input).stdin(Stdio::null()).output().unwrap();
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&r.stderr).contains("--furniture-margins"));
}

#[test]
fn streaming_margin_annotations_preserve_markdown() {
    let Some(exe) = need_pdftotext() else { return };
    let dir = Scratch::new("margin-stream");
    let input = dir.path("bulletin.pdf");
    let body: String = (0..8)
        .map(|i| format!("BT /F1 11 Tf 72 {} Td (MVIDIA GPU shipment number {i} is in transit.) Tj ET\n", 660 - 14 * i))
        .collect();
    let header = "MVIDIA Export Bulletin";
    std::fs::write(&input, pdf_with_body(header, 1, &body)).unwrap();
    let stream = |flags: &[&str]| {
        let output = run(&exe, &[&input], flags);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let plain = stream(&["--jsonl", "--stream"]);
    let annotated = stream(&["--jsonl", "--stream", "--furniture-margins"]);
    assert!(plain.iter().all(|r| r["type"] != "margin"));
    assert!(plain.last().unwrap().get("margins_truncated").is_none());
    let md = |rows: &[Value]| {
        rows.iter().filter(|r| r["type"] == "md").map(|r| r["data"]["text"].as_str().unwrap()).collect::<String>()
    };
    assert_eq!(md(&plain), md(&annotated));
    assert!(md(&plain).contains(header));
    let top = annotated.iter().find(|r| r["type"] == "margin" && r["data"]["edge"] == "top").unwrap();
    assert_eq!(top["target"]["pages"], serde_json::json!([1]));
    assert_eq!(top["data"]["text"], header);
    assert_eq!(annotated.last().unwrap()["margins_truncated"], false);
}
