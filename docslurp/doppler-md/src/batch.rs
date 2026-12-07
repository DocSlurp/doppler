//! `pdftomarkdown [OPTIONS] --batch MANIFEST.jsonl`: many conversions in one process. Each line
//! of MANIFEST (or stdin for `-`) is a JSON object, `{"input": "a.pdf", "output": "a.md", ...}`,
//! whose other keys are options of that file (see [`file_args`]); the options on the command line
//! apply to every file, before its own. pdftotext runs as a `-worker` (see `worker.rs`), so
//! exec, linking and Poppler's initialisation are paid once, while every file still gets a fresh
//! pdftotext process (forked from the worker), its own time, memory and work limits, and its
//! own converter. Results are JSON Lines on stdout (`pdftomarkdown-batch/1`): a header line, a
//! line per manifest line, and a summary line. Each file's Markdown goes to a temporary file
//! beside its output, renamed into place when the Markdown is complete (exit status 0, 5 or 6);
//! a failed file leaves no output. Messages that a single run prints on stderr are in the file's
//! line (`messages`, and `report` with `"report": true`).

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::{Host, convert_args, diag, worker};

/// The result lines' schema.
pub const SCHEMA: &str = "pdftomarkdown-batch/1";
/// Options a batch refuses on its command line: each names one file's output (a new folder or
/// file), or is not a batch option at all.
const PER_FILE_ONLY: [&str; 9] = [
    "--images-dir",
    "--images-resume",
    "--images-plan",
    "--images-plan-out",
    "--page-facts",
    "--page-facts-fd",
    "--furniture-out",
    "-h",
    "--help",
];

/// The batch's manifest file: its path and (device, inode), from the descriptor read (no
/// `--furniture-out` may replace it). Unset for a manifest on stdin (stdin is checked itself).
pub static MANIFEST: std::sync::OnceLock<(PathBuf, (u64, u64))> = std::sync::OnceLock::new();

/// The longest manifest line (bytes); a longer one is reported as invalid and skipped.
const MAX_LINE: usize = 1 << 20;

/// `Some(exit status)` when `args` ask for a batch (`--batch` among the options).
pub fn main(args: &[OsString]) -> Option<u8> {
    let at = args.iter().take_while(|a| *a != "--").position(|a| a == "--batch")?;
    let Some(manifest) = args.get(at + 1) else {
        return Some(usage("--batch needs a MANIFEST (JSON Lines, or - for stdin)"));
    };
    let mut common: Vec<OsString> = args[..at].to_vec();
    common.extend_from_slice(&args[at + 2..]);
    // the options every file gets; inputs come from the manifest. Options that name one
    // file's own output (or are not batch options) belong on its line
    let mut takes_value = false;
    for a in &common {
        let s = a.to_str().unwrap_or("");
        if !takes_value && PER_FILE_ONLY.contains(&s) {
            return Some(usage(&format!("{s} is not an option for every file of a batch")));
        }
        if !takes_value && (s == "--" || s == "--batch" || !s.starts_with('-') || s == "-") {
            return Some(usage(&format!(
                "a batch takes its inputs from the manifest: unexpected {}",
                Path::new(a).display()
            )));
        }
        takes_value = !takes_value && option_takes_value(s);
    }
    let input: Box<dyn BufRead> = if manifest == "-" {
        Box::new(std::io::stdin().lock())
    } else {
        match std::fs::File::open(manifest) {
            Ok(f) => {
                use std::os::unix::fs::MetadataExt;
                match f.metadata() {
                    Ok(m) => {
                        let _ = MANIFEST.set((PathBuf::from(manifest), (m.dev(), m.ino())));
                    }
                    Err(e) => {
                        diag::message(format!("pdftomarkdown: --batch {}: {e}", Path::new(manifest).display()));
                        return Some(2);
                    }
                }
                Box::new(std::io::BufReader::new(f))
            }
            Err(e) => {
                diag::message(format!("pdftomarkdown: --batch {}: {e}", Path::new(manifest).display()));
                return Some(2);
            }
        }
    };
    let exe = match crate::pdftotext() {
        Ok(exe) => exe,
        Err(e) => {
            diag::message(format!("pdftomarkdown: {e}"));
            return Some(1);
        }
    };
    Some(run(input, &common, &exe))
}

