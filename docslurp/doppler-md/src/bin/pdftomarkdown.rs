//! `pdftomarkdown [--html] [--strict] [--report] [--params JSON] [-f N] [-l N] [--opw PW]
//! [--upw PW] [--] FILE.pdf`: PDF to Markdown in one step. Runs the DocSlurp fork's
//! `pdftotext -q -bbox-layout -wordmeta -rules -annots -compact-layout -records FILE -`, converts
//! its layout records (or, with `--handoff xhtml` or `--math`, its XHTML) as they arrive and
//! writes the pages joined with form feeds on stdout. By default every page
//! waits for the whole document; `--stream` (or `--window N`) writes each page once the next N
//! are complete and the body sample (`--body-pages`, 16 pages with text) is taken, holding the
//! larger of the two. `--context N` (default: the window) reads N pages around a `-f`/`-l`
//! range for repetition without writing them; with `--body-size`/`--body-color` the range's
//! pages are the same bytes as in a whole run with the same window. `--strict` drops
//! `-compact-layout` (full-precision coordinates): the same bytes as piping
//! `pdftotext -bbox-layout -wordmeta -rules -annots` into `doppler-md`.
//!
//! `--images-dir DIR` also writes the marked pictures and figures (rendered by `pdfregions`)
//! to DIR where the Markdown's links point. Plain Markdown stdout closes before extraction.
//! With `--jsonl`, image records and the closing record follow extraction. Exit status 5 when the Markdown was written and the images only in part
//! (DIR and its manifest kept), 6 when extraction failed (DIR removed).
//!
//! pdftotext is `$PDFTOTEXT` if set, else the `pdftotext` next to this executable; never one from
//! `PATH` (without either the run fails with exit status 1 and names the release download).
//! Exit status 2 for bad arguments or output without a `<page>` (a
//! pdftotext that is not the fork), 1 when pdftotext cannot be run or exits non-zero
//! (including its time limit, always passed: its own status 6, which is not ours).

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use doppler_md::extract::outdir::{NewFile, OutDir, ReplaceFile, dest_key_following, dev_ino};
use doppler_md::extract::regions::{self, Renderer};
use doppler_md::extract::settings::Settings;
use doppler_md::extract::{manifest, plan, resume};
use doppler_md::{Options, Params, TableFormat};

#[path = "../batch.rs"]
mod batch;
#[path = "../cli.rs"]
mod cli;
#[path = "../diag.rs"]
mod diag;
#[path = "../facts_file.rs"]
mod facts_file;
#[path = "../jsonl.rs"]
mod jsonl;
#[path = "../scan_thresholds.rs"]
mod scan_thresholds;
#[path = "../worker.rs"]
mod worker;

/// Every diagnostic below goes through [`diag`]: to stderr, or into a batch file's result line.
macro_rules! eprintln {
    ($($t:tt)*) => {
        crate::diag::message(format!($($t)*))
    };
}

use facts_file::FactsFile;
use scan_thresholds::ScanThresholds;

const USAGE: &str = "\
usage: pdftomarkdown [--jsonl] [--html] [--math] [--markers] [--strict] [--stream | --window N] [--body-pages N]
                     [--body-size PT] [--body-color C] [--report] [--params JSON] [-f N] [-l N] [--context N]
                     [--heading-levels size|rank] [--estimate-body] [--opw PW] [--upw PW]
                     [--images-dir DIR [image options]] [--spill-pages N] [--furniture-out FILE] [--] FILE.pdf
       pdftomarkdown [options for every file] --batch MANIFEST.jsonl|-

  --jsonl        write a UTF-8 JSON Lines stream with independent records. Concatenate the
                 md records in order to recover the Markdown; the end record closes the run.
                 In batch mode each manifest output gets its own stream. Furniture is included;
                 --furniture-out cannot be combined with --jsonl.
  --jsonl-layout include reading-order block types and available bounding boxes (implies --jsonl).
  --html         write tables as HTML <table> blocks (prose stays Markdown)
  --join-page-tables  join compatible tables across consecutive page slots; the report
                 lists their page spans. Incompatible with --markers and --images-dir.
                 Bounded by --window, or 16 pages without a window.
  --math         read typeset math (pdftotext -glyphs) and write it as LaTeX: $...$ inline,
                 $$...$$ display; doubtful formulas stay text (report: mathUncertainPages, and
                 mathUncertainRegions: page, bbox and reason of each, to crop for a vision model)
  --markers      mark where pictures sit in the text: ![image](images/page-0012/image-003.webp)
                 between paragraphs or inside a line, and charts and diagrams drawn with paths:
                 ![image](images/page-0012/figure-001.svg) (pdftotext -images); report: images.
                 The link is the image's path under --images-dir, the same with or without it
  --table-markers  only the table markers of --markers: <!-- doppler:table method=M confidence=C -->
                 before each table (confidence 0.00-1.00, empty when too large to judge);
                 report: tables (per-table confidence and its components)
  --page-markers start each page with <!-- doppler:page N --> (its PDF page number); report:
                 page_numbers. Pages are also joined by form feeds: chunk k is page first+k
