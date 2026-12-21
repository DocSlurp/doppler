//! `pdftomarkdown` end to end: needs the DocSlurp pdftotext (with `-compact-layout`), from
//! `$PDFTOTEXT` or the build tree (`../../build/utils/pdftotext`); skipped (passing) without one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PDFTOMARKDOWN: &str = env!("CARGO_BIN_EXE_pdftomarkdown");
const DOPPLER_MD: &str = env!("CARGO_BIN_EXE_doppler-md");

/// The DocSlurp pdftotext, if one is available: its usage lists `-rules` and `-compact-layout`.
fn pdftotext() -> Option<PathBuf> {
    let exe = match std::env::var_os("PDFTOTEXT").filter(|p| !p.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/utils/pdftotext"),
    };
    let usage = Command::new(&exe).arg("-h").output().ok()?;
    let usage = String::from_utf8_lossy(&usage.stderr);
    (usage.contains("-rules") && usage.contains("-compact-layout")).then_some(exe)
}

/// A scratch directory removed on drop, so a failing assertion does not leave it behind.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A one-page Helvetica PDF: a heading, a paragraph and a three-column table-like block.
fn tiny_pdf() -> Vec<u8> {
    let mut content = String::from("BT /F1 18 Tf 72 720 Td (Parts list) Tj ET\n");
    content += "BT /F1 11 Tf 72 690 Td (These are the parts we keep in stock today.) Tj ET\n";
    let rows = [["Part", "Count", "Price"], ["Bolt", "12", "0.40"], ["Nut", "30", "0.10"], ["Gear", "4", "7.25"]];
    for (i, row) in rows.iter().enumerate() {
        let y = 650 - 16 * i;
        for (x, cell) in [72, 220, 360].iter().zip(row) {
            content += &format!("BT /F1 11 Tf {x} {y} Td ({cell}) Tj ET\n");
        }
    }
    pdf_from_content(&content)
}

fn pdf_from_content(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> \
         /Contents 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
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

fn run(pdftotext: &Path, args: &[&str]) -> Output {
    Command::new(PDFTOMARKDOWN).args(args).env("PDFTOTEXT", pdftotext).output().unwrap()
}

#[test]
fn pdftomarkdown_matches_the_pipe() {
    let Some(pdftotext) = pdftotext() else {
        eprintln!("skipped: set PDFTOTEXT to the DocSlurp pdftotext (or build it in ../../build)");
        return;
    };
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-test-{}", std::process::id())));
    let dir = &scratch.0;
    std::fs::create_dir_all(dir).unwrap();
    let pdf = dir.join("tiny.pdf");
    std::fs::write(&pdf, tiny_pdf()).unwrap();
    let pdf_s = pdf.to_str().unwrap();

    // (a) --strict: the same bytes as `pdftotext -bbox-layout -wordmeta -rules -annots FILE - | doppler-md`
    let xhtml = Command::new(&pdftotext)
        .args(["-q", "-bbox-layout", "-wordmeta", "-rules", "-annots", pdf_s, "-"])
        .output()
        .unwrap();
    assert!(xhtml.status.success());
    let mut md = Command::new(DOPPLER_MD).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(md.stdin.as_mut().unwrap(), &xhtml.stdout).unwrap();
    let piped = md.wait_with_output().unwrap();
    assert!(piped.status.success());
    let one = run(&pdftotext, &["--strict", pdf_s]);
    assert_eq!(one.status.code(), Some(0), "{}", String::from_utf8_lossy(&one.stderr));
    assert_eq!(String::from_utf8_lossy(&one.stdout), String::from_utf8_lossy(&piped.stdout));
    // the default (compact coordinates) converts the same simple page the same way
    let compact = run(&pdftotext, &[pdf_s]);
    assert_eq!(compact.status.code(), Some(0), "{}", String::from_utf8_lossy(&compact.stderr));
    let gfm = String::from_utf8_lossy(&compact.stdout);
    assert!(gfm.contains("# Parts list") && gfm.contains("| Bolt | 12 | 0.40 |"), "{gfm}");

    // (b) --html (and --report, page range) convert
    let html = run(&pdftotext, &["--html", "--report", "-f", "1", "-l", "1", pdf_s]);
    assert_eq!(html.status.code(), Some(0), "{}", String::from_utf8_lossy(&html.stderr));
    assert!(String::from_utf8_lossy(&html.stderr).contains("\"page_found\":true"));
    let html = String::from_utf8_lossy(&html.stdout);
    assert!(html.contains("# Parts list") && html.contains("<tr><td>Bolt</td><td>12</td><td>0.40</td></tr>"), "{html}");

    // (c) a missing file: pdftotext fails
    let missing = run(&pdftotext, &[dir.join("missing.pdf").to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("could not open"));

    // (d) a "pdftotext" that writes no <page>: not the fork
    if Path::new("/bin/true").is_file() {
        let bogus = run(Path::new("/bin/true"), &[pdf_s]);
        assert_eq!(bogus.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&bogus.stderr).contains("/bin/true"));
    }

    // (e) bad arguments, including page ranges pdftotext would misread or reject
    for args in [
        &[][..],
        &["-f"],
        &["-f", "x", pdf_s],
        &["-f", "0", pdf_s],
        &["-f", "4294967295", pdf_s],
        &["-f", "2", "-l", "1", pdf_s],
        &["--bogus", pdf_s],
        &[pdf_s, pdf_s],
    ] {
        assert_eq!(run(&pdftotext, args).status.code(), Some(2), "{args:?}");
    }

    // (f) `--` ends the options; poppler's -upw spelling is accepted
    std::fs::write(dir.join("-dash.pdf"), tiny_pdf()).unwrap();
    let dashed = Command::new(PDFTOMARKDOWN)
        .args(["-upw", "", "--", "-dash.pdf"])
        .current_dir(dir)
        .env("PDFTOTEXT", &pdftotext)
        .output()
        .unwrap();
    assert_eq!(dashed.status.code(), Some(0), "{}", String::from_utf8_lossy(&dashed.stderr));
    assert_eq!(dashed.stdout, compact.stdout);
}

#[test]
fn pdftotext_not_found() {
    let out = Command::new(PDFTOMARKDOWN).arg("x.pdf").env("PDFTOTEXT", "/nonexistent/pdftotext").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("/nonexistent/pdftotext"));
}

