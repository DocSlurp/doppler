//! `pdftomarkdown --handoff records` against `--handoff xhtml`: the same bytes on stdout and
//! stderr, the same exit status and page facts, for synthesized PDFs that reach every record
//! (words with odd text, rotated and invisible words, rules and boxes, images, a scan page,
//! several pages). Needs the DocSlurp pdftotext with `-records` (`$PDFTOTEXT` or
//! `../../build/utils/pdftotext`); skipped (passing) without one. The same comparison over a
//! corpus, with `--images-dir`: `scripts/records_diff.py`.

use std::path::{Path, PathBuf};
use std::process::Command;

const PDFTOMARKDOWN: &str = env!("CARGO_BIN_EXE_pdftomarkdown");

fn pdftotext() -> Option<PathBuf> {
    let exe = match std::env::var_os("PDFTOTEXT").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/utils/pdftotext"),
    };
    let usage = Command::new(&exe).arg("-h").output().ok()?;
    String::from_utf8_lossy(&usage.stderr).contains("-records").then_some(exe)
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A PDF of `pages` content streams (Helvetica as F1, Helvetica-Bold as F2, a 2x2 grey image
/// as Im1).
fn pdf(pages: &[Vec<u8>]) -> Vec<u8> {
    let n = pages.len();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {n} >>",
            (0..n).map(|i| format!("{} 0 R", 6 + 2 * i)).collect::<Vec<_>>().join(" ")
        )
        .into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec(),
        [&b"<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 4 >>\nstream\n"[..], b"\x00\xff\xff\x00\nendstream"].concat(),
    ];
    for content in pages {
        let page = objects.len() + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> \
                 /XObject << /Im1 5 0 R >> >> /Contents {} 0 R >>",
                page + 1
            )
            .into_bytes(),
        );
        objects.push([format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat());
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(obj);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
    );
    out
}

fn pages() -> Vec<Vec<u8>> {
    let mut first = String::from("BT /F2 18 Tf 72.0625 720.125 Td (Parts & <list>) Tj ET\n");
    first += "BT /F1 11 Tf 72.3333 690.6667 Td (These are \"the\" parts we keep in stock today.) Tj ET\n";
    let rows = [["Part", "Count", "Price"], ["Bolt", "12", "0.40"], ["Nut", "30", "0.10"], ["Gear", "4", "7.25"]];
    for (i, row) in rows.iter().enumerate() {
        let y = 650.0 - 16.0625 * i as f64;
        for (x, cell) in [72.5, 220.125, 360.0].iter().zip(row) {
            first += &format!("BT /F1 11 Tf {x} {y} Td ({cell}) Tj ET\n");
        }
    }
    first += "0 0 1 RG 0.5 w 72 600 m 540 600 l S 0.9 g 72 560 468 12 re f 0 g\n";
    first += "BT /F1 9 Tf 1 0 0 rg 72 540 Td <0141420920c3a9> Tj ET\n";
    first += "BT /F1 12 Tf 3 Tr 72 520 Td (hidden words) Tj 0 Tr ET\n";
    first += "BT /F1 12 Tf 0 1 -1 0 300 300 Tm (Rotated) Tj ET\n";
    first += "q 200 0 0 100 300 100 cm /Im1 Do Q\n";
    let mut second = String::from("BT /F1 10 Tf 72 700 Td (Second page with a footnote1) Tj ET\n");
    second += "BT /F1 6 Tf 160.25 704 Td (1) Tj ET\n";
    for i in 0..30 {
        second += &format!("BT /F1 10 Tf 72 {} Td (Line {i} of a long paragraph that wraps across the page) Tj ET\n", 680 - 12 * i);
    }
    // a full-page scan
    let third = "q 612 0 0 792 0 0 cm /Im1 Do Q\n".to_string();
    let fourth = "BT /F1 10 Tf -5.0005 -0.0004 Td (Off the page) Tj ET\n".to_string();
    [first, second, third, fourth].map(String::into_bytes).to_vec()
}

