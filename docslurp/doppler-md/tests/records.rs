//! `pdftomarkdown --handoff records` against `--handoff xhtml`: the same bytes on stdout and
//! stderr, the same exit status and page facts, for synthesized PDFs that reach every record
//! (words with odd text, rotated and invisible words, rules and boxes, images, a scan page,
//! several pages). Needs the DocSlurp pdftotext with `-records` (`$PDFTOTEXT` or
//! `../../build/utils/pdftotext`); skipped (passing) without one. The same comparison over a
//! corpus, with `--images-dir`: `scripts/records_diff.py`.

use std::path::{Path, PathBuf};
use std::process::Command;

mod toolchain;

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
        objects
            .push([format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat());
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
        second += &format!(
            "BT /F1 10 Tf 72 {} Td (Line {i} of a long paragraph that wraps across the page) Tj ET\n",
            680 - 12 * i
        );
    }
    // a full-page scan
    let third = "q 612 0 0 792 0 0 cm /Im1 Do Q\n".to_string();
    let fourth = "BT /F1 10 Tf -5.0005 -0.0004 Td (Off the page) Tj ET\n".to_string();
    let mut pages = [first, second, third, fourth].map(String::into_bytes).to_vec();
    // enough pages with text for the 16-page body sample, so --estimate-body stops reading
    // (and stops pdftotext) before the end
    for n in 0..18 {
        let mut p = format!("BT /F2 14 Tf 72 740 Td (Section {n}) Tj ET\n");
        for i in 0..20 {
            p += &format!(
                "BT /F1 10 Tf 72 {} Td (Body line {i} of section {n}, with words to read.) Tj ET\n",
                700 - 14 * i
            );
        }
        pages.push(p.into_bytes());
    }
    pages
}

/// A page with an AcroForm (a text field, check boxes, a password field), links (https with
/// characters to escape, javascript, an internal destination) and a superscript.
fn form_pdf() -> Vec<u8> {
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
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada \\001Lovelace & <co> \"q\") /F 4 /Rect [150 690 400 710] /P 3 0 R /DA (/Helv 12 Tf 0 g) >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Yes /AS /Yes /F 4 /Rect [72 638 86 652] /P 3 0 R >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /T (news) /V /Off /AS /Off /F 4 /Rect [72 608 86 622] /P 3 0 R >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [72 558 230 573] /Border [0 0 0] /A << /S /URI /URI (https://example.org/a b?c=1&d=<2>) >> >>".into(),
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
    pdf
}

#[test]
fn records_and_xhtml_give_the_same_output() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("records", "PDFTOTEXT set to the DocSlurp pdftotext with -records");
        return;
    };
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-records-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let file = scratch.0.join("doc.pdf");
    std::fs::write(&file, pdf(&pages())).unwrap();
    let form = scratch.0.join("form.pdf");
    std::fs::write(&form, form_pdf()).unwrap();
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
    for (pdf, opts) in [&file, &form].into_iter().flat_map(|f| sets.iter().map(move |o| (f, *o))) {
        let run = |handoff: &str| {
            let _ = std::fs::remove_file(&facts);
            let out = Command::new(PDFTOMARKDOWN)
                .args(["--handoff", handoff])
                .args(opts)
                .arg(pdf)
                .env("PDFTOTEXT", &pdftotext)
                .output()
                .unwrap();
            (out.status.code(), out.stdout, out.stderr, std::fs::read(&facts).ok())
        };
        let xhtml = run("xhtml");
        let records = run("records");
        // (the one-page form has no page 2 for the range set)
        if pdf == &file || !opts.contains(&"-f") {
            assert_eq!(xhtml.0, Some(0), "{pdf:?} {opts:?}: {}", String::from_utf8_lossy(&xhtml.2));
            assert!(!xhtml.1.is_empty(), "{pdf:?} {opts:?}");
        }
        assert_eq!(records.0, xhtml.0, "{pdf:?} {opts:?}: {}", String::from_utf8_lossy(&records.2));
        assert_eq!(String::from_utf8_lossy(&records.1), String::from_utf8_lossy(&xhtml.1), "{pdf:?} {opts:?}");
        assert_eq!(String::from_utf8_lossy(&records.2), String::from_utf8_lossy(&xhtml.2), "{pdf:?} {opts:?}");
        assert_eq!(records.3, xhtml.3, "{pdf:?} {opts:?}");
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

/// Three pages as records (no end record): what a pdftotext killed after page three wrote.
fn three_pages() -> Vec<u8> {
    fn put(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
    fn rec(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
        out.push(kind);
        put(out, payload.len() as u64);
        out.extend_from_slice(payload);
    }
    let mut s = b"\x89DPLREC\n\x01\x03".to_vec();
    for text in ["first", "second", "third"] {
        let mut page = Vec::new();
        for m in [612_000_000u64, 792_000_000] {
            put(&mut page, m << 2);
        }
        put(&mut page, 0);
        rec(&mut s, 0x10, &page);
        rec(&mut s, 0x12, &[]);
        rec(&mut s, 0x13, &[]);
        rec(&mut s, 0x14, &[]);
        rec(&mut s, 0x16, &[1, b'F']);
        let mut word = Vec::new();
        for m in [72_000u64, 290_000, 200_000, 300_000, 10_000_000, 298_000_000] {
            put(&mut word, m << 2);
        }
        word.extend_from_slice(&[1, 0, 0, 0, text.len() as u8]);
        word.extend_from_slice(text.as_bytes());
        rec(&mut s, 0x17, &word);
        rec(&mut s, 0x15, &[]);
        rec(&mut s, 0x11, &[]);
    }
    s
}

/// A pdftotext that fails after writing three pages: no Markdown, except the pages a window
/// had already written (as with XHTML in tests/pdftomarkdown.rs).
#[cfg(unix)]
#[test]
fn a_failing_pdftotext_writes_only_what_a_window_released() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-records-fail-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let stream = scratch.0.join("stream.bin");
    std::fs::write(&stream, three_pages()).unwrap();
    let fake = scratch.0.join("pdftotext");
    for (status, whole_status) in [(1, 1), (0, 1)] {
        // exit 1: pdftotext failed; exit 0: it claims success but the end record is missing
        std::fs::write(&fake, format!("#!/bin/sh\ncat '{}'\nexit {status}\n", stream.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |args: &[&str]| {
            Command::new(PDFTOMARKDOWN)
                .args(["--handoff", "records"])
                .args(args)
                .arg("x.pdf")
                .env("PDFTOTEXT", &fake)
                .output()
                .unwrap()
        };
        let whole = run(&[]);
        assert_eq!(whole.status.code(), Some(whole_status), "{}", String::from_utf8_lossy(&whole.stderr));
        assert!(whole.stdout.is_empty(), "{}", String::from_utf8_lossy(&whole.stdout));
        let streamed = run(&["--window", "0", "--body-pages", "1"]);
        assert_eq!(streamed.status.code(), Some(1));
        assert_eq!(String::from_utf8_lossy(&streamed.stdout), "first\x0csecond");
    }
    // an empty stream from a pdftotext that succeeded is no page (exit 2), as empty XHTML is
    std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
    let out = Command::new(PDFTOMARKDOWN).arg("x.pdf").env("PDFTOTEXT", &fake).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}