/// Without `$PDFTOTEXT` and without a pdftotext beside the executable, a `pdftotext` on `PATH`
/// (stock Poppler on most systems) is never run: the error names the release download.
#[cfg(unix)]
#[test]
fn pdftotext_from_path_is_never_used() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-nopath-{}", std::process::id())));
    let (bin, path) = (dir.0.join("bin"), dir.0.join("path"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    let exe = bin.join("pdftomarkdown");
    // A concurrent fork can inherit a copy's writable descriptor until exec, making our
    // launch fail with ETXTBSY. Link the built binary without opening it for writing.
    // A hard link also preserves the isolated executable directory, unlike a symlink.
    match std::fs::hard_link(PDFTOMARKDOWN, &exe) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            std::fs::copy(PDFTOMARKDOWN, &exe).unwrap();
        }
        Err(error) => panic!("could not link pdftomarkdown: {error}"),
    }
    // a pdftotext on PATH that would leave a marker and "succeed" if it were run
    let marker = dir.0.join("ran");
    let fake = path.join("pdftotext");
    std::fs::write(&fake, format!("#!/bin/sh\ntouch '{}'\necho '<page>'\n", marker.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.0.join("x.pdf"), tiny_pdf()).unwrap();
    let out = Command::new(&exe)
        .arg(dir.0.join("x.pdf"))
        .env_remove("PDFTOTEXT")
        .env("PATH", format!("{}:/usr/bin:/bin", path.display()))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(out.stdout.is_empty());
    assert!(!marker.exists(), "the pdftotext on PATH was run");
    assert!(stderr.contains("https://github.com/DocSlurp/doppler/releases"), "{stderr}");
    assert!(stderr.contains(&bin.join("pdftotext").display().to_string()), "{stderr}");
    // an empty PDFTOTEXT is the same as none
    let out = Command::new(&exe).arg(dir.0.join("x.pdf")).env("PDFTOTEXT", "").env("PATH", &path).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!marker.exists(), "the pdftotext on PATH was run");
}

