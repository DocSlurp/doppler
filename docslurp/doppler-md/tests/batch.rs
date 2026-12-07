//! `pdftomarkdown --batch`: every file's Markdown and exit status are a single run's, whatever
//! the order of the files and with or without the pdftotext worker; failures (bad input, a
//! worker that stops) stay with their file. And `--spill-pages`: a two-pass conversion writes
//! the same bytes as holding the pages. Needs the DocSlurp pdftotext (`$PDFTOTEXT` or
//! `../../build/utils/pdftotext`, built with `-worker`); skipped (passing) without one.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

mod toolchain;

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

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("pdftomarkdown-batch-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A PDF of `pages` pages (Helvetica), each with a running header, a heading, a paragraph, a
/// small table and a page number.
fn pdf(title: &str, pages: usize) -> Vec<u8> {
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        String::new(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    let mut kids = Vec::new();
    for i in 0..pages {
        let mut c = format!("BT /F1 9 Tf 72 760 Td ({title} handbook) Tj ET\n");
        c += &format!("BT /F1 18 Tf 72 720 Td (Section {}) Tj ET\n", i + 1);
        c += &format!("BT /F1 11 Tf 72 690 Td (These are the notes of page {} of {title}.) Tj ET\n", i + 1);
        for (r, row) in [["Part", "Count"], ["Bolt", "12"], ["Nut", "30"]].iter().enumerate() {
            for (x, cell) in [72, 220].iter().zip(row) {
                c += &format!("BT /F1 11 Tf {x} {} Td ({cell}) Tj ET\n", 650 - 16 * r);
            }
        }
        c += &format!("BT /F1 9 Tf 300 40 Td ({}) Tj ET\n", i + 1);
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

fn single(pdftotext: &Path, args: &[String]) -> Output {
    Command::new(PDFTOMARKDOWN).args(args).env("PDFTOTEXT", pdftotext).stdin(Stdio::null()).output().unwrap()
}

fn batch(pdftotext: &Path, manifest: &Path, common: &[&str]) -> (Vec<Value>, Output) {
    let out = Command::new(PDFTOMARKDOWN)
        .args(common)
        .arg("--batch")
        .arg(manifest)
        .env("PDFTOTEXT", pdftotext)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let lines = String::from_utf8(out.stdout.clone())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON: {l}: {e}")))
        .collect();
    (lines, out)
}

/// (manifest object, the same options as command-line arguments)
fn cases(dir: &Scratch) -> Vec<(Value, Vec<String>)> {
    let files = [("alpha", 1), ("beta", 3), ("gamma", 12), ("delta", 1)];
    for (name, pages) in files {
        std::fs::write(dir.path(&format!("{name}.pdf")), pdf(name, pages)).unwrap();
    }
    std::fs::write(dir.path("broken.pdf"), b"%PDF-1.4\nthis is not a PDF\n").unwrap();
    let p = |n: &str| dir.path(n).display().to_string();
    let o = |n: &str| dir.path(&format!("{n}.md")).display().to_string();
    let mut v = vec![
        (serde_json::json!({"input": p("alpha.pdf"), "output": o("alpha"), "id": 1}), vec![]),
        (serde_json::json!({"input": p("beta.pdf"), "output": o("beta-html"), "html": true}), vec!["--html".into()]),
        (
            serde_json::json!({"input": p("gamma.pdf"), "output": o("gamma-range"), "f": 2, "l": 5}),
            vec!["-f".into(), "2".into(), "-l".into(), "5".into()],
        ),
        (
            serde_json::json!({"input": p("gamma.pdf"), "output": o("gamma-stream"), "stream": true}),
            vec!["--stream".into()],
        ),
        (
            serde_json::json!({"input": p("gamma.pdf"), "output": o("gamma-spill"), "spill_pages": 2}),
            vec!["--spill-pages".into(), "2".into()],
        ),
        (
            serde_json::json!({"input": p("beta.pdf"), "output": o("beta-markers"), "args": ["--page-markers"]}),
            vec!["--page-markers".into()],
        ),
        (serde_json::json!({"input": p("broken.pdf"), "output": o("broken")}), vec![]),
        (serde_json::json!({"input": p("missing.pdf"), "output": o("missing")}), vec![]),
        (
            serde_json::json!({"input": p("delta.pdf"), "output": o("delta"), "window": 99}),
            vec!["--window".into(), "99".into()],
        ),
        (
            serde_json::json!({"input": p("delta.pdf"), "output": o("delta-ok"), "report": true}),
            vec!["--report".into()],
        ),
        (
            serde_json::json!({"input": p("beta.pdf"), "output": o("beta-records"), "jsonl": true}),
            vec!["--jsonl".into()],
        ),
    ];
    for (obj, args) in &mut v {
        args.push("--".into());
        args.push(obj["input"].as_str().unwrap().to_string());
    }
    v
}

fn write_manifest(path: &Path, objs: &[&Value], extra: &str) {
    let mut s = String::new();
    for o in objs {
        s += &format!("{o}\n");
    }
    s += extra;
    std::fs::write(path, s).unwrap();
}

/// Checks a batch's lines against single runs of the same files.
fn check_batch(pdftotext: &Path, run_with: &Path, dir: &Scratch, order: &[usize], tag: &str) -> Vec<Value> {
    let cases = cases(dir);
    let manifest = dir.path(&format!("manifest-{tag}.jsonl"));
    let objs: Vec<&Value> = order.iter().map(|&i| &cases[i].0).collect();
    write_manifest(&manifest, &objs, "\nnot json\n{\"input\": 3}\n");
    // the outputs of earlier batches are gone, so a file that fails cannot pass on a stale one
    for (obj, _) in &cases {
        let _ = std::fs::remove_file(obj["output"].as_str().unwrap());
    }
    let (lines, out) = batch(run_with, &manifest, &[]);
    let header = &lines[0];
    assert_eq!(header["type"], "header", "{tag}");
    assert_eq!(header["schema"], "pdftomarkdown-batch/1");
    let summary = lines.last().unwrap();
    assert_eq!(summary["type"], "summary");
    assert_eq!(summary["files"].as_u64().unwrap() as usize, order.len() + 2, "{tag}: {summary}");
    let results = &lines[1..lines.len() - 1];
    assert_eq!(results.len(), order.len() + 2);
    let mut failed = 0;
    for (k, &i) in order.iter().enumerate() {
        let (obj, args) = &cases[i];
        let r = &results[k];
        let want = single(pdftotext, args);
        let want_code = want.status.code().unwrap() as u64;
        assert_eq!(r["exit_code"].as_u64().unwrap(), want_code, "{tag}: {obj} -> {r}");
        let output = Path::new(obj["output"].as_str().unwrap());
        if want_code == 0 {
            let got = std::fs::read(output).unwrap_or_else(|e| panic!("{tag}: {}: {e}", output.display()));
            assert_eq!(got, want.stdout, "{tag}: {obj}: Markdown differs from a single run");
            assert_eq!(r["status"], "ok");
        } else {
            failed += 1;
            assert!(!output.exists(), "{tag}: a failed file leaves no output: {}", output.display());
            assert_eq!(r["status"], "failed");
            assert!(!r["messages"].as_array().unwrap().is_empty(), "{tag}: a failure says why: {r}");
        }
        if obj.get("report").is_some() {
            let single_report: Value =
                serde_json::from_str(String::from_utf8_lossy(&want.stderr).lines().next().unwrap()).unwrap();
            assert_eq!(r["report"], single_report, "{tag}: the report is the single run's");
        }
        if let Some(id) = obj.get("id") {
            assert_eq!(&r["id"], id);
        }
    }
    assert_eq!(results[order.len()]["status"], "invalid");
    assert_eq!(results[order.len() + 1]["status"], "invalid");
    assert_eq!(summary["failed"].as_u64().unwrap() as usize, failed + 2);
    assert_eq!(out.status.code(), Some(1), "{tag}: some files failed");
    // no temporary file is left beside the outputs
    for e in std::fs::read_dir(&dir.0).unwrap() {
        let name = e.unwrap().file_name();
        assert!(!name.to_string_lossy().ends_with(".part"), "{tag}: left {name:?}");
    }
    lines
}

#[test]
fn batch_writes_what_single_runs_write() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("batch", "the DocSlurp pdftotext with -max-memory (PDFTOTEXT)");
        return;
    };
    let dir = Scratch::new("same");
    let n = cases(&dir).len();
    let forward: Vec<usize> = (0..n).collect();
    let lines = check_batch(&pdftotext, &pdftotext, &dir, &forward, "forward");
    assert_eq!(lines[0]["worker"], true, "the worker starts");
    assert_eq!(lines.last().unwrap()["worker_starts"], 1);
    assert_eq!(lines.last().unwrap()["worker_lost"], 0);
    let first = &lines[1];
    assert!(first["timings"]["text_user_ms"].is_number(), "worker timings: {first}");
    assert_eq!(first["pages"], 1);
    // reversed and interleaved: no file's output depends on the files before it
    let reversed: Vec<usize> = (0..n).rev().collect();
    check_batch(&pdftotext, &pdftotext, &dir, &reversed, "reversed");
    check_batch(&pdftotext, &pdftotext, &dir, &[2, 0, 2, 4, 3, 0, 9, 9], "repeated");
}

#[test]
fn batch_without_a_worker_falls_back_to_processes() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("batch", "the DocSlurp pdftotext with -max-memory (PDFTOTEXT)");
        return;
    };
    let dir = Scratch::new("fallback");
    let wrapper = dir.path("pdftotext-no-worker");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\n[ \"$1\" = -worker ] && exit 99\nexec '{}' \"$@\"\n", pdftotext.display()),
    )
    .unwrap();
    make_executable(&wrapper);
    let n = cases(&dir).len();
    let lines = check_batch(&pdftotext, &wrapper, &dir, &(0..n).collect::<Vec<_>>(), "fallback");
    assert_eq!(lines[0]["worker"], false);
}