fn usage(msg: &str) -> u8 {
    diag::message(format!("pdftomarkdown: {msg}"));
    2
}

/// Whether option `s` takes a value (so the next argument is not an input).
fn option_takes_value(s: &str) -> bool {
    use doppler_md::extract::settings::Settings;
    matches!(
        s,
        "--window"
            | "--body-pages"
            | "--body-size"
            | "--body-color"
            | "--heading-levels"
            | "--context"
            | "--params"
            | "-f"
            | "-l"
            | "--opw"
            | "--upw"
            | "-opw"
            | "-upw"
            | "--page-facts"
            | "--page-facts-fd"
            | "--page-facts-level"
            | "--page-facts-include"
            | "--scan-min-coverage"
            | "--scan-max-words"
            | "--scan-layer-overlap"
            | "--text-timeout"
            | "--text-timeout-per-page"
            | "--text-timeout-max"
            | "--text-max-memory"
            | "--spill-pages"
            | "--images-plan-out"
            | "--images-plan"
            | "--furniture-out"
    ) || Settings::takes(s) == Some(true)
}

/// The batch: header, a line per manifest line, summary. Exit status 0 when every file
/// converted with status 0, else 1 (each file's status is in its line).
fn run(mut input: Box<dyn BufRead>, common: &[OsString], exe: &Path) -> u8 {
    let start = Instant::now();
    let mut pool = worker::Pool::default();
    pool.start(exe);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let header = json!({
        "schema": SCHEMA,
        "type": "header",
        "version": env!("CARGO_PKG_VERSION"),
        "worker": pool.using_worker(),
    });
    if writeln!(out, "{header}").and_then(|_| out.flush()).is_err() {
        return 1;
    }
    let (mut files, mut ok, mut failed) = (0usize, 0usize, 0usize);
    let mut line = Vec::new();
    let mut number = 0usize;
    loop {
        line.clear();
        let read = read_line(&mut input, &mut line);
        number += 1;
        let result = match read {
            Ok(None) => break,
            Ok(Some(true)) => invalid(number, format!("line longer than {MAX_LINE} bytes")),
            Ok(Some(false)) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(Some(false)) => convert_line(number, &line, common, exe, &mut pool),
            Err(e) => {
                diag::message(format!("pdftomarkdown: reading the manifest: {e}"));
                let summary = summary(files, ok, failed, &pool, start, 1);
                let _ = writeln!(out, "{summary}");
                return 1;
            }
        };
        files += 1;
        if result.get("exit_code").and_then(Value::as_u64) == Some(0) {
            ok += 1;
        } else {
            failed += 1;
        }
        if writeln!(out, "{result}").and_then(|_| out.flush()).is_err() {
            return 1;
        }
    }
    let code = if failed == 0 { 0 } else { 1 };
    let summary = summary(files, ok, failed, &pool, start, code);
    if writeln!(out, "{summary}").and_then(|_| out.flush()).is_err() {
        return 1;
    }
    code
}

fn summary(files: usize, ok: usize, failed: usize, pool: &worker::Pool, start: Instant, code: u8) -> Value {
    json!({
        "type": "summary",
        "files": files,
        "ok": ok,
        "failed": failed,
        "worker": pool.using_worker(),
        "worker_starts": pool.started,
        "worker_lost": pool.lost,
        "wall_ms": ms(start.elapsed().as_micros() as u64),
        "exit_code": code,
    })
}

fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