#[test]
fn real_pdf_combined_span() {
    let Some(pt) = pdftotext() else {
        return;
    };
    // Source: 3 columns, 3 rows, upper-left 2x2 merged. Six labeled cells.
    let mut content = String::from("0.5 w\n");
    for (x0, y0, x1, y1) in [
        (20, 700, 320, 700),
        (20, 640, 320, 640),
        (20, 700, 20, 640),
        (320, 700, 320, 640),
        (220, 700, 220, 640),
        (120, 660, 120, 640),
        (20, 660, 320, 660),
        (220, 680, 320, 680),
    ] {
        content += &format!("{x0} {y0} m {x1} {y1} l S\n");
    }
    for (x, y, t) in [
        (30, 686, "Merged"),
        (230, 686, "RightOne"),
        (230, 666, "RightTwo"),
        (30, 646, "BottomOne"),
        (130, 646, "BottomTwo"),
        (230, 646, "BottomThree"),
    ] {
        content += &format!("BT /F1 10 Tf {x} {y} Td ({t}) Tj ET\n");
    }
    let scratch = Scratch(std::env::temp_dir().join(format!("span-pdf-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let pdf = scratch.0.join("spans.pdf");
    std::fs::write(&pdf, pdf_from_content(&content)).unwrap();
    let out = run(&pt, &["--html", pdf.to_str().unwrap()]);
    assert!(out.status.success());
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(html.contains("rowspan=\"2\" colspan=\"2\""), "{html}");
    assert_eq!(html.matches("<td").count(), 6);
    for t in ["Merged", "RightOne", "RightTwo", "BottomOne", "BottomTwo", "BottomThree"] {
        assert_eq!(html.matches(t).count(), 1, "{html}");
    }
}

#[test]
fn stream_and_window_match_the_default_on_a_short_document() {
    let Some(pdftotext) = pdftotext() else {
        eprintln!("skipped: set PDFTOTEXT to the DocSlurp pdftotext (or build it in ../../build)");
        return;
    };
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-stream-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let pdf = scratch.0.join("tiny.pdf");
    std::fs::write(&pdf, tiny_pdf()).unwrap();
    let pdf = pdf.to_str().unwrap();
    let want = run(&pdftotext, &[pdf]);
    assert!(want.status.success());
    for args in [&["--stream"][..], &["--window", "0"]] {
        let got = run(&pdftotext, &[args, &[pdf]].concat());
        assert!(got.status.success(), "{args:?}");
        assert_eq!(got.stdout, want.stdout, "{args:?}");
    }
    let bad = run(&pdftotext, &["--window", "x", pdf]);
    assert_eq!(bad.status.code(), Some(2));
}

/// A stand-in pdftotext that writes three pages of doppler XHTML, then exits 1 (read with
/// `--handoff xhtml`; tests/records.rs has the same with records).
#[cfg(unix)]
fn failing_pdftotext(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let page = |t: &str| {
        format!(
            "<page width=\"612\" height=\"792\"><flow><block><line><word xMin=\"72\" yMin=\"290\" \
             xMax=\"200\" yMax=\"300\" fontName=\"F\" fontSize=\"10\" baseline=\"298\">{t}</word></line>\
             </block></flow></page>\n"
        )
    };
    let xhtml = format!("<doc>\n{}{}{}", page("first"), page("second"), page("third"));
    let exe = dir.join("pdftotext");
    std::fs::write(&exe, format!("#!/bin/sh\ncat <<'EOF'\n{xhtml}EOF\nexit 1\n")).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

#[cfg(unix)]
#[test]
fn a_failing_pdftotext_fails_the_run_and_only_a_window_writes_early_pages() {
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-fail-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let fake = failing_pdftotext(&scratch.0);
    let whole = run(&fake, &["--handoff", "xhtml", "x.pdf"]);
    assert_eq!(whole.status.code(), Some(1));
    assert!(whole.stdout.is_empty(), "{}", String::from_utf8_lossy(&whole.stdout));
    // --window 0 writes a page once the next one opens: "third" waits for the end, which fails
    let streamed = run(&fake, &["--handoff", "xhtml", "--window", "0", "--body-pages", "1", "x.pdf"]);
    assert_eq!(streamed.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&streamed.stdout), "first\x0csecond");
}

/// An `n`-page Helvetica PDF: three cover pages in large print, then chapters of six pages,
/// each with its own running header, a document-wide footer, a page number and body lines.
fn book_pdf(n: usize) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {n} >>",
            (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect::<Vec<_>>().join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for i in 0..n {
        let mut c = String::new();
        if i < 3 {
            c += &format!("BT /F1 26 Tf 72 500 Td (Cover page {i} of a generated volume) Tj ET\n");
        } else {
            let ch = (i - 3) / 6;
            c += &format!("BT /F1 10 Tf 72 760 Td (Chapter {ch} running head) Tj ET\n");
            if (i - 3) % 6 == 0 {
                c += &format!("BT /F1 16 Tf 72 700 Td (Heading of chapter {ch}) Tj ET\n");
            }
            for k in 0..6 {
                c += &format!(
                    "BT /F1 10 Tf 72 {} Td (Body line {k} of page {i}, with words enough to read as prose.) Tj ET\n",
                    660 - 14 * k
                );
            }
            c += "BT /F1 8 Tf 72 40 Td (Generated Press Confidential) Tj ET\n";
            c += &format!("BT /F1 8 Tf 300 28 Td ({}) Tj ET\n", i + 1);
        }
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{c}endstream", c.len()));
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).as_bytes());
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
fn ranges_with_context_and_the_estimated_body_match_a_whole_run() {
    let Some(pdftotext) = pdftotext() else {
        eprintln!("skipped: set PDFTOTEXT to the DocSlurp pdftotext (or build it in ../../build)");
        return;
    };
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-context-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let pdf = scratch.0.join("book.pdf");
    // six whole chapters: every running header repeats
    let n = 39;
    std::fs::write(&pdf, book_pdf(n)).unwrap();
    let pdf = pdf.to_str().unwrap();
    for window in [&["--window", "4", "--body-pages", "32"][..], &["--window", "2", "--body-pages", "8"]] {
        let whole = run(&pdftotext, &[window, &[pdf]].concat());
        assert!(whole.status.success());
        let whole = String::from_utf8(whole.stdout).unwrap();
        let pages: Vec<&str> = whole.split('\x0c').collect();
        assert_eq!(pages.len(), n);
        // running headers and the footer are gone, the covers did not set the body size
        assert!(!whole.contains("running head") && !whole.contains("Confidential"), "{window:?}");
        assert!(whole.contains("# Heading of chapter 1"), "{window:?}");
        let est = run(&pdftotext, &[window, &["--estimate-body", pdf]].concat());
        assert!(est.status.success());
        let est: serde_json::Value = serde_json::from_slice(&est.stdout).unwrap();
        let (size, color) = (est["body_size"].to_string(), est["body_color"].as_str().unwrap().to_string());
        assert_eq!(size, "10");
        let mut shards = Vec::new();
        for (f, l) in [(1, 7), (8, 21), (22, 22), (23, 39)] {
            let (fs, ls) = (f.to_string(), l.to_string());
            let args =
                ["--report", "--body-size", &size, "--body-color", &color, "-f", &fs, "-l", &ls, "--context", "16"];
            let r = run(&pdftotext, &[window, &args, &[pdf]].concat());
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            let report: serde_json::Value =
                serde_json::from_str(String::from_utf8_lossy(&r.stderr).lines().next().unwrap()).unwrap();
            let range = &report["range"];
            assert_eq!(range["first_page"], f);
            assert_eq!(range["context_before"], (f - 1).min(16));
            assert_eq!(range["context_after"], (n - l).min(16));
            assert_eq!(report["pages"], l - f + 1);
            let why: Vec<&str> = range["identity"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(why, if f > 1 { vec!["doc_work"] } else { vec![] }, "{f}-{l}");
            shards.push(String::from_utf8(r.stdout).unwrap());
        }
        assert_eq!(shards.join("\x0c"), whole, "{window:?}");
    }
    // without the body and the context, a range says what may differ
    let r = run(&pdftotext, &["--window", "4", "--report", "-f", "20", "-l", "25", "--context", "0", pdf]);
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(err.contains("\"identity\":[\"body\",\"context\",\"doc_work\"]"), "{err}");
    // the context defaults to the window
    let r = run(&pdftotext, &["--window", "4", "--report", "-f", "20", "-l", "25", pdf]);
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(err.contains("\"identity\":[\"body\",\"doc_work\"]"), "{err}");
    // the default --stream window, estimate and default context: the same bytes as a whole run
    let whole = run(&pdftotext, &["--stream", pdf]);
    let est = run(&pdftotext, &["--stream", "--estimate-body", pdf]);
    let est: serde_json::Value = serde_json::from_slice(&est.stdout).unwrap();
    let (size, color) = (est["body_size"].to_string(), est["body_color"].as_str().unwrap().to_string());
    let shards: Vec<String> = [(1, 10), (11, 30), (31, 39)]
        .iter()
        .map(|(f, l)| {
            let (fs, ls) = (f.to_string(), l.to_string());
            let r =
                run(&pdftotext, &["--stream", "--body-size", &size, "--body-color", &color, "-f", &fs, "-l", &ls, pdf]);
            assert!(r.status.success());
            String::from_utf8(r.stdout).unwrap()
        })
        .collect();
    assert_eq!(shards.join("\x0c"), String::from_utf8(whole.stdout).unwrap());
}

/// A stand-in pdftotext that writes `n` pages of doppler XHTML in `size` point print (whatever
/// the page range asked for) and records its arguments in `args.txt` beside it (read with
/// `--handoff xhtml`).
#[cfg(unix)]
fn fake_pdftotext(dir: &Path, n: usize, size: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let mut xhtml = String::from("<doc>\n");
    for i in 0..n {
        xhtml += &format!(
            "<page width=\"612\" height=\"792\"><flow><block><line><word xMin=\"72\" yMin=\"290\" \
             xMax=\"200\" yMax=\"300\" fontName=\"F\" fontSize=\"{size}\" color=\"#000000\" \
             baseline=\"298\">Page{i}</word></line></block></flow></page>\n"
        );
    }
    xhtml += "</doc>\n";
    let exe = dir.join("pdftotext");
    let args = dir.join("args.txt");
    std::fs::write(&exe, format!("#!/bin/sh\necho \"$@\" > '{}'\ncat <<'EOF'\n{xhtml}EOF\n", args.display())).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

/// A stand-in pdftotext that records its arguments in `argv` and, when they set a time limit
/// (-timeout or -timeout-per-page above 0), sleeps far past it unless it stops itself as the
/// real one does: after -timeout seconds it exits with status 6. With no limit it exits 0 at
/// once, writing nothing.
#[cfg(unix)]
fn sleeping_pdftotext(dir: &Path, argv: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let exe = dir.join("pdftotext");
    std::fs::write(
        &exe,
        format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\nt=0; p=0\n\
             while [ $# -gt 0 ]; do case \"$1\" in -timeout) t=$2;; -timeout-per-page) p=$2;; esac; shift; done\n\
             if [ \"$t\" -gt 0 ] || [ \"$p\" -gt 0 ]; then\n\
             sleep 30 & s=$!\n( sleep \"$t\"; kill $s 2>/dev/null ) &\n\
             wait $s && exit 0\nexit 6\nfi\nexit 0\n",
            argv.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

#[cfg(unix)]
#[test]
fn estimate_body_succeeds_when_the_input_ends_before_the_sample() {
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-estimate-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    // 10 pages: fewer than the 32 with text of the sample
    let fake = fake_pdftotext(&scratch.0, 10, "11");
    for args in [
        &["--stream", "--estimate-body", "x.pdf"][..],
        // no window: the sample is the whole document
        &["--estimate-body", "x.pdf"],
        // a range shorter than the sample
        &["--stream", "--estimate-body", "-f", "2", "-l", "3", "x.pdf"],
        &["--window", "2", "--body-pages", "200", "--estimate-body", "x.pdf"],
    ] {
        let r = run(&fake, &[&["--handoff", "xhtml"][..], args].concat());
        assert_eq!(r.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
        let est: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(est["body_size"], 11, "{args:?}");
        assert_eq!(est["body_color"], "#000000", "{args:?}");
        assert_eq!(est["body_sample_pages"], 10, "{args:?}");
    }
    // still exit status 2 when nothing is read (not the fork)
    if Path::new("/bin/true").is_file() {
        let r = run(Path::new("/bin/true"), &["--stream", "--estimate-body", "x.pdf"]);
        assert_eq!(r.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&r.stderr).contains("no <page>"));
    }
}

#[cfg(unix)]
#[test]
fn every_estimate_is_accepted_back_as_the_body() {
    // sizes a hostile PDF can set through its text matrix
    for (k, size) in ["0.2", "20000", "-12", "1e308", "12.25"].into_iter().enumerate() {
        let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-roundtrip-{}-{k}", std::process::id())));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let fake = fake_pdftotext(&scratch.0, 3, size);
        let r = run(&fake, &["--handoff", "xhtml", "--stream", "--estimate-body", "x.pdf"]);
        assert_eq!(r.status.code(), Some(0), "{size}");
        let est: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
        let (bs, bc) = (est["body_size"].to_string(), est["body_color"].as_str().unwrap().to_string());
        let back = run(
            &fake,
            &["--handoff", "xhtml", "--stream", "--body-size", &bs, "--body-color", &bc, "-f", "2", "-l", "2", "x.pdf"],
        );
        assert_eq!(back.status.code(), Some(0), "{size} -> {bs}: {}", String::from_utf8_lossy(&back.stderr));
    }
}

#[cfg(unix)]
#[test]
fn a_range_reads_the_window_either_side_by_default() {
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-ctx-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let fake = fake_pdftotext(&scratch.0, 50, "10");
    let read = |args: &[&str]| {
        let r = run(&fake, &[&["--handoff", "xhtml"][..], args, &["-f", "20", "-l", "25", "x.pdf"]].concat());
        assert_eq!(r.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
        let a = std::fs::read_to_string(scratch.0.join("args.txt")).unwrap();
        let a: Vec<&str> = a.split_whitespace().collect();
        let at = |f: &str| a[a.iter().position(|x| *x == f).unwrap() + 1].to_string();
        (at("-f"), at("-l"))
    };
    let p = |f: &str, l: &str| (f.to_string(), l.to_string());
    assert_eq!(read(&["--stream"]), p("16", "29"));
    assert_eq!(read(&["--window", "2"]), p("18", "27"));
    assert_eq!(read(&["--window", "2", "--context", "0"]), p("20", "25"));
    assert_eq!(read(&["--stream", "--context", "3"]), p("17", "28"));
    // no window: repetition is judged over the whole document, which context cannot give
    assert_eq!(read(&[]), p("20", "25"));
}

#[test]
fn window_and_body_options_are_bounded() {
    let bad = |args: &[&str]| {
        let r = Command::new(PDFTOMARKDOWN).args(args).arg("x.pdf").env("PDFTOTEXT", "/nonexistent").output().unwrap();
        assert_eq!(r.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&r.stderr).to_string();
        // the usage text is whole, with the window and body options
        assert!(!err.contains("%WINDOW%") && err.contains("--body-pages N"), "{err}");
    };
    bad(&["--window", "65"]);
    bad(&["--body-pages", "257"]);
    bad(&["--body-pages", "0"]);
    bad(&["--context", "65"]);
    bad(&["--body-size", "0.49"]);
    bad(&["--body-size", "1000.5"]);
    bad(&["--body-size", "5e-324"]);
    bad(&["--body-color", &"c".repeat(65)]);
    bad(&["-f", "50", "-l", "40"]);
    // the bounds themselves are accepted (then pdftotext cannot run: status 1)
    for args in [
        &["--window", "64", "--body-pages", "256", "--context", "64"][..],
        &["--body-size", "0.5"],
        &["--body-size", "1000"],
    ] {
        let r = Command::new(PDFTOMARKDOWN).args(args).arg("x.pdf").env("PDFTOTEXT", "/nonexistent").output().unwrap();
        assert_eq!(r.status.code(), Some(1), "{args:?}: {}", String::from_utf8_lossy(&r.stderr));
    }
}

#[cfg(unix)]
#[test]
fn pdftotext_always_runs_under_a_time_limit() {
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-timeout-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let argv = scratch.0.join("argv.txt");
    let fake = sleeping_pdftotext(&scratch.0, &argv);
    let last_run = || std::fs::read_to_string(&argv).unwrap().lines().last().unwrap_or_default().to_string();

    // the default bound is passed without page facts, and a run past it fails (1, not 6) with a
    // fixed message and no Markdown
    let start = std::time::Instant::now();
    let out = run(&fake, &["--text-timeout", "1", "--text-timeout-per-page", "0", "x.pdf"]);
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
    assert_eq!(out.status.code(), Some(1), "{message}");
    assert!(out.stdout.is_empty());
    // the fake's shell may report its killed `sleep` ("Terminated") before our message
    assert_eq!(
        message.trim_end().lines().last().unwrap_or_default(),
        "pdftomarkdown: pdftotext ran past its time limit (status 6; see --text-timeout); no Markdown",
        "{message}"
    );
    assert!(last_run().contains("-timeout 1 -timeout-per-page 0 -timeout-max 3600"), "{}", last_run());

    // every part turned off (the defaults, with no option, are checked against the real
    // pdftotext in page_facts.rs)
    let out = run(&fake, &["--text-timeout", "0", "--text-timeout-per-page", "0", "--text-timeout-max", "0", "x.pdf"]);
    // no limit: the fake writes nothing at once (no <page>: exit status 2)
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(last_run().contains("-timeout 0 -timeout-per-page 0 -timeout-max 0"), "{}", last_run());

    // bad values are usage errors, before pdftotext runs
    let runs = std::fs::read_to_string(&argv).unwrap().lines().count();
    for (opt, v) in [("--text-timeout", "-1"), ("--text-timeout-per-page", "86401"), ("--text-timeout-max", "x")] {
        let out = run(&fake, &[opt, v, "x.pdf"]);
        assert_eq!(out.status.code(), Some(2), "{opt} {v}");
    }
    let out = run(&fake, &["--text-timeout", "5", "--images-plan", "plan.json", "--images-dir", "d", "x.pdf"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(std::fs::read_to_string(&argv).unwrap().lines().count(), runs);
}

/// A stand-in pdftotext that records its arguments in `argv` and exits with `status`, writing
/// nothing.
#[cfg(unix)]
fn exiting_pdftotext(dir: &Path, argv: &Path, status: u8) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let exe = dir.join(format!("pdftotext-{status}"));
    std::fs::write(&exe, format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit {status}\n", argv.display())).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

#[cfg(unix)]
#[test]
fn pdftotext_memory_limit_and_content_budget() {
    let scratch = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-limits-{}", std::process::id())));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let argv = scratch.0.join("argv.txt");
    let last_run = || std::fs::read_to_string(&argv).unwrap().lines().last().unwrap_or_default().to_string();

    // the run's content budget (8) and memory (9): exit status 1, a fixed message, no Markdown
    for (status, message) in [
        (8, "pdftomarkdown: pdftotext exceeded the document's decoded content budget (status 8); no Markdown"),
        (9, "pdftomarkdown: pdftotext ran out of memory (status 9; see --text-max-memory); no Markdown"),
    ] {
        let fake = exiting_pdftotext(&scratch.0, &argv, status);
        let out = run(&fake, &["x.pdf"]);
        assert_eq!(out.status.code(), Some(1), "{status}");
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim_end(), message);
        // pdftotext's own -max-memory default unless one is given
        assert!(!last_run().contains("-max-memory"), "{}", last_run());
    }

    // --text-max-memory is passed through
    let fake = exiting_pdftotext(&scratch.0, &argv, 9);
    for v in ["0", "512", "1073741824"] {
        run(&fake, &["--text-max-memory", v, "x.pdf"]);
        assert!(last_run().contains(&format!("-max-memory {v}")), "{}", last_run());
    }
    // bad values are usage errors, before pdftotext runs
    let runs = std::fs::read_to_string(&argv).unwrap().lines().count();
    for v in ["-1", "1073741825", "x", "1.5"] {
        let out = run(&fake, &["--text-max-memory", v, "x.pdf"]);
        assert_eq!(out.status.code(), Some(2), "{v}");
    }
    let out = run(&fake, &["--text-max-memory", "512", "--images-plan", "plan.json", "--images-dir", "d", "x.pdf"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(std::fs::read_to_string(&argv).unwrap().lines().count(), runs);
}

fn json_records(stdout: &[u8]) -> Vec<serde_json::Value> {
    std::str::from_utf8(stdout).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[test]
fn jsonl_layout_keeps_source_page_order_and_geometry() {
    let Some(exe) = pdftotext() else { return };
    let dir = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-jsonl-layout-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let pdf = dir.0.join("parts.pdf");
    std::fs::write(&pdf, tiny_pdf()).unwrap();
    let output = run(&exe, &["--jsonl-layout", "--math", pdf.to_str().unwrap()]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let rows = json_records(&output.stdout);
    assert_eq!(rows[0]["params"]["display_math_paragraphs"], true);
    let blocks: Vec<_> = rows.iter().filter(|r| r["type"] == "layout").collect();
    assert!(blocks.iter().any(|r| r["data"]["kind"] == "paragraph"));
    assert!(blocks.iter().any(|r| r["data"]["kind"] == "table"));
    for (i, block) in blocks.iter().enumerate() {
        assert_eq!(block["data"]["order"], i);
        assert_eq!(block["target"]["pages"], serde_json::json!([1]));
        let bounds = &block["target"]["boxes"][0]["bbox"];
        assert!(bounds[2].as_f64().unwrap() > bounds[0].as_f64().unwrap());
        assert!(bounds[3].as_f64().unwrap() > bounds[1].as_f64().unwrap());
    }
    assert_eq!(rows.last().unwrap()["layout_dropped"], 0);
}

#[test]
fn jsonl_reassembles_markdown_with_page_boundaries_and_ranges() {
    let Some(exe) = pdftotext() else { return };
    let dir = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-jsonl-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let pdf = dir.0.join("book.pdf");
    std::fs::write(&pdf, book_pdf(12)).unwrap();
    let input = pdf.to_str().unwrap();
    for mode in [vec![], vec!["--stream"], vec!["--spill-pages", "1"]] {
        let flags = [&["-f", "4", "-l", "9", "--page-markers", "--page-info", "--report"][..], &mode].concat();
        let plain = run(&exe, &[&flags[..], &[input]].concat());
        let out = run(&exe, &[&flags[..], &["--jsonl", input]].concat());
        assert!(plain.status.success() && out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let records = json_records(&out.stdout);
        assert_eq!(records[0]["format"], "doppler-pages/1");
        let mut markdown = Vec::new();
        let mut pages = 0;
        let mut facts = 0;
        for record in &records {
            match record["type"].as_str().unwrap() {
                "md" => {
                    let at = markdown.len();
                    markdown.extend_from_slice(record["data"]["text"].as_str().unwrap().as_bytes());
                    assert_eq!(record["data"]["at"], at);
                    assert_eq!(record["target"]["md"], serde_json::json!([at, markdown.len()]));
                }
                "page" => {
                    pages += 1;
                    assert_eq!(record["target"]["pages"], serde_json::json!([pages + 3]));
                }
                "facts" => facts += 1,
                _ => {}
            }
        }
        assert_eq!(pages, 6);
        assert_eq!(facts, 6);
        assert!(
            records.iter().any(|r| r["type"] == "furniture" && r["data"]["text"] == "Generated Press Confidential")
        );
        assert_eq!(markdown, plain.stdout);
        let end = records.last().unwrap();
        assert_eq!(end["type"], "end");
        assert_eq!(end["status"], "ok");
        assert_eq!(end["pages"], pages);
        assert_eq!(end["bytes"], markdown.len());
        assert_eq!(end["report"], serde_json::from_slice::<serde_json::Value>(&out.stderr).unwrap());
    }
}

#[cfg(unix)]
#[test]
fn jsonl_closes_a_partially_written_stream_on_extractor_failure() {
    let dir = Scratch(std::env::temp_dir().join(format!("pdftomarkdown-jsonl-fail-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let exe = failing_pdftotext(&dir.0);
    let out = run(&exe, &["--jsonl", "--handoff", "xhtml", "--window", "0", "--body-pages", "1", "x.pdf"]);
    assert_eq!(out.status.code(), Some(1));
    let records = json_records(&out.stdout);
    let end = records.last().unwrap();
    assert_eq!(end["type"], "end");
    assert_eq!(end["status"], "error");
    assert_eq!(end["pages"], 2);
    assert_eq!(end["bytes"], "first\x0csecond".len());
}

#[test]
fn jsonl_refuses_incompatible_output_modes_before_conversion() {
    for flags in [&["--estimate-body"][..], &["--images-plan", "unused"], &["--furniture-out", "unused"]] {
        let out = run(Path::new("/nonexistent/pdftotext"), &[&["--jsonl"], flags, &["x.pdf"]].concat());
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--jsonl"));
    }
}

#[cfg(unix)]
#[test]
fn jsonl_rejects_a_facts_descriptor_duplicating_stdout() {
    let dir = Scratch(std::env::temp_dir().join(format!("jsonl-facts-fd-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("out");
    for stdout in [Stdio::piped(), Stdio::from(std::fs::File::create(&file).unwrap())] {
        let result = Command::new("sh")
            .args(["-c", "exec \"$1\" --jsonl --page-facts-fd 3 input.pdf 3>&1", "sh", PDFTOMARKDOWN])
            .stdout(stdout)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty() && std::fs::metadata(&file).unwrap().len() == 0);
        assert!(String::from_utf8_lossy(&result.stderr).contains("must be separate"));
    }

    let Some(exe) = pdftotext() else { return };
    std::fs::write(dir.0.join("input.pdf"), tiny_pdf()).unwrap();
    let result = Command::new("sh")
        .args(["-c", "exec \"$1\" --jsonl --page-facts-fd 3 input.pdf 3>facts", "sh", PDFTOMARKDOWN])
        .env("PDFTOTEXT", exe)
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(json_records(&result.stdout).last().unwrap()["pages"], 1);
    assert!(std::fs::metadata(dir.0.join("facts")).unwrap().len() > 0);
}