%WINDOW%  --page-info    report: page_info, per page its crop box size as pdfinfo prints it, its word and
                 invisible-word counts, and its text layer (none, invisible, visible or mixed)
  --strict       full-precision layout coordinates (pdftotext without -compact-layout):
                 the same output as `pdftotext -bbox-layout -wordmeta -rules -annots | doppler-md`
  --handoff records|xhtml
                 how pdftotext hands the layout over: binary records (pdftotext -records,
                 the default; not with --math) or XHTML. The output is the same; xhtml is
                 for debugging and for pdftotext builds without -records
  --report       print a one-line JSON report to stderr (it always has the body_size and
                 body_color used, and with -f/-l a range object: see --context)
  --params JSON  override layout tuning parameters
  -f N, -l N     first and last page to convert
  --context N    with -f/-l: also read the N pages before -f and after -l (within the document),
                 0 to 64 (default: the --window, 0 without one), for repetition and the body
                 estimate; they are not written or reported (with --markers the pages before
                 are laid out, charged to the document's work budget). With N at least the
                 window and --body-size/--body-color from the whole document, the pages are
                 the same bytes as in a whole-document run with the same window; the report's
                 range.identity lists what can still differ
  --estimate-body  print the body estimate (JSON: body_size, body_color, ...) on stdout
                 and stop once it is fixed (reads only the sample pages, or every page read
                 when the sample is longer); no Markdown. Give the values back exactly
  --opw, --upw   owner and user password (also -opw, -upw); as with pdftotext they are
                 visible in the process list
  --furniture-out FILE  also write the lines removed as running headers, footers and page
                 numbers to FILE, as JSON Lines (doppler-furniture/1, ASCII only): a header line
                 {\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}, one line per removed line
                 {\"type\":\"line\",\"page\":N,\"edge\":\"top\"|\"bottom\",\"text\":\"...\"} (N as
                 --page-markers prints it; edge: the line's baseline in the upper or lower half
                 of the page), and {\"type\":\"end\",\"lines\":N,\"truncated\":B}. Only pages
                 written (not context pages); at most 8 lines a page, 512 characters a line and
                 20000 lines (truncated: true when a cap was hit). FILE's folder is reached
                 without symbolic links and held; the lines are staged there (mode 0600) and
                 renamed over FILE once the run ends with status 0, 5 or 6 (a batch: after its
                 Markdown); a failed conversion leaves none. FILE must be absent or a regular
                 file and not the input, stdout, the batch output or another output (exit
                 status 2). The Markdown and report are unchanged; exit status 6 when FILE
                 could not be written. The text is the document's (untrusted)
  --furniture-margins  opt-in outer-margin geometry metadata alongside --furniture-out
                 ({\"type\":\"margin\",...}) or --jsonl (type: \"margin\" annotations) for kept
                 horizontal lines in the outer 13% top/bottom margin separated from the body
                 by a vertical gap or wide horizontal rule; Markdown and report are unchanged

  --spill-pages N  without --window or --stream every page waits for the last one: past N
                 pages read (default 256; or 64 MiB of pdftotext output), convert in two passes
                 over a temporary copy of pdftotext's output in $TMPDIR instead of holding the
                 pages: memory stays flat, the Markdown and report are the same bytes (0: hold
                 every page)

batch (--batch MANIFEST, - for stdin): one process converts many files, with one pdftotext
worker (forked per file, so each file still gets a fresh pdftotext, its own time and memory
limits and its own converter). Each MANIFEST line is a JSON object {\"input\": \"a.pdf\",
\"output\": \"a.md\", ...}: its other keys are that file's options, after the command line's (a key
k is --k, -k for one letter, _ for -; true adds a flag, a number or string is its value;
\"args\": [...] adds arguments as they are; \"id\" is echoed). The Markdown goes to a temporary file
beside the output, renamed over it when complete (exit status 0, 5 or 6); a failed file leaves
none. Stdout is JSON Lines (pdftomarkdown-batch/1): a header line, one line per manifest line
(status ok, partial, failed or invalid; exit_code, the single run's; pages; timings; messages,
which a single run prints on stderr; report with --report), and a summary line. Exit status 0
when every file converted, 1 otherwise, 2 for a usage error.

pdftotext time limit (always on: 60 s plus 1 s per page of the range, at most 3600 s; past it
the conversion fails with exit status 1 and no Markdown, and stderr says pdftotext ran past
its time limit; with --window or --stream the pages already written stay written):
  --text-timeout S            seconds for the run, before the per-page seconds (60; 0: none)
  --text-timeout-per-page P   seconds added per page of the range (1; 0: none)
  --text-timeout-max M        cap on the total (3600; 0: no cap); --text-timeout 0
                              --text-timeout-per-page 0 runs pdftotext without a limit
                              (each 0 to 86400)
  --text-max-memory MiB       pdftotext's address-space limit (pdftotext -max-memory: 4096; 0:
                              none); past it the conversion fails with exit status 1. pdftotext
                              also stops a run whose decoded page content passes its budget
                              (64 MiB plus 1 MiB a page read, at most 4 GiB): exit status 1


image links (with --markers or --images-dir; they shape the Markdown):
  --images-link-prefix P      put before each image path in the links (images/); empty, or up to
                              128 bytes of A-Z a-z 0-9 . _ ~ / - ending in /, relative, no ..
  --raster-format webp|png    pictures (webp: lossy, lossless where the crop holds text)
  --vector-format svg|webp|png  vector figures (svg; a refused or too large SVG becomes a
                              lossless PNG inside an SVG, so the link stays valid)
  --images-repeats MODE       skip or link (a repeat of an earlier picture links to its file and
                              gets none; the manifest names it: repeat_of), or keep (its own
                              file) (default skip)
  --scan-pages MODE           a full-page scan (images cover --scan-min-coverage of the page,
                              at most --scan-max-words visible words). copy (default): a scan
                              that can be copied as its own bytes (copyable, upright, a JPEG or
                              bilevel stream) starts the page with
                              ![page N scan](images/page-0012/image-001.jpg), then its OCR text;
                              the file is its JPEG (.jpg) or 1-bit .png. Any other scan (JPEG
                              2000, Flate, a visible page number, tiles, layers, turned,
                              covered or overlaid, after a rebuilt xref) gets no marker and no
                              file: its page image comes from the host's page rendering. A
                              copyable scan before a rebuilt xref found later keeps its marker
                              with no file (not-extracted, copy, error xref): render that page
                              too.
                              image: as copy, but other scans are decoded or rendered
                              (--raster-format) by Doppler. render: always rendered. skip:
                              placed as any picture, never extracted

image extraction (implies --markers; files where the links point: DIR/page-0012/image-003.webp,
DIR/page-0012/figure-001.svg, and DIR/manifest.jsonl, written last, listing every image and
file (JSON Lines, doppler-images/3: a header line, one line per image, one per batch, and an
end line with the line counts and the SHA-256 of the lines before it; a file without a valid
end line is incomplete); DIR and its page folders are created 0700 and files 0600 whatever the umask; stdout is
closed once plain Markdown is complete, or after the end record with --jsonl):
  --images-dir DIR            write the marked pictures and figures to DIR, which must not exist
  --images-min-side N[px|pt]  no file under this smallest side (24px: pixels at the dpi)
  --raster-quality N          lossy WebP quality (90)
  --raster-lossless           lossless WebP for every picture
  --report-timing             with --report: also images_ms and images_cpu_ms (not deterministic)
  --raster-method N           lossy WebP encoder effort, 0 (fastest) to 6 (4)
  --lossless-method N         lossless WebP encoder effort, 0 to 6 (4); with
  --lossless-quality N        lossless effort 0 to 100 (50): lower is faster, a little larger,
                              and decodes to the same pixels
  --svg-precision 1|2         decimals of a point in SVG coordinates (1)
  --svg-max-bytes N           largest SVG kept (512KiB)
  --images-dpi N              raster resolution, 36 to 600 (150)
  --images-batch-pages N      pages per extraction batch (64): one pdfregions each, with the
                              budgets below; a batch over budget keeps its files, the rest of
                              it is not-extracted (manifest: reason, cut_page) and the next goes on;
                              two failed batches in a row, or three in all (timeout, deadline,
                              renderer, the scans' budget) stop the rest (aborted); a stop by
                              --images-max or --images-max-bytes alone is not a failure, and its
                              images are resumable
  --images-max N              most files per batch (500); --images-max-bytes N (256MiB) per
                              batch; --images-max-file-bytes N (8MiB): that file only
  --images-timeout S          renderer time per batch (120)
  --images-doc-max-bytes N    most bytes for the document (4GiB); then the rest is not extracted
  --images-deadline S         time for the whole extraction (120 + 0.5 per converted page, at most
                              3600); then the rest is not extracted (deadline)
  --images-confine MODE       pdfregions -confine: require, auto or off (auto)
  --images-pages A-B          extract only figures on pages A to B (all); the Markdown still
                              covers every converted page
  --scan-dpi N                rendered scans (--scan-pages image: tiles, layers, turned,
                              covered; --scan-pages render): 36 to 300 (200)
  --scan-max-dpi N            --scan-pages image: a decoded scan finer than this is scaled down
                              to it (300)
  --scan-max N                most scan files per batch (1000); --scan-max-bytes N (1GiB) per
                              batch. Scans have their own budget, apart from --images-max and
                              --images-max-bytes; a scan over it is not-extracted (budget) and the
                              batch goes on
  --images-plan-out FILE      with --markers (or --images-dir): also write the images plan (what
                              extraction needs from this conversion, exactly) to FILE, which must
                              not exist; its folder is reached without following symbolic links.
                              The Markdown and report are unchanged; exit status 6 when the plan
                              could not be written
  --images-plan FILE          with --images-dir: extract from a plan written by an earlier run,
                              without running pdftotext or converting again (no Markdown, no
                              --report); the same files and manifest as extracting after a
                              conversion. The plan is bound to that run: give the same FILE.pdf
                              (same bytes), -f/-l, --params, --strict, --stream/--window, --math,
                              --html, image link options and the --scan-... thresholds, and the same
                              pdftomarkdown version,
                              or it is refused (exit status 2)
  --images-resume DIR         instead of --images-dir: finish an earlier run's DIR, extracting
                              only its resumable images (stopped by a budget, time limit or the
                              abort rule) to the paths the Markdown links, never replacing a
                              file; the manifest is replaced (resumes + 1). Give the same FILE.pdf
                              and the same conversion and image options (or --images-plan PLAN);
                              the budgets, batch size, time limits and --images-confine may
                              change. A manifest.jsonl that is not doppler-images/3 (a version 2
                              manifest.json too), is truncated or altered (end line, counts,
                              SHA-256), names another PDF or other settings, or is missing is
                              refused (exit status 2, nothing touched); a hard failure keeps
                              the old manifest and files and removes only the new ones (6); 0
                              complete, 5 still partial
  --images-resume-pages A-B   with --images-resume: retry only the resumable images on pages A
                              to B (N for one); the others stay resumable for a later resume.
                              Not bound into the manifest's settings; exit 5 while any remain
  Exit status 5: Markdown written, images in part (DIR and manifest.jsonl kept; its end line:
  complete false; why per image and per batch). 6: Markdown written, extraction failed (DIR
  removed), or the images plan could not be written.

page facts (doppler-page-facts/1 JSON lines: a doc line, one line per page, a run line;
computed by pdftotext on the same pass, written unchanged, never on stdout; see
docslurp/page-facts/README.md):
  --page-facts FILE           write them to FILE, which must not exist (mode 0600; its folder
                              is reached without following symbolic links). FILE appears when
                              pdftotext has finished, before image extraction; a FILE
                              without a run line is incomplete (pdftotext failed)
  --page-facts-fd N           write them to descriptor N (3 or more), open for writing and
                              inherited from the caller (the image renderer does not keep it)
  A facts write that fails (the reader closed it, say) keeps the Markdown: exit status 6.
  pdftotext's time limit (--text-timeout) applies with or without them.
  --page-facts-level L        basic (default) or full
  --page-facts-include LIST   families added to basic: fonts,oddtext,images-detail,vectors,
                              forms,annots,ocg,structure,mathtables,scan-regions
  --page-facts-timing         add factsMs, totalMs and peakRssKiB (not deterministic)

scan test (pdftotext's: changes which pages are scans in the Markdown, the images and the facts;
a changed threshold is recorded on the facts doc line, scanThresholds):
  --scan-min-coverage F       share of the page one image, or the images together, must cover,
                              in (0,1] (0.85)
  --scan-max-words N          a page with more visible words is not a scan (20)
  --scan-layer-overlap F      share of the page a second image on the scan must cover to make it
                              layered, in (0,1] (0.5)

--recover-fonts recovers missing text mappings from embedded glyph names and verified font outlines.
pdftotext is $PDFTOTEXT, else pdftotext next to this executable; never one from PATH.
It must be the DocSlurp fork (-bbox-layout -wordmeta -rules -annots -compact-layout). pdfregions
(image extraction) is $PDFREGIONS, else pdfregions next to this executable, else on PATH.
";

/// pdftotext's time limit, always passed: `base` seconds plus `per_page` a page of the range,
/// at most `max` (0: none of that part; pdftotext exits with status 6 past it). Plain
/// pdftotext still has per-draw costs no other bound covers (a large direct XObject
/// dictionary is parsed again on every Do), so a run is never left unbounded by default.
struct TextTimeout {
    base: u32,
    per_page: u32,
    max: u32,
}

impl Default for TextTimeout {
    fn default() -> Self {
        TextTimeout { base: 60, per_page: 1, max: 3600 }
    }
}

impl TextTimeout {
    /// pdftotext's own range for each value.
    const MAX_SECONDS: u32 = 86400;

    fn apply(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        let n = value
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|n| *n <= Self::MAX_SECONDS)
            .ok_or_else(|| format!("{option} needs whole seconds from 0 to {}", Self::MAX_SECONDS))?;
        match option {
            "--text-timeout" => self.base = n,
            "--text-timeout-per-page" => self.per_page = n,
            _ => self.max = n,
        }
        Ok(())
    }

    /// The batch worker's own deadline for a job, past pdftotext's: the cap plus a margin
    /// (0: none, when there is no cap).
    fn backstop(&self) -> u32 {
        if self.max > 0 { self.max.saturating_add(30) } else { 0 }
    }

    fn pdftotext_args(&self) -> [OsString; 6] {
        [
            "-timeout".into(),
            self.base.to_string().into(),
            "-timeout-per-page".into(),
            self.per_page.to_string().into(),
            "-timeout-max".into(),
            self.max.to_string().into(),
        ]
    }
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) = batch::main(&args) {
        return ExitCode::from(code);
    }
    let mut text = worker::Processes { stdin: true };
    let mut host = Host::single(&mut text);
    ExitCode::from(convert_args(args, &mut host))
}

/// Where one conversion's Markdown goes and how it runs pdftotext: stdout and a process for
/// a single run, a file and the worker for a batch's file.
pub struct Host<'a> {
    out: Output,
    text: &'a mut dyn worker::Spawner,
    /// a batch file: some options are not per file, and the input must be a file
    batch: bool,
    /// filled in by the conversion: pages converted (for a batch's result line)
    pages: Option<usize>,
    /// pdftotext's resource use, when its worker measured it
    usage: Option<worker::Usage>,
    /// the input went through a temporary file (two passes)
    spilled: bool,
    /// a batch file's Markdown destination (no other output may name it)
    output: Option<PathBuf>,
    /// `--furniture-out`, staged once the Markdown was complete; published after the run's
    /// status is known (a batch: after its Markdown is renamed into place)
    furniture: Option<ReplaceFile>,
}

/// The Markdown's destination.
pub enum Output {
    Stdout,
    File(std::fs::File),
}

impl<'a> Host<'a> {
    pub fn single(text: &'a mut dyn worker::Spawner) -> Self {
        Host {
            out: Output::Stdout,
            text,
            batch: false,
            pages: None,
            usage: None,
            spilled: false,
            output: None,
            furniture: None,
        }
    }

    pub fn batch(text: &'a mut dyn worker::Spawner, out: std::fs::File, output: &Path) -> Self {
        Host {
            out: Output::File(out),
            text,
            batch: true,
            pages: None,
            usage: None,
            spilled: false,
            output: Some(output.to_path_buf()),
            furniture: None,
        }
    }

    /// The staged `--furniture-out` file, to publish once the Markdown is in place.
    pub fn take_furniture(&mut self) -> Option<ReplaceFile> {
        self.furniture.take()
    }
}

/// Publishes a staged `--furniture-out` file when the run's status says the Markdown was
/// written (0, 5 or 6); the status after it (6 when only the publish failed). Otherwise the
/// staged file is removed.
pub fn publish_furniture(staged: Option<ReplaceFile>, code: u8) -> u8 {
    match staged {
        Some(f) if matches!(code, 0 | 5 | 6) => match f.commit() {
            Ok(()) => code,
            Err(e) => {
                eprintln!("pdftomarkdown: --furniture-out: {e}");
                6
            }
        },
        _ => code,
    }
}

impl Output {
    fn writer(&self) -> std::io::Result<Box<dyn std::io::Write>> {
        Ok(match self {
            Output::Stdout => Box::new(std::io::stdout().lock()),
            Output::File(f) => Box::new(f.try_clone()?),
        })
    }

    /// A line of output instead of Markdown (`--estimate-body`).
    fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut w = self.writer()?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()
    }

    /// The Markdown is complete: a reader of stdout sees EOF while the process goes on (a
    /// batch's file is finished by the batch).
    fn close(&self) {
        if let Output::Stdout = self {
            close_stdout();
        }
    }
}

/// One conversion from its arguments (without the program name); its exit status.
fn convert_args(args: Vec<OsString>, host: &mut Host<'_>) -> u8 {
    let mut params = Params::default();
    let mut opts = Options::default();
    let mut jsonl = false;
    let mut jsonl_layout = false;
    let mut want_report = false;
    let mut strict = false;
    let mut handoff: Option<bool> = None;
    let mut win = cli::WindowArgs::default();
    let mut context: Option<usize> = None;
    let mut estimate = false;
    let mut page_sizes = false;
    let mut join_page_tables = false;
    // pdftotext options, in order
    let mut pass: Vec<OsString> = Vec::new();
    let mut passwords: Vec<OsString> = Vec::new();
    let mut images = Settings::default();
    let (mut first, mut last): (Option<i32>, Option<i32>) = (None, None);
    let mut input: Option<OsString> = None;
    let (mut plan_out, mut plan_in): (Option<OsString>, Option<OsString>) = (None, None);
    let (mut facts_path, mut facts_fd): (Option<OsString>, Option<u32>) = (None, None);
    let mut facts_opts: Vec<OsString> = Vec::new();
    let mut furniture_out: Option<PathBuf> = None;
    let mut furniture_margins = false;
    let mut scan = ScanThresholds::default();
    let mut text_timeout = TextTimeout::default();
    let mut text_limits_set = false;
    let mut spill_pages = cli::SPILL_PAGES;
    // pdftotext -max-memory, passed only when given (pdftotext's default otherwise)
    let mut text_max_memory: Option<u32> = None;
    let mut args = args.into_iter();
    let mut options_done = false;
    while let Some(a) = args.next() {
        let s = if options_done { None } else { a.to_str() };
        let Some(s) = s else {
            if input.is_some() {
                return usage_error("too many arguments");
            }
            input = Some(a);
            continue;
        };
        let mut next = || args.next().and_then(|v| v.into_string().ok());
        match win.take(s, &mut next) {
            Some(Ok(())) => continue,
            Some(Err(e)) => return usage_error(&e),
            None => {}
        }
        match s {
            "-h" | "--help" if !host.batch => {
                print!("{}", USAGE.replace("%WINDOW%", cli::WINDOW_HELP));
                return 0;
            }
            "--batch" | "--page-facts-fd" | "--images-plan" | "-h" | "--help" if host.batch => {
                return usage_error(&format!("{s} is not an option of a batch file"));
            }
            "--spill-pages" => {
                match args.next().and_then(|n| n.into_string().ok()).and_then(|n| n.parse::<usize>().ok()) {
                    Some(n) => spill_pages = n,
                    None => return usage_error("--spill-pages needs a number of pages (0: never)"),
                }
            }
            "--" => options_done = true,
            "--jsonl" => jsonl = true,
            "--jsonl-layout" => {
                jsonl = true;
                jsonl_layout = true;
            }
            "--report" => want_report = true,
            "--html" => opts.tables = TableFormat::Html,
            "--join-page-tables" => join_page_tables = true,
            "--recover-fonts" => pass.push("-recover-fonts".into()),
            "--math" => opts.math = true,
            "--markers" => opts.markers = true,
            "--table-markers" => opts.table_markers = true,
            "--page-info" => page_sizes = true,
            "--page-markers" => opts.page_markers = true,
            "--strict" => strict = true,
            "--handoff" => match args.next().as_ref().and_then(|v| v.to_str()) {
                Some("records") => handoff = Some(true),
                Some("xhtml") => handoff = Some(false),
                _ => return usage_error("--handoff needs records or xhtml"),
            },
            "--estimate-body" => estimate = true,
            "--context" => match args.next().and_then(|n| n.into_string().ok()).and_then(|n| n.parse::<usize>().ok()) {
                Some(n) if n <= cli::MAX_CONTEXT => context = Some(n),
                _ => return usage_error(&format!("--context needs a number of pages from 0 to {}", cli::MAX_CONTEXT)),
            },
            "--params" => {
                let Some(json) = args.next().and_then(|j| j.into_string().ok()) else {
                    return usage_error("--params needs a JSON object");
                };
                if let Err(e) = params.apply_json(&json) {
                    eprintln!("pdftomarkdown: {e}");
                    return 2;
                }
            }
            // poppler reads page numbers into an int with atoi: keep them in 1..=i32::MAX
            "-f" | "-l" => match args.next().and_then(|n| n.into_string().ok()).and_then(|n| n.parse::<i32>().ok()) {
                Some(n) if n >= 1 => *(if s == "-f" { &mut first } else { &mut last }) = Some(n),
                _ => return usage_error(&format!("{s} needs a page number from 1 to {}", i32::MAX)),
            },
            "--opw" | "--upw" | "-opw" | "-upw" => {
                let Some(pw) = args.next() else {
                    return usage_error(&format!("{s} needs a password"));
                };
                pass.push(format!("-{}", s.trim_start_matches('-')).into());
                pass.push(pw.clone());
                passwords.push(format!("-{}", s.trim_start_matches('-')).into());
                passwords.push(pw);
            }
            "--page-facts" => {
                let Some(path) = args.next() else {
                    return usage_error("--page-facts needs a FILE");
                };
                facts_path = Some(path);
            }
            "--page-facts-fd" => {
                match args.next().and_then(|n| n.into_string().ok()).and_then(|n| n.parse::<u32>().ok()) {
                    Some(n) if (3..=i32::MAX as u32).contains(&n) => facts_fd = Some(n),
                    _ => return usage_error("--page-facts-fd needs a descriptor number of 3 or more"),
                }
            }
            "--page-facts-level" => match args.next().as_deref().and_then(|l| l.to_str()) {
                Some(l @ ("basic" | "full")) => facts_opts.extend(["-page-facts-level".into(), l.into()]),
                _ => return usage_error("--page-facts-level needs basic or full"),
            },
            "--page-facts-include" => {
                const FAMILIES: [&str; 10] = [
                    "fonts",
                    "oddtext",
                    "images-detail",
                    "vectors",
                    "forms",
                    "annots",
                    "ocg",
                    "structure",
                    "mathtables",
                    "scan-regions",
                ];
                match args.next().and_then(|l| l.into_string().ok()) {
                    Some(l) if l.len() < 128 && l.split(',').all(|f| f.is_empty() || FAMILIES.contains(&f)) => {
                        facts_opts.extend(["-page-facts-include".into(), l.into()])
                    }
                    _ => return usage_error(&format!("--page-facts-include needs a list of {}", FAMILIES.join(","))),
                }
            }
            "--page-facts-timing" => facts_opts.push("-page-facts-timing".into()),
            "--furniture-out" => match args.next() {
                Some(path) if !path.is_empty() => furniture_out = Some(PathBuf::from(path)),
                _ => return usage_error("--furniture-out needs a FILE"),
            },
            "--furniture-margins" => furniture_margins = true,
            "--scan-min-coverage" | "--scan-max-words" | "--scan-layer-overlap" => {
                let value = args.next().and_then(|v| v.into_string().ok());
                if let Err(e) = scan.apply(s, value.as_deref()) {
                    return usage_error(&e);
                }
            }
            "--text-timeout" | "--text-timeout-per-page" | "--text-timeout-max" => {
                let value = args.next().and_then(|v| v.into_string().ok());
                if let Err(e) = text_timeout.apply(s, value.as_deref()) {
                    return usage_error(&e);
                }
                text_limits_set = true;
            }
            "--text-max-memory" => {
                match args.next().and_then(|v| v.into_string().ok()).and_then(|v| v.parse::<u32>().ok()) {
                    Some(n) if n <= 1 << 30 => {
                        text_max_memory = Some(n);
                        text_limits_set = true;
                    }
                    _ => return usage_error("--text-max-memory needs whole MiB from 0 to 1073741824"),
                }
            }
            "--images-plan-out" | "--images-plan" => {
                let Some(path) = args.next() else {
                    return usage_error(&format!("{s} needs a FILE"));
                };
                *(if s == "--images-plan" { &mut plan_in } else { &mut plan_out }) = Some(path);
            }
            _ if Settings::takes(s).is_some() => {
                let value = if Settings::takes(s) == Some(true) { args.next() } else { None };
                let value = match value.map(|v| v.into_string()) {
                    Some(Ok(v)) => Some(v),
                    Some(Err(_)) => return usage_error(&format!("{s}: not valid UTF-8")),
                    None => None,
                };
                if let Err(e) = images.apply(s, value.as_deref()) {
                    return usage_error(&e);
                }
            }
            _ if s.starts_with('-') && s != "-" => return usage_error(&format!("unknown option {s}")),
            _ if input.is_none() => input = Some(a),
            _ => return usage_error("too many arguments"),
        }
    }
    if let (Some(f), Some(l)) = (first, last)
        && f > l
    {
        return usage_error(&format!("-f {f} is after -l {l}"));
    }
    let Some(input) = input else {
        return usage_error("no input FILE");
    };
    // records carry no glyph records, so --math reads XHTML
    let records = match handoff {
        Some(true) if opts.math => return usage_error("--handoff records does not work with --math"),
        Some(h) => h,
        None => !opts.math && RECORDS_BY_DEFAULT,
    };
    if jsonl && furniture_out.is_some() {
        return usage_error("--jsonl includes furniture and cannot be combined with --furniture-out");
    }
    if jsonl && (estimate || plan_in.is_some()) {
        return usage_error("--jsonl needs a conversion: not with --estimate-body or --images-plan");
    }
    if host.batch && input == "-" {
        return usage_error("a batch file's input must be a FILE, not standard input");
    }
    if let Err(e) = images.check() {
        return usage_error(&e);
    }
    opts.first_page = first.map(|n| n as u32);
    if images.dir.is_some() {
        if input == "-" {
            return usage_error("--images-dir needs a FILE, not standard input");
        }
        // pictures and figures are found through the markers
        opts.markers = true;
    }
    if join_page_tables && (opts.markers || estimate) {
        return usage_error("--join-page-tables does not take --markers, --images-dir or --estimate-body");
    }
    if estimate && (images.dir.is_some() || plan_in.is_some() || plan_out.is_some()) {
        return usage_error("--estimate-body takes no image options");
    }
    // the page range pdftotext reads: the range and its context, within the document (pdftotext
    // clamps -l to the last page)
    let mut window = win.window();
    // by default a range reads the furniture window either side, so its pages are judged as in
    // a whole run
    let context = context.unwrap_or(win.furniture().unwrap_or(0)).min(cli::MAX_CONTEXT) as i32;
    if let Some(f) = first {
        let read = f.saturating_sub(context).max(1);
        window.skip = (f - read) as usize;
        window.first_page = read as u32;
        pass.push("-f".into());
        pass.push(read.to_string().into());
    }
    if let Some(l) = last {
        window.emit = Some((l - first.unwrap_or(1) + 1) as usize);
        window.after = context as usize;
        pass.push("-l".into());
        pass.push(l.saturating_add(context).to_string().into());
    }
    if images.link_flags() && !opts.markers {
        return usage_error(
            "--images-link-prefix, --images-repeats, --raster-format, --vector-format and --scan-pages need --markers \
             or --images-dir",
        );
    }
    if plan_in.is_some() && (images.dir.is_none() || want_report || plan_out.is_some()) {
        return usage_error("--images-plan needs --images-dir, and takes no --report or --images-plan-out");
    }
    if plan_out.is_some() && !opts.markers {
        // without markers the report has no images: the plan would be empty
        return usage_error("--images-plan-out needs --markers (or --images-dir)");
    }
    if facts_path.is_some() && facts_fd.is_some() {
        return usage_error("--page-facts and --page-facts-fd are exclusive");
    }
    // An inherited descriptor can be a duplicate of stdout, including a pipe. Native
    // page facts on that descriptor would silently corrupt the document record stream.
    if jsonl && let Some(fd) = facts_fd {
        use std::os::unix::fs::MetadataExt;
        let identity = |n: u32| {
            std::fs::metadata(format!("/dev/fd/{n}"))
                .or_else(|_| std::fs::metadata(format!("/proc/self/fd/{n}")))
                .map(|file| (file.dev(), file.ino()))
        };
        match (identity(fd), identity(1)) {
            (Ok(facts), Ok(out)) if facts == out => {
                return usage_error("--page-facts-fd must be separate from --jsonl stdout");
            }
            (Err(_), _) | (_, Err(_)) => return usage_error("cannot check --page-facts-fd against --jsonl stdout"),
            _ => {}
        }
    }
    if furniture_margins && furniture_out.is_none() && !jsonl {
        return usage_error("--furniture-margins needs --furniture-out or --jsonl");
    }
    let want_facts = facts_path.is_some() || facts_fd.is_some();
    if !facts_opts.is_empty() && !want_facts {
        return usage_error(
            "--page-facts-level, --page-facts-include and --page-facts-timing need --page-facts or --page-facts-fd",
        );
    }
    if want_facts && plan_in.is_some() {
        return usage_error("--images-plan runs no pdftotext: it takes no --page-facts");
    }
    if text_limits_set && plan_in.is_some() {
        return usage_error("--images-plan runs no pdftotext: it takes no --text-timeout or --text-max-memory options");
    }
    if (plan_out.is_some() || plan_in.is_some()) && input == "-" {
        return usage_error("an images plan needs a FILE, not standard input");
    }
    // its folder is held from here to the rename, reached without symbolic links; no other
    // output (or the input, or stdout) may be the same file
    let furniture = match &furniture_out {
        Some(_) if estimate || plan_in.is_some() => {
            return usage_error("--furniture-out needs a conversion: not with --estimate-body or --images-plan");
        }
        Some(f) => {
            let others: Vec<(&str, &Path)> = [
                ("the input", (input != "-").then(|| Path::new(&input))),
                ("the batch output", host.output.as_deref()),
                ("--page-facts", facts_path.as_deref().map(Path::new)),
                ("--images-plan-out", plan_out.as_deref().map(Path::new)),
                ("--images-dir", images.dir.as_deref().map(Path::new)),
                ("the batch manifest", batch::MANIFEST.get().map(|(p, _)| p.as_path())),
            ]
            .into_iter()
            .filter_map(|(what, p)| Some((what, p?)))
            .collect();
            let images_dir = images.dir.as_deref().map(Path::new);
            match reserve_furniture(f, &others, images_dir, Path::new(&input), &host.out, facts_fd) {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("pdftomarkdown: --furniture-out: {e}");
                    return 2;
                }
            }
        }
        None => None,
    };
    // what an images plan is bound to, besides the PDF's bytes and the page range
    let settings = plan::settings_digest(&format!(
        "params {params:?}\nstrict {strict}\nwindow {window:?}\ncontext {context}\nmath {}\ntables {:?}\nmarkers {}\n{}{}",
        opts.math,
        opts.tables,
        opts.markers,
        images.link_style().canonical(),
        scan.canonical()
    ));
    let pages = (first.map(|n| n as u32), last.map(|n| n as u32));
    // what a manifest is bound to (a resume must repeat it): the conversion, the page range
    // and everything that shapes the files
    let files_settings = plan::settings_digest(&format!("{settings}\npages {pages:?}\n{}", images.output_canonical()));
    // name a file starting with '-' relative to the current directory, so pdftotext cannot read
    // it as an option ("-" is stdin to pdftotext)
    let file = if input.as_encoded_bytes().first() == Some(&b'-') && input != "-" {
        let mut f = OsString::from("./");
        f.push(&input);
        f
    } else {
        input
    };

    // the plan's file is checked before anything runs: it must be new, in a folder reached
    // without symbolic links
    let plan_file = match plan_out.as_deref().map(|p| NewFile::reserve(Path::new(p))) {
        Some(Ok(f)) => Some(f),
        Some(Err(e)) => {
            eprintln!("pdftomarkdown: --images-plan-out: {e}");
            return 2;
        }
        None => None,
    };
    // so is the facts file's
    let facts_file = match facts_path.as_deref().map(|p| NewFile::reserve(Path::new(p)).and_then(FactsFile::create)) {
        Some(Ok(f)) => Some(f),
        Some(Err(e)) => {
            eprintln!("pdftomarkdown: --page-facts: {e}");
            return 2;
        }
        None => None,
    };
    let facts_target = facts_file.as_ref().map(|f| f.raw_fd() as u32).or(facts_fd);
    if let Some(fd) = facts_target {
        let mut args: Vec<OsString> = vec!["-page-facts-fd".into(), fd.to_string().into()];
        // the context pages read around a range are not the caller's: facts for the range only
        if context > 0 {
            for (flag, page) in [("-page-facts-f", first), ("-page-facts-l", last)] {
                if let Some(n) = page {
                    args.extend([flag.into(), n.to_string().into()]);
                }
            }
        }
        args.append(&mut facts_opts);
        facts_opts = args;
    }
    facts_opts.extend(scan.pdftotext_args());
    // pdftotext always runs under a wall-clock bound scaled from the page count
    facts_opts.extend(text_timeout.pdftotext_args());
    if let Some(n) = text_max_memory {
        facts_opts.extend(["-max-memory".into(), n.to_string().into()]);
    }
    let spill = (spill_pages > 0).then_some(cli::Spill {
        after_pages: spill_pages,
        after_bytes: cli::SPILL_AFTER_BYTES,
        max_bytes: cli::SPILL_MAX_BYTES,
    });
    // the folder is created before anything runs: it must be new (a resumed one must exist,
    // with a manifest bound to this PDF and these settings)
    let flag = if images.resume { "--images-resume" } else { "--images-dir" };
    let opened =
        images.dir.as_deref().map(|d| if images.resume { OutDir::open_existing(d) } else { OutDir::create(d) });
    let mut out_dir = match opened {
        Some(Ok(d)) => Some(d),
        Some(Err(e)) => {
            eprintln!("pdftomarkdown: {flag}: {e}");
            return 2;
        }
        None => None,
    };
    let previous = match out_dir.as_ref().filter(|_| images.resume) {
        Some(d) => {
            // read line by line (doppler-images/3); a version 2 manifest.json is refused
            let read = d.open_read(manifest::NAME).and_then(|m| {
                let Some((m, len)) = m else {
                    return Err(if d.open_read(manifest::V2_NAME)?.is_some() {
                        format!(
                            "the folder has a version 2 {} (this version reads only {}, {}): extract again",
                            manifest::V2_NAME,
                            manifest::NAME,
                            manifest::SCHEMA
                        )
                    } else {
                        format!("the folder has no {}", manifest::NAME)
                    });
                };
                if len > resume::MAX_MANIFEST_BYTES {
                    return Err(format!("{} is larger than {} bytes", manifest::NAME, resume::MAX_MANIFEST_BYTES));
                }
                let r = std::io::BufReader::new(std::io::Read::take(m, resume::MAX_MANIFEST_BYTES));
                resume::read(r, &source_sha256(&file)?, &files_settings)
            });
            match read {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("pdftomarkdown: --images-resume: refused: {e}");
                    return 2;
                }
            }
        }
        None => None,
    };
    let bound = (files_settings.as_str(), previous.as_ref());
    let code = match &plan_in {
        Some(plan) => extract_from_plan(plan, &file, pages, &settings, &images, &passwords, &mut out_dir, bound),
        None => with_jsonl(host, jsonl, pages, &params, opts.math, |host, output| {
            convert(
                &params,
                &opts,
                window,
                estimate,
                (strict, records),
                page_sizes,
                join_page_tables,
                jsonl_layout,
                furniture_margins,
                &pass,
                &file,
                want_report,
                &images,
                &passwords,
                &mut out_dir,
                plan_file.map(|f| (f, pages, settings)),
                &facts_opts,
                facts_file,
                furniture,
                bound,
                spill,
                text_timeout.backstop(),
                host,
                output,
            )
        }),
    };
    // a folder left over is a failed or skipped extraction
    if let Some(d) = out_dir {
        let _ = d.remove();
    }
    // a batch publishes it once the Markdown is renamed into place
    if host.batch { code } else { publish_furniture(host.take_furniture(), code) }
}