/// Reads one line (without its newline) into `buf`: `None` at the end, `Some(true)` when it was
/// longer than [`MAX_LINE`] (the rest of it is skipped, `buf` holds its start).
fn read_line(r: &mut dyn BufRead, buf: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    let mut any = false;
    let mut long = false;
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                return Ok(any.then_some(long));
            }
            any = true;
            let (piece, done) = match memchr::memchr(b'\n', avail) {
                Some(i) => (&avail[..i], Some(i + 1)),
                None => (avail, None),
            };
            if !long {
                if buf.len() + piece.len() > MAX_LINE {
                    long = true;
                } else {
                    buf.extend_from_slice(piece);
                }
            }
            (done.is_some(), done.unwrap_or(avail.len()))
        };
        r.consume(used);
        if done {
            return Ok(Some(long));
        }
    }
}

fn invalid(line: usize, msg: String) -> Value {
    json!({
        "type": "file",
        "line": line,
        "status": "invalid",
        "exit_code": 2,
        "messages": [format!("pdftomarkdown: manifest line {line}: {msg}")],
    })
}

/// The arguments of one manifest object's file: its option keys, then `--` and the input. A
/// key `k` is the option `--k` (`-k` for one letter; `_` reads as `-`): `true` adds it, `false`
/// and `null` leave it out, a number or string is its value. `"args"` is a list of arguments
/// taken as they are. `input`, `output` and `id` are not options.
fn file_args(obj: &Map<String, Value>) -> Result<(PathBuf, PathBuf, Vec<OsString>), String> {
    let path = |k: &str| match obj.get(k) {
        Some(Value::String(s)) if !s.is_empty() && !s.contains('\0') => Ok(PathBuf::from(s)),
        _ => Err(format!("\"{k}\" must be a path (a non-empty string)")),
    };
    let (input, output) = (path("input")?, path("output")?);
    let mut args: Vec<OsString> = Vec::new();
    for (k, v) in obj {
        match k.as_str() {
            "input" | "output" | "id" => continue,
            "args" => {
                let Value::Array(list) = v else { return Err("\"args\" must be a list of strings".into()) };
                for a in list {
                    match a {
                        Value::String(s) => args.push(s.into()),
                        _ => return Err("\"args\" must be a list of strings".into()),
                    }
                }
                continue;
            }
            _ => {}
        }
        let name_ok = !k.is_empty()
            && k.len() <= 40
            && k.starts_with(|c: char| c.is_ascii_lowercase())
            && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !name_ok {
            return Err(format!("{k:?} is not an option name"));
        }
        let flag = if k.len() == 1 { format!("-{k}") } else { format!("--{}", k.replace('_', "-")) };
        match v {
            Value::Bool(true) => args.push(flag.into()),
            Value::Bool(false) | Value::Null => {}
            Value::Number(n) => args.extend([flag.into(), n.to_string().into()]),
            Value::String(s) => args.extend([flag.into(), s.into()]),
            _ => return Err(format!("option {k:?} takes true, a number or a string")),
        }
    }
    Ok((input, output, args))
}

