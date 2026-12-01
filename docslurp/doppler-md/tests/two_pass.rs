//! Two-pass whole-document conversion (`DocStatsPass` then `Converter::with_doc_stats`, what
//! `pdftomarkdown --spill-pages` does for a long document) against holding every page
//! (`to_markdown_report_with`): the same pages and the same report, whatever the options.

use std::path::Path;

use doppler_md::model::{Parser, decode_lossy};
use doppler_md::{
    Converter, DocStatsPass, HeadingLevels, Options, Params, TableFormat, Window, to_markdown_report_with,
};

/// Feeds `bytes` in `chunk`-byte pieces through a parser to `push`; the parse report.
fn parse_in_pieces(
    bytes: &[u8],
    chunk: usize,
    math: bool,
    push: &mut dyn FnMut(doppler_md::model::Page),
) -> doppler_md::ParseReport {
    let mut parser = Parser::with_glyphs(math);
    let (mut partial, mut text) = (Vec::new(), String::new());
    for piece in bytes.chunks(chunk.max(1)) {
        decode_lossy(&mut partial, piece, false, &mut text);
        parser.push(&text, push);
        text.clear();
    }
    decode_lossy(&mut partial, &[], true, &mut text);
    parser.push(&text, push);
    parser.finish(push)
}

fn whole(bytes: &[u8], o: &Options, win: &Window) -> (Vec<String>, String) {
    let p = Params::default();
    if *win == Window::default() {
        let (md, report) = to_markdown_report_with(&String::from_utf8_lossy(bytes), &p, o);
        return (md, report.to_json());
    }
    let mut conv = Converter::with(&p, *o, win.clone());
    let mut out = Vec::new();
    let parse = parse_in_pieces(bytes, 1 << 16, o.math, &mut |pg| conv.push(pg, &mut |_, md| out.push(md)));
    let report = conv.finish(parse, &mut |_, md| out.push(md));
    (out, report.to_json())
}

fn two_pass(bytes: &[u8], o: &Options, win: &Window, chunk: usize) -> (Vec<String>, String) {
    let p = Params::default();
    let mut stats = DocStatsPass::new(&p, *o);
    parse_in_pieces(bytes, chunk, o.math, &mut |pg| stats.push(pg));
    let stats = stats.finish();
    let mut conv = Converter::with_doc_stats(&p, *o, win.clone(), stats).expect("no furniture window");
    let mut out = Vec::new();
    // every page is written as soon as it is read (none is held for the end)
    let mut held_max = 0usize;
    let mut read = 0usize;
    let parse = parse_in_pieces(bytes, chunk.saturating_mul(3).max(7), o.math, &mut |pg| {
        read += 1;
        conv.push(pg, &mut |_, md| out.push(md));
        held_max = held_max.max(read - out.len());
    });
    let report = conv.finish(parse, &mut |_, md| out.push(md));
    if win.headings == HeadingLevels::Size && win.skip == 0 && win.emit.is_none() {
        assert!(held_max <= 1, "two-pass held {held_max} pages");
    }
    (out, report.to_json())
}

fn fixtures() -> Vec<(String, Vec<u8>)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "xhtml"))
        .map(|p| (p.display().to_string(), std::fs::read(&p).unwrap()))
        .collect();
    out.sort();
    out
}

fn word(x: f64, y: f64, size: f64, color: &str, text: &str) -> String {
    format!(
        "<word xMin=\"{x}\" yMin=\"{y}\" xMax=\"{}\" yMax=\"{}\" fontName=\"Serif\" fontSize=\"{size}\" \
         spaceAfter=\"1\" color=\"{color}\" baseline=\"{}\">{text}</word>",
        x + 6.0 * text.chars().count() as f64,
        y + size,
        y + size * 0.8
    )
}