#[test]
fn batch_restarts_a_worker_that_stops() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("batch", "the DocSlurp pdftotext with -max-memory (PDFTOTEXT)");
        return;
    };
    if Command::new("python3")
        .arg("-c")
        .arg("import socket; socket.recv_fds")
        .output()
        .map_or(true, |o| !o.status.success())
    {
        toolchain::skip("batch", "python3 with socket.recv_fds");
        return;
    }
    let dir = Scratch::new("lost");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_text_worker.py");
    let wrapper = dir.path("pdftotext-fake-worker");
    std::fs::write(
        &wrapper,
        format!("#!/bin/sh\nREAL_PDFTOTEXT='{}' exec python3 -I '{}' \"$@\"\n", pdftotext.display(), fake.display()),
    )
    .unwrap();
    make_executable(&wrapper);
    for name in ["one", "kill-worker", "two"] {
        std::fs::write(dir.path(&format!("{name}.pdf")), pdf(name, 2)).unwrap();
    }
    let manifest = dir.path("m.jsonl");
    let objs: Vec<Value> = ["one", "kill-worker", "two"]
        .iter()
        .map(|n| serde_json::json!({"input": dir.path(&format!("{n}.pdf")), "output": dir.path(&format!("{n}.md"))}))
        .collect();
    write_manifest(&manifest, &objs.iter().collect::<Vec<_>>(), "");
    let (lines, out) = batch(&wrapper, &manifest, &[]);
    assert_eq!(lines[0]["worker"], true, "{lines:?}");
    assert_eq!(lines[1]["status"], "ok", "{}", lines[1]);
    assert_eq!(lines[2]["status"], "failed", "{}", lines[2]);
    assert!(lines[2]["messages"][0].as_str().unwrap().contains("worker"), "{}", lines[2]);
    assert!(!dir.path("kill-worker.md").exists());
    assert_eq!(lines[3]["status"], "ok", "the batch goes on: {}", lines[3]);
    let summary = &lines[4];
    assert_eq!(summary["worker_lost"], 1, "{summary}");
    assert_eq!(summary["worker_starts"], 2, "{summary}");
    assert_eq!(out.status.code(), Some(1));
    for n in ["one", "two"] {
        let want = single(&pdftotext, &[dir.path(&format!("{n}.pdf")).display().to_string()]);
        assert_eq!(std::fs::read(dir.path(&format!("{n}.md"))).unwrap(), want.stdout);
    }
}