/// Whether pdftotext hands the layout over as records (`-records`) unless `--handoff` says
/// otherwise. Both give the same pages and report; records cost less to write and to read.
const RECORDS_BY_DEFAULT: bool = true;

/// `--images-plan-out`: the file, the page range and the image settings.
type PlanOut = (NewFile, (Option<u32>, Option<u32>), String);

struct RecordOutput {
    stream: jsonl::Stream<std::io::BufWriter<Box<dyn std::io::Write>>>,
    report: serde_json::Value,
}

#[derive(Clone)]
struct SharedRecords(std::rc::Rc<std::cell::RefCell<RecordOutput>>);

impl cli::PageSink for SharedRecords {
    fn page(&mut self, page: usize, separated: bool, markdown: &str) -> std::io::Result<()> {
        let mut records = self.0.borrow_mut();
        records.stream.markdown(page, separated, markdown)?;
        records.stream.page(page)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.borrow_mut().stream.flush()
    }
}

/// Frame one conversion, including error returns from the child process or side outputs.
fn with_jsonl(
    host: &mut Host<'_>,
    enabled: bool,
    pages: (Option<u32>, Option<u32>),
    params: &Params,
    math: bool,
    convert: impl FnOnce(&mut Host<'_>, Option<SharedRecords>) -> u8,
) -> u8 {
    if !enabled {
        return convert(host, None);
    }
    let stream = host.out.writer().and_then(|out| {
        let mut effective = params.to_json_value();
        effective["display_math_paragraphs"] = (math || params.display_math_paragraphs).into();
        jsonl::Stream::new(std::io::BufWriter::new(out), serde_json::json!([pages.0.unwrap_or(1), pages.1]), effective)
    });
    let stream = match stream {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!("pdftomarkdown: writing JSONL header: {e}");
            return 1;
        }
    };
    let records = SharedRecords(std::rc::Rc::new(std::cell::RefCell::new(RecordOutput {
        stream,
        report: serde_json::Value::Null,
    })));
    let code = convert(host, Some(records.clone()));
    let status = match code {
        0 => "ok",
        5 | 6 => "partial",
        _ => "error",
    };
    let mut records = records.0.borrow_mut();
    let report = records.report.take();
    if let Err(e) = records.stream.end(status, code, report) {
        eprintln!("pdftomarkdown: writing JSONL end record: {e}");
        return 1;
    }
    code
}