#[test]
fn records_and_xhtml_give_the_same_output() {
    let Some(pdftotext) = pdftotext() else {
        eprintln!("skipped: set PDFTOTEXT to the DocSlurp pdftotext with -records (or build it in ../../build)");
        return;
    };
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-records-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let file = scratch.0.join("doc.pdf");
    std::fs::write(&file, pdf(&pages())).unwrap();
    let facts = scratch.0.join("facts.jsonl");
    let facts_arg = facts.to_str().unwrap();
    let sets: [&[&str]; 9] = [
        &[],
        &["--html"],
        &["--markers", "--report"],
        &["--strict", "--report"],
        &["--stream", "--page-info", "--page-markers", "--report"],
        &["-f", "2", "-l", "3", "--context", "1", "--stream", "--report"],
        &["--join-page-tables", "--report"],
        &["--stream", "--estimate-body"],
        &["--stream", "--markers", "--page-facts", facts_arg, "--page-facts-level", "full", "--report"],
    ];
    for opts in sets {
        let run = |handoff: &str| {
            let _ = std::fs::remove_file(&facts);
            let out = Command::new(PDFTOMARKDOWN)
                .args(["--handoff", handoff])
                .args(opts)
                .arg(&file)
                .env("PDFTOTEXT", &pdftotext)
                .output()
                .unwrap();
            (out.status.code(), out.stdout, out.stderr, std::fs::read(&facts).ok())
        };
        let xhtml = run("xhtml");
        let records = run("records");
        assert_eq!(xhtml.0, Some(0), "{opts:?}: {}", String::from_utf8_lossy(&xhtml.2));
        assert!(!xhtml.1.is_empty(), "{opts:?}");
        assert_eq!(records.0, xhtml.0, "{opts:?}: {}", String::from_utf8_lossy(&records.2));
        assert_eq!(String::from_utf8_lossy(&records.1), String::from_utf8_lossy(&xhtml.1), "{opts:?}");
        assert_eq!(String::from_utf8_lossy(&records.2), String::from_utf8_lossy(&xhtml.2), "{opts:?}");
        assert_eq!(records.3, xhtml.3, "{opts:?}");
    }
    // --math reads XHTML (records carry no glyphs)
    let out = Command::new(PDFTOMARKDOWN)
        .args(["--math", "--handoff", "records"])
        .arg(&file)
        .env("PDFTOTEXT", &pdftotext)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

/// A pdftotext that writes a broken or cut-off record stream (a stand-in script) fails the
/// conversion with a fixed message and no Markdown.
#[cfg(unix)]
#[test]
fn a_bad_record_stream_fails_closed() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-records-bad-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let file = scratch.0.join("doc.pdf");
    std::fs::write(&file, pdf(&pages())).unwrap();
    // magic, version 1, scale 3, a page record (612 x 792, no flags), a flow, then garbage or
    // nothing; the secret word must not reach stderr
    let start = r"\211DPLREC\012\001\003\020\013\200\210\246\217\011\200\260\317\346\013\000\022\000";
    for (tail, status, message) in [
        (r"\177\005secret", 0, "malformed record"),
        (r"", 0, "ended early"),
        (r"\026\377\377\377\377\017", 0, "too long"),
        (r"\022\000\037\000\022\000", 0, "after the end record"),
    ] {
        let fake = scratch.0.join("pdftotext");
        std::fs::write(&fake, format!("#!/bin/sh\nprintf '{start}{tail}'\nexit {status}\n")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new(PDFTOMARKDOWN)
            .args(["--handoff", "records"])
            .arg(&file)
            .env("PDFTOTEXT", &fake)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{tail}: {err}");
        assert!(out.stdout.is_empty(), "{tail}");
        assert!(err.contains(message) && !err.contains("secret"), "{tail}: {err}");
    }
}