#[test]
fn batch_refuses_bad_arguments() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("batch", "the DocSlurp pdftotext with -max-memory (PDFTOTEXT)");
        return;
    };
    let dir = Scratch::new("args");
    std::fs::write(dir.path("a.pdf"), pdf("a", 1)).unwrap();
    let manifest = dir.path("m.jsonl");
    let a = dir.path("a.pdf");
    write_manifest(
        &manifest,
        &[
            &serde_json::json!({"input": a, "output": dir.path("x.md"), "page_facts_fd": 5}),
            &serde_json::json!({"input": a, "output": dir.path("y.md"), "batch": "m.jsonl"}),
            &serde_json::json!({"input": a, "output": a}),
            &serde_json::json!({"input": "-", "output": dir.path("z.md")}),
            &serde_json::json!({"input": a, "output": dir.path("w.md"), "Bad Key": true}),
        ],
        "",
    );
    let (lines, _) = batch(&pdftotext, &manifest, &[]);
    assert_eq!(lines[1]["exit_code"], 2, "{}", lines[1]);
    assert_eq!(lines[2]["exit_code"], 2, "{}", lines[2]);
    assert_eq!(lines[3]["exit_code"], 1, "{}", lines[3]);
    assert_eq!(std::fs::read(&a).unwrap(), pdf("a", 1), "the input is untouched");
    assert_eq!(lines[4]["exit_code"], 2, "{}", lines[4]);
    assert_eq!(lines[5]["status"], "invalid", "{}", lines[5]);
    // options naming one file's output are not for every file
    let out = Command::new(PDFTOMARKDOWN)
        .args(["--page-facts", "facts.jsonl", "--batch"])
        .arg(&manifest)
        .env("PDFTOTEXT", &pdftotext)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    // an input on the command line is not a batch
    let out = Command::new(PDFTOMARKDOWN)
        .arg("--batch")
        .arg(&manifest)
        .arg(&a)
        .env("PDFTOTEXT", &pdftotext)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn spill_pages_write_the_same_bytes() {
    let Some(pdftotext) = pdftotext() else {
        toolchain::skip("batch", "the DocSlurp pdftotext with -max-memory (PDFTOTEXT)");
        return;
    };
    let dir = Scratch::new("spill");
    let file = dir.path("long.pdf");
    std::fs::write(&file, pdf("long", 40)).unwrap();
    let f = file.display().to_string();
    // --body-pages without a window samples the first pages: no two passes (they estimate over
    // the whole document), the same bytes
    for extra in [
        vec![],
        vec!["--html".to_string()],
        vec!["--report".into()],
        vec!["--page-markers".into(), "-f".into(), "3".into()],
        vec!["--report".into(), "--body-pages".into(), "2".into()],
    ] {
        let run = |spill: &str| {
            let mut args = extra.clone();
            args.extend(["--spill-pages".into(), spill.into(), f.clone()]);
            single(&pdftotext, &args)
        };
        let held = run("0");
        assert_eq!(held.status.code(), Some(0));
        for spill in ["1", "7", "39"] {
            let two = run(spill);
            assert_eq!(two.status.code(), Some(0));
            assert_eq!(two.stdout, held.stdout, "--spill-pages {spill} {extra:?}");
            assert_eq!(two.stderr, held.stderr, "--spill-pages {spill} {extra:?}: report");
        }
    }
}

fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}