/// Runs pdftotext, converts, and extracts the images when asked (`out_dir` is taken once
/// extraction succeeds).
#[allow(clippy::too_many_arguments)]
fn convert(
    params: &Params,
    opts: &Options,
    window: doppler_md::Window,
    estimate: bool,
    (strict, records): (bool, bool),
    page_sizes: bool,
    join_page_tables: bool,
    jsonl_layout: bool,
    furniture_margins: bool,
    pass: &[OsString],
    file: &OsString,
    want_report: bool,
    images: &Settings,
    passwords: &[OsString],
    out_dir: &mut Option<OutDir>,
    plan_out: Option<PlanOut>,
    facts_opts: &[OsString],
    mut facts_file: Option<FactsFile>,
    furniture: Option<ReplaceFile>,
    (files_settings, previous): (&str, Option<&resume::Previous>),
    spill: Option<cli::Spill>,
    deadline: u32,
    host: &mut Host<'_>,
    output: Option<SharedRecords>,
) -> u8 {
    // the plan names the bytes converted: hash them first
    let plan_out = match plan_out.map(|(f, pages, settings)| binding(file, pages, settings).map(|b| (f, b))) {
        Some(Ok(p)) => Some(p),
        Some(Err(e)) => {
            eprintln!("pdftomarkdown: --images-plan-out: {e}");
            return 1;
        }
        None => None,
    };
    let exe = match pdftotext() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("pdftomarkdown: {e}");
            return 1;
        }
    };
    // the facts descriptor is inherited by pdftotext only
    if let Some(f) = &facts_file
        && let Err(e) = f.set_inheritable(true)
    {
        eprintln!("pdftomarkdown: --page-facts: {e}");
        return 1;
    }
    let mut args: Vec<OsString> =
        ["-q", "-bbox-layout", "-wordmeta", "-rules", "-annots"].iter().map(OsString::from).collect();
    for (on, flag) in [
        (!strict, "-compact-layout"),
        (records, "-records"),
        (opts.math, "-glyphs"),
        (opts.markers, "-images"),
        (page_sizes, "-crop-sizes"),
    ] {
        if on {
            args.push(flag.into());
        }
    }
    args.extend(pass.iter().cloned());
    args.extend(facts_opts.iter().cloned());
    args.push(file.clone());
    args.push("-".into());
    let facts = facts_file.as_ref().and_then(|f| Some((f.fd()?, f.raw_fd())));
    let window = if estimate { doppler_md::Window { emit: Some(0), ..window } } else { window };
    let run = match &output {
        Some(records) => Ok(cli::Run::with_page_sink(params, opts, window, Box::new(records.clone()))),
        None => host.out.writer().map(|out| cli::Run::with_output(params, opts, window, out)),
    };
    let child = host.text.spawn(&exe, &args, facts, deadline);
    if let Some(f) = &facts_file
        && let Err(e) = f.set_inheritable(false)
    {
        eprintln!("pdftomarkdown: --page-facts: {e}");
        if let Ok(mut c) = child {
            c.kill();
            let _ = c.wait();
        }
        return 1;
    }
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pdftomarkdown: cannot run {}: {e}", exe.display());
            return 1;
        }
    };
    let mut run = match run {
        Ok(run) => run,
        Err(e) => {
            eprintln!("pdftomarkdown: {e}");
            child.kill();
            let _ = child.wait();
            return 1;
        }
    };
    let no_page = format!(
        "no <page> in the output of {} (probably not the DocSlurp pdftotext, which needs \
         -bbox-layout -wordmeta -rules -annots)",
        exe.display()
    );
    if output.is_some() {
        run.collect_record_metadata(jsonl_layout);
    }
    if records {
        run.read_records();
    }
    if let Some(spill) = spill {
        run.spill(spill);
    }
    if join_page_tables && !run.enable_page_table_joining() {
        return usage_error("cannot join page tables with marker mode");
    }
    if estimate {
        run.stop_at_body();
    }
    run.set_link_style(images.link_style());
    if furniture_margins {
        run.collect_furniture_margins();
    } else if furniture.is_some() || output.is_some() {
        run.collect_furniture();
    }
    let read = match child.take_stdout() {
        Some(mut out) => run.read_from(&mut out),
        None => Ok(()),
    };
    host.spilled = run.spilled();
    // a malformed record stream: nothing more is read, and pdftotext need not finish
    if read.is_err() && records {
        child.kill();
    }
    if estimate && read.is_ok() && run.body_known() && !run.content_truncated() {
        // the sample is complete: the rest of the document is not needed
        child.kill();
        let _ = child.wait();
        drop(child);
        let (report, _) = run.finish_report();
        return estimate_line(&host.out, &report);
    }
    // the pipe is closed here: after a write error on our stdout pdftotext stops on EPIPE
    // instead of blocking, and its status no longer matters
    if run.write_failed() {
        child.kill();
        let _ = child.wait();
        commit_facts(facts_file.take());
        return run.finish("pdftomarkdown", want_report, &no_page);
    }
    let status = match child.wait() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("pdftomarkdown: cannot wait for {}: {e}", exe.display());
            return 1;
        }
    };
    drop(child);
    host.usage = status.usage;
    // the facts file appears as soon as pdftotext is done, before image extraction, whatever
    // the conversion's outcome (its lines say what was read; one without a run line is
    // incomplete); one pdftotext never wrote to is removed
    let mut facts_failed = !commit_facts(facts_file.take());
    // pdftotext's exit status 4: the XHTML is complete but the facts could not be written (a
    // reader that closed its end, say). The Markdown stands: exit status 6 at the end.
    let facts_requested = !facts_opts.is_empty() && facts_opts[0] == "-page-facts-fd";
    let status_ok = status.success() || (facts_requested && status.code() == Some(4));
    if !status.success() && status_ok {
        eprintln!("pdftomarkdown: {} could not write the page facts", exe.display());
        facts_failed = true;
    }
    if let Err(e) = read {
        eprintln!("pdftomarkdown: reading the output of {}: {e}", exe.display());
        return 1;
    }
    // a failed pdftotext leaves stdout empty, except for the pages a --window run already wrote
    if !status_ok {
        match status.code() {
            // 99 is poppler's usage error: a page range past the end of the document, or a
            // pdftotext without the fork's options
            Some(99) => eprintln!(
                "pdftomarkdown: {} exited with status 99 (bad arguments: a page range past the last \
                 page, or not the DocSlurp pdftotext, which needs -bbox-layout -wordmeta -rules \
                 -annots -compact-layout)",
                exe.display()
            ),
            // -q hides poppler's message; name its documented exit codes instead
            Some(1) => eprintln!(
                "pdftomarkdown: {} could not open or decrypt {} (status 1)",
                exe.display(),
                Path::new(file).display()
            ),
            Some(3) => eprintln!("pdftomarkdown: {} was refused by the PDF's permissions (status 3)", exe.display()),
            // pdftotext's 6 is its -timeout (always passed): the conversion fails (exit status 1,
            // like any failed pdftotext), never pdftomarkdown's own 6, which says the Markdown
            // was written. A fixed message: callers may match it.
            Some(6) => eprintln!(
                "pdftomarkdown: pdftotext ran past its time limit (status 6; see --text-timeout); no Markdown"
            ),
            Some(7) => eprintln!(
                "pdftomarkdown: pdftotext exhausted its decoded content byte budget (status 7); output is incomplete"
            ),
            // the run's content budget (ContentReadBudget): pdftotext stopped after the page that
            // spent it
            Some(8) => eprintln!(
                "pdftomarkdown: pdftotext exceeded the document's decoded content budget (status 8); no Markdown"
            ),
            Some(9) => {
                eprintln!("pdftomarkdown: pdftotext ran out of memory (status 9; see --text-max-memory); no Markdown")
            }
            Some(n) => eprintln!("pdftomarkdown: {} exited with status {n}", exe.display()),
            None => eprintln!("pdftomarkdown: {} {}", exe.display(), status),
        }
        return 1;
    }
    // pdftotext succeeded, so its record stream must be whole
    if !run.input_complete() {
        eprintln!("pdftomarkdown: the layout records from {} ended early", exe.display());
        return 1;
    }
    let (mut report, written) = run.finish_report();
    if report.content_truncated {
        eprintln!("pdftomarkdown: decoded content byte budget exhausted; output is incomplete");
        return 1;
    }
    if estimate {
        // every page read is context here (none is written): the estimate stands when any was
        // read. The sample ended with the input (a short document or range, or no window)
        if report.pages_read == 0 {
            eprintln!("pdftomarkdown: {no_page}");
            return 2;
        }
        return estimate_line(&host.out, &report);
    }
    host.pages = Some(report.parse.pages);
    // a page facts file that could not be written: the Markdown stands, exit status 6
    let mut code = if facts_failed { Some(6) } else { None };
    // the removed running headers and footers, staged once the Markdown is complete; published
    // only after the run's status is known (see publish_furniture)
    if let (Some(mut f), Some(lines)) = (furniture, report.furniture.as_ref())
        && written.is_ok()
        && report.page_found()
    {
        match f.stage(lines.to_jsonl().as_bytes()) {
            Ok(()) => host.furniture = Some(f),
            Err(e) => {
                // the Markdown and report stand; the file asked for is missing: exit status 6
                eprintln!("pdftomarkdown: --furniture-out: {e}");
                code = Some(6);
            }
        }
    }
    if let Some((f, b)) = plan_out
        && written.is_ok()
        && report.page_found()
        && let Err(e) = f.write(plan::write(&b, report.parse.pages, &report.images).as_bytes())
    {
        // the Markdown and report stand; the plan asked for is missing: exit status 6
        eprintln!("pdftomarkdown: --images-plan-out: {e}");
        code = Some(6);
    }
    let extract = out_dir.is_some() && written.is_ok() && report.page_found();
    // a resume range past the converted pages: nothing extracted, the folder unchanged
    let range = if extract { resume_range(images, previous, opts.first_page, report.parse.pages) } else { Ok(()) };
    if let Err(e) = range {
        if output.is_none() {
            host.out.close();
        }
        eprintln!("pdftomarkdown: {e}");
        *out_dir = None;
        code = Some(2);
    } else if let Some(dir) = out_dir.as_mut().filter(|_| extract) {
        // the Markdown is complete and its links final: EOF on stdout says so, before the
        // images are extracted (the report and exit status still come after)
        if output.is_none() {
            host.out.close();
        }
        if output.is_some() {
            report.image_assets = Some(Default::default());
        }
        let r = source_sha256(file).and_then(|sha| {
            doppler_md::extract::extract(
                &mut report,
                images,
                &sha,
                files_settings,
                previous,
                &renderer(file, images, passwords),
                dir,
            )
        });
        match r {
            Ok(summary) => {
                // the folder stays, complete or not: its manifest says what it holds
                *out_dir = None;
                if !summary.complete && code.is_none() {
                    code = Some(5);
                }
            }
            Err(e) => {
                eprintln!("pdftomarkdown: image extraction failed: {e}");
                for n in report.images.iter_mut() {
                    n.file = None;
                }
                report.images_written = Some(0);
                report.images_error = Some(e);
                code = Some(6);
            }
        }
    }
    if let Some(output) = output
        && written.is_ok()
    {
        let mut records = output.0.borrow_mut();
        match records.stream.annotations(&report) {
            Ok(value) => records.report = value,
            Err(e) => {
                eprintln!("pdftomarkdown: writing JSONL annotations: {e}");
                return 1;
            }
        }
    }
    let conclusion = cli::conclude("pdftomarkdown", &report, written, want_report, &no_page);
    match code {
        Some(c) if conclusion == 0 => c,
        _ => conclusion,
    }
}