/// Converts one manifest line's file; its result line.
fn convert_line(line: usize, bytes: &[u8], common: &[OsString], _exe: &Path, pool: &mut worker::Pool) -> Value {
    let obj = match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(o)) => o,
        Ok(_) => return invalid(line, "not a JSON object".into()),
        Err(e) => return invalid(line, format!("not JSON ({e})")),
    };
    let id = obj.get("id").cloned();
    let mut result = Map::new();
    result.insert("type".into(), "file".into());
    result.insert("line".into(), line.into());
    if let Some(id) = &id {
        result.insert("id".into(), id.clone());
    }
    let (input, output, own) = match file_args(&obj) {
        Ok(a) => a,
        Err(e) => {
            let mut v = invalid(line, e);
            if let (Some(id), Value::Object(m)) = (id, &mut v) {
                m.insert("id".into(), id);
            }
            return v;
        }
    };
    result.insert("input".into(), input.to_string_lossy().into_owned().into());
    result.insert("output".into(), output.to_string_lossy().into_owned().into());
    let start = Instant::now();
    let mut args: Vec<OsString> = common.to_vec();
    args.extend(own);
    args.push("--".into());
    args.push(input.clone().into_os_string());
    diag::begin_capture();
    let (code, pages, usage, spilled) = match Pending::create(&input, &output) {
        Ok(pending) => match pending.file.try_clone() {
            Ok(file) => {
                let mut host = Host::batch(pool, file, &output);
                // a panic in one file's conversion fails that file, not the batch (its pdftotext
                // run is collected as the stack unwinds)
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| convert_args(args, &mut host)));
                let code = run.unwrap_or_else(|_| {
                    diag::message("pdftomarkdown: internal error converting this file".into());
                    101
                });
                let (pages, usage, spilled) = (host.pages, host.usage, host.spilled);
                let furniture = host.take_furniture();
                drop(host);
                // the Markdown is complete with 0, and with 5 and 6 (images or facts in part)
                // --furniture-out is published only after the Markdown (else it is removed)
                let code = if matches!(code, 0 | 5 | 6) {
                    match pending.commit() {
                        Ok(()) => crate::publish_furniture(furniture, code),
                        Err(e) => {
                            diag::message(format!("pdftomarkdown: {}: {e}", output.display()));
                            1
                        }
                    }
                } else {
                    code
                };
                (code, pages, usage, spilled)
            }
            Err(e) => {
                diag::message(format!("pdftomarkdown: {}: {e}", output.display()));
                (1, None, None, false)
            }
        },
        Err(e) => {
            diag::message(format!("pdftomarkdown: {}: {e}", output.display()));
            (1, None, None, false)
        }
    };
    let captured = diag::end_capture();
    let status = match code {
        0 => "ok",
        5 | 6 => "partial",
        _ => "failed",
    };
    result.insert("status".into(), status.into());
    result.insert("exit_code".into(), code.into());
    if let Some(p) = pages {
        result.insert("pages".into(), p.into());
    }
    let mut timings = Map::new();
    timings.insert("wall_ms".into(), ms(start.elapsed().as_micros() as u64).into());
    if let Some(u) = usage {
        timings.insert("text_wall_ms".into(), ms(u.wall_us).into());
        timings.insert("text_user_ms".into(), ms(u.user_us).into());
        timings.insert("text_sys_ms".into(), ms(u.sys_us).into());
        timings.insert("text_max_rss_kib".into(), u.max_rss_kib.into());
    }
    result.insert("timings".into(), timings.into());
    if spilled {
        result.insert("two_pass".into(), true.into());
    }
    result.insert("messages".into(), captured.messages.into());
    if let Some(report) = captured.report {
        result.insert("report".into(), serde_json::from_str(&report).unwrap_or(Value::String(report)));
    }
    Value::Object(result)
}

/// A file's Markdown on its way: a new temporary file beside the output, renamed over it when
/// the Markdown is complete and removed otherwise.
struct Pending {
    file: std::fs::File,
    tmp: PathBuf,
    output: PathBuf,
    done: bool,
}

impl Pending {
    fn create(input: &Path, output: &Path) -> std::io::Result<Pending> {
        let name = output.file_name().ok_or_else(|| std::io::Error::other("the output must name a file"))?;
        // never over the input (a manifest that names the PDF as its output)
        if let (Ok(a), Ok(b)) = (std::fs::metadata(input), std::fs::metadata(output))
            && same_file(&a, &b)
        {
            return Err(std::io::Error::other("the output is the input"));
        }
        let dir = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut tmp_name = OsString::from(".");
        tmp_name.push(name);
        tmp_name.push(format!(".{}.part", std::process::id()));
        let tmp = dir.join(tmp_name);
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        Ok(Pending { file, tmp, output: output.to_path_buf(), done: false })
    }

    fn commit(mut self) -> std::io::Result<()> {
        self.file.flush()?;
        std::fs::rename(&self.tmp, &self.output)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

#[cfg(unix)]
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(_: &std::fs::Metadata, _: &std::fs::Metadata) -> bool {
    false
}