/// A long document: every fixture's pages in turn, each with a running header that changes by
/// chapter, a footer with the page number, a repeated large watermark word on some pages, and
/// front matter in another size and colour (so the body estimate and the margin counts both
/// depend on the whole document).
fn long_document(pages: usize) -> Vec<u8> {
    let bodies: Vec<String> = fixtures()
        .into_iter()
        .flat_map(|(_, b)| {
            let s = String::from_utf8_lossy(&b).into_owned();
            s.split("<page").skip(1).map(|p| p.split("</page>").next().unwrap_or("").to_string()).collect::<Vec<_>>()
        })
        .map(|p| p.split_once('>').map(|(_, rest)| rest.to_string()).unwrap_or_default())
        .collect();
    let mut doc = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<html><body><doc>\n");
    for i in 0..pages {
        doc += "<page width=\"612.000000\" height=\"792.000000\">\n<flow><block>";
        let chapter = i / 7;
        doc += &format!("<line>{}</line>", word(72.0, 20.0, 9.0, "#333333", &format!("Chapter{chapter}")));
        if i < 3 {
            for k in 0..30 {
                doc += &format!(
                    "<line>{}</line>",
                    word(72.0, 120.0 + 14.0 * k as f64, 12.0, "#202020", "front matter text")
                );
            }
        }
        if i % 3 == 0 {
            doc += &format!("<line>{}</line>", word(200.0, 400.0, 60.0, "#dddddd", "DRAFT"));
        }
        doc += "</block></flow>";
        doc += &bodies[i % bodies.len()];
        doc += &format!(
            "<flow><block><line>{}</line></block></flow>",
            word(300.0, 760.0, 9.0, "#000000", &format!("{}", i + 1))
        );
        doc += "</page>\n";
    }
    doc += "</doc></body></html>\n";
    doc.into_bytes()
}

fn option_sets() -> Vec<(&'static str, Options, Window)> {
    let base = Options::default();
    vec![
        ("default", base, Window::default()),
        ("html", Options { tables: TableFormat::Html, ..base }, Window::default()),
        ("markers", Options { markers: true, page_markers: true, ..base }, Window::default()),
        ("math", Options { math: true, ..base }, Window::default()),
        ("rank", base, Window { headings: HeadingLevels::Rank, ..Window::default() }),
        ("body given", base, Window { body_size: Some(10.0), ..Window::default() }),
        (
            "sample, body given",
            base,
            Window {
                body: Some(doppler_md::BodySample::TextPages(2)),
                body_size: Some(10.0),
                body_color: Some("#000000".into()),
                ..Window::default()
            },
        ),
        ("range", base, Window { skip: 2, emit: Some(9), first_page: 5, ..Window::default() }),
    ]
}

#[test]
fn two_pass_matches_holding_every_page() {
    let mut inputs = fixtures();
    inputs.push(("long 40".into(), long_document(40)));
    inputs.push(("long 1".into(), long_document(1)));
    for (name, bytes) in &inputs {
        for (label, o, win) in option_sets() {
            let want = whole(bytes, &o, &win);
            for chunk in [1usize, 997, 1 << 16] {
                if chunk == 1 && bytes.len() > 200_000 {
                    continue;
                }
                let got = two_pass(bytes, &o, &win, chunk);
                assert_eq!(got.0, want.0, "{name} ({label}, chunk {chunk}): pages differ");
                assert_eq!(got.1, want.1, "{name} ({label}, chunk {chunk}): reports differ");
            }
        }
    }
}

#[test]
fn two_pass_page_table_joining_matches() {
    let p = Params::default();
    let bytes = long_document(30);
    let o = Options::default();
    let mut held = Converter::new(&p, o, None);
    assert!(held.enable_page_table_joining());
    let mut want = Vec::new();
    let parse = parse_in_pieces(&bytes, 4096, false, &mut |pg| held.push(pg, &mut |_, md| want.push(md)));
    let want_report = held.finish(parse, &mut |_, md| want.push(md)).to_json();
    let mut stats = DocStatsPass::new(&p, o);
    parse_in_pieces(&bytes, 4096, false, &mut |pg| stats.push(pg));
    let mut conv = Converter::with_doc_stats(&p, o, Window::default(), stats.finish()).unwrap();
    assert!(conv.enable_page_table_joining());
    let mut got = Vec::new();
    let parse = parse_in_pieces(&bytes, 4096, false, &mut |pg| conv.push(pg, &mut |_, md| got.push(md)));
    let got_report = conv.finish(parse, &mut |_, md| got.push(md)).to_json();
    assert_eq!(got, want);
    assert_eq!(got_report, want_report);
}

#[test]
fn doc_stats_need_the_whole_document() {
    let p = Params::default();
    let stats = DocStatsPass::new(&p, Options::default()).finish();
    assert!(Converter::with_doc_stats(&p, Options::default(), Window::furniture(Some(4)), stats.clone()).is_none());
    // a body sample of the first pages is not the whole document's estimate
    let sampled = Window { body: Some(doppler_md::BodySample::TextPages(2)), ..Window::default() };
    assert!(Converter::with_doc_stats(&p, Options::default(), sampled.clone(), stats.clone()).is_none());
    let given = Window { body_size: Some(9.0), body_color: Some("#000000".into()), ..sampled };
    assert!(Converter::with_doc_stats(&p, Options::default(), given, stats).is_some());
}