/// `--furniture-out FILE` before anything runs: its folder opened without following symbolic
/// links, and FILE checked against every other path this run writes or reads (`others`) by
/// folder and name, however spelled, and, when it exists, against the input and a regular-file
/// stdout by device and inode.
fn reserve_furniture(
    path: &Path,
    others: &[(&str, &Path)],
    images_dir: Option<&Path>,
    input: &Path,
    out: &Output,
    facts_fd: Option<u32>,
) -> Result<ReplaceFile, String> {
    use std::os::unix::fs::MetadataExt;
    let id = |m: std::fs::Metadata| (m.dev(), m.ino());
    let f = ReplaceFile::reserve(path)?;
    let key = f.key()?;
    let staging = f.staging_key()?;
    for (what, other) in others {
        // the others are reached as their writers reach them, following symbolic links (FILE's
        // own folder has none); one that cannot be checked is refused, not assumed different.
        // None may be FILE's staging name either (it would be renamed over FILE)
        match dest_key_following(other) {
            Ok(k) if k == key => return Err(format!("is {what}")),
            Ok(k) if k == staging => return Err(format!("is staged where {what} goes")),
            Ok(_) => {}
            Err(e) => return Err(format!("cannot be checked against {what}: {e}")),
        }
    }
    // nothing inside the images folder (its manifest, a page folder's files)
    if let Some(dir) = images_dir
        && let Ok(m) = std::fs::metadata(dir)
        && f.within(id(m))?
    {
        return Err("is inside the --images-dir or --images-resume folder".into());
    }
    if let Some(existing) = f.existing() {
        if std::fs::metadata(input).ok().map(id) == Some(existing) {
            return Err("is the input".into());
        }
        // the facts descriptor's file (/dev/fd/N or /proc/self/fd/N reach the open file
        // itself); one whose identity cannot be read is refused, not assumed different
        if let Some(n) = facts_fd {
            let open = std::fs::metadata(format!("/dev/fd/{n}"))
                .or_else(|_| std::fs::metadata(format!("/proc/self/fd/{n}")))
                .map_err(|e| format!("cannot be checked against the file of --page-facts-fd {n}: {e}"))?;
            if id(open) == existing {
                return Err("is the file of --page-facts-fd".into());
            }
        }
        // the batch manifest as read, and this process's own stdout (a batch's result lines),
        // stdin and stderr (the report and diagnostics), when they are files
        if batch::MANIFEST.get().is_some_and(|(_, m)| *m == existing) {
            return Err("is the batch manifest".into());
        }
        let regular = |st: rustix::fs::Stat| {
            (rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::RegularFile).then_some(st)
        };
        for (what, st) in [
            ("standard output", rustix::fs::fstat(rustix::stdio::stdout()).ok().and_then(regular)),
            ("standard input", rustix::fs::fstat(rustix::stdio::stdin()).ok().and_then(regular)),
            ("standard error", rustix::fs::fstat(rustix::stdio::stderr()).ok().and_then(regular)),
        ] {
            if st.is_some_and(|st| dev_ino(&st) == existing) {
                return Err(format!("is {what}"));
            }
        }
        let stdout = match out {
            Output::Stdout => rustix::fs::fstat(rustix::stdio::stdout())
                .ok()
                .filter(|st| rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::RegularFile),
            Output::File(file) => rustix::fs::fstat(file).ok(),
        };
        if stdout.is_some_and(|st| dev_ino(&st) == existing) {
            return Err("is where the Markdown goes (standard output)".into());
        }
    }
    Ok(f)
}

/// `--estimate-body`'s line, where the Markdown would go.
fn estimate_line(out: &Output, report: &doppler_md::Report) -> u8 {
    match out.write_line(&report.body_to_json()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("pdftomarkdown: {e}");
            1
        }
    }
}

/// Points stdout at /dev/null (the pages are flushed): a reader sees EOF while the process
/// goes on. Nothing is written to stdout afterwards; children never inherit it.
fn close_stdout() {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    match std::fs::OpenOptions::new().write(true).open("/dev/null") {
        Ok(null) => {
            if let Err(e) = rustix::stdio::dup2_stdout(&null) {
                eprintln!("pdftomarkdown: cannot close stdout: {e}");
            }
        }
        Err(e) => eprintln!("pdftomarkdown: cannot close stdout: {e}"),
    }
}

/// A resume's `--images-resume-pages` against the converted pages (from `first`, `converted` of
/// them): a range past them is refused like one outside `--images-pages` (exit 2).
fn resume_range(
    images: &Settings,
    previous: Option<&resume::Previous>,
    first: Option<u32>,
    converted: usize,
) -> Result<(), String> {
    let Some(_) = previous else { return Ok(()) };
    let first = first.unwrap_or(1).max(1);
    let last = first.saturating_add(u32::try_from(converted).unwrap_or(u32::MAX).saturating_sub(1));
    images.check_resume_range(first, last)
}

/// SHA-256 (hex) of the PDF, for the manifest.
fn source_sha256(file: &OsString) -> Result<String, String> {
    std::fs::File::open(file)
        .and_then(|mut f| plan::source_digest(&mut f))
        .map(|(h, _)| h)
        .map_err(|e| format!("reading {}: {e}", Path::new(file).display()))
}

/// Renames the facts file into place if pdftotext wrote to it (an empty one is removed), without
/// an unterminated last line (one with no whole line is removed); false when that failed.
fn commit_facts(facts_file: Option<FactsFile>) -> bool {
    match facts_file {
        Some(f) if f.written() => match f.commit() {
            Ok(false) => true,
            Ok(true) => {
                eprintln!(
                    "pdftomarkdown: --page-facts: dropped an unterminated last line (pdftotext stopped mid-line)"
                );
                true
            }
            Err(e) => {
                eprintln!("pdftomarkdown: --page-facts: {e}");
                false
            }
        },
        _ => true,
    }
}

fn renderer(file: &OsString, images: &Settings, passwords: &[OsString]) -> Renderer {
    Renderer {
        exe: regions::locate(),
        passwords: passwords.to_vec(),
        file: file.clone(),
        confine: images.confine,
        max_svg_bytes: doppler_md::extract::MAX_SVG_INPUT as u64,
        // raw RGB is several times the encoded files: 8 times the pictures' byte budget plus 4
        // times the scans' (decoded scans are raw samples), at least 64 MiB. It counts streamed
        // bytes; the renderer's memory stays one record
        max_output_bytes: images
            .max_bytes
            .saturating_mul(8)
            .saturating_add(images.scan_max_bytes.saturating_mul(4))
            .clamp(64 << 20, 64 << 30),
        // a copied JPEG is one file: at most 64 MiB, and within the scan budget
        max_copy_bytes: images.scan_max_bytes.min(64 << 20),
    }
}

/// What a plan written or read by this run is bound to: `file`'s SHA-256 and size, the page
/// range, the conversion settings' digest and this version.
fn binding(
    file: &OsString,
    (first, last): (Option<u32>, Option<u32>),
    settings: String,
) -> Result<plan::Binding, String> {
    let (source_sha256, source_len) = std::fs::File::open(file)
        .and_then(|mut f| plan::source_digest(&mut f))
        .map_err(|e| format!("reading {}: {e}", Path::new(file).display()))?;
    Ok(plan::Binding { source_sha256, source_len, first, last, settings, version: env!("CARGO_PKG_VERSION").into() })
}

/// `--images-plan`: extraction from a plan, without pdftotext or a conversion. Exit status as
/// after a conversion: 0, 5 when the images were extracted in part (DIR kept), 6 when
/// extraction failed (DIR removed); 2 for an unreadable plan or one bound to another PDF, page
/// range, settings or version.
#[allow(clippy::too_many_arguments)]
fn extract_from_plan(
    plan_path: &OsString,
    file: &OsString,
    pages: (Option<u32>, Option<u32>),
    settings: &str,
    images: &Settings,
    passwords: &[OsString],
    out_dir: &mut Option<OutDir>,
    (files_settings, previous): (&str, Option<&resume::Previous>),
) -> u8 {
    use std::io::Read as _;
    let mut text = String::new();
    let read = std::fs::File::open(plan_path)
        .and_then(|f| f.take(plan::MAX_PLAN_BYTES + 1).read_to_string(&mut text))
        .map_err(|e| e.to_string())
        .and_then(|n| if n as u64 > plan::MAX_PLAN_BYTES { Err("too large".into()) } else { Ok(()) })
        .and_then(|()| plan::read(&text))
        .and_then(|(bound, converted, notes)| {
            let this = binding(file, pages, settings.to_string())?;
            match this.mismatch(&bound) {
                Some(m) => Err(format!("refused: the plan was {m}")),
                None => Ok((converted, notes)),
            }
        });
    let (converted, notes) = match read {
        Ok(n) => n,
        Err(e) => {
            eprintln!("pdftomarkdown: --images-plan: {e}");
            return 2;
        }
    };
    // the converted page count scales the default --images-deadline, as after the conversion
    let parse = doppler_md::ParseReport { pages: converted, ..Default::default() };
    let mut report = doppler_md::Report { images: notes, parse, ..Default::default() };
    let Some(dir) = out_dir.as_mut() else { return 2 };
    if let Err(e) = resume_range(images, previous, pages.0, converted) {
        eprintln!("pdftomarkdown: {e}");
        *out_dir = None;
        return 2;
    }
    let r = source_sha256(file).and_then(|sha| {
        doppler_md::extract::extract(
            &mut report,
            images,
            &sha,
            files_settings,
            previous,
            &renderer(file, images, passwords),
            dir,
        )
    });
    match r {
        Ok(summary) => {
            *out_dir = None;
            if summary.complete { 0 } else { 5 }
        }
        Err(e) => {
            eprintln!("pdftomarkdown: image extraction failed: {e}");
            6
        }
    }
}

/// Where release builds of Doppler (pdftomarkdown with its pdftotext) are published.
const RELEASES_URL: &str = "https://github.com/DocSlurp/doppler/releases";

/// `$PDFTOTEXT`, else `pdftotext` beside this executable. Never a `pdftotext` from `PATH`: that
/// is usually stock Poppler, which lacks the options this program passes, and running it would
/// fail later with a message about the document instead of the installation.
fn pdftotext() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("PDFTOTEXT").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let name = format!("pdftotext{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(&name)));
    match beside {
        Some(beside) if beside.is_file() => Ok(beside),
        beside => Err(format!(
            "Doppler's pdftotext is not installed beside this program ({}). pdftomarkdown needs \
             Doppler's own pdftotext and never uses one from PATH. Download a Doppler release, \
             which has both, from {RELEASES_URL} (`cargo install` builds only pdftomarkdown and \
             doppler-md), or set PDFTOTEXT to Doppler's pdftotext.",
            beside.map_or_else(|| name.clone(), |b| b.display().to_string())
        )),
    }
}

fn usage_error(msg: &str) -> u8 {
    eprintln!("pdftomarkdown: {msg}");
    diag::usage(&USAGE.replace("%WINDOW%", cli::WINDOW_HELP));
    2
}
