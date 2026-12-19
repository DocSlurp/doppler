//! Shared tail of the `doppler-md` and `pdftomarkdown` binaries: read doppler XHTML (or, in
//! pdftomarkdown, `pdftotext -records`) as it arrives, convert it page by page, and write the
//! pages and the report. Included by both with `mod cli;` (not part of the library API).

use std::io::{BufWriter, Read, Seek, Write};

use doppler_md::model::{self, ParseReport, Parser};
use doppler_md::records;
use doppler_md::{BodySample, Converter, DocStatsPass, HeadingLevels, Options, Params, Report, Window};

/// Receives complete page boundaries directly from the converter, including empty pages.
pub trait PageSink {
    fn page(&mut self, number: usize, separated: bool, md: &str) -> std::io::Result<()>;
    fn flush(&mut self) -> std::io::Result<()>;
}

struct MarkdownOutput(BufWriter<Box<dyn Write>>);

impl PageSink for MarkdownOutput {
    fn page(&mut self, _index: usize, separated: bool, md: &str) -> std::io::Result<()> {
        if separated {
            self.0.write_all(b"\x0c")?;
        }
        self.0.write_all(md.as_bytes())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// Read size. Pages are written as soon as the converter's window allows, so this bounds the
/// input buffered ahead of the parser, not the latency.
const CHUNK: usize = 64 * 1024;

/// Two passes instead of holding the pages: without a furniture window every page waits for the
/// last one, so a long document is held whole (about 60 KB a page). Past `after_pages` pages read
/// (or `after_bytes` of input) the input goes to a temporary file instead: a first pass counts
/// what the whole document decides (the body estimate and the margin repetition counts) and
/// drops each page, and a second pass over the file converts page by page with those counts
/// ([`doppler_md::DocStats`]). The pages and report are the same bytes as holding them.
#[derive(Clone, Copy, Debug)]
pub struct Spill {
    pub after_pages: usize,
    pub after_bytes: usize,
    /// the largest temporary file: a longer input fails (nothing is written)
    pub max_bytes: u64,
}

/// The default `--spill-pages` of pdftomarkdown (see PERF.md, two-pass whole-document runs).
#[allow(dead_code)] // pdftomarkdown only
pub const SPILL_PAGES: usize = 256;
/// Input read before spilling whatever the page count (a few hostile pages can be large; held
/// pages take about half their input's size).
pub const SPILL_AFTER_BYTES: usize = 64 << 20;
/// The largest temporary copy.
pub const SPILL_MAX_BYTES: u64 = 16 << 30;

/// Where the input goes besides the parser.
#[allow(clippy::large_enum_variant)] // one per run
enum Phase<'p> {
    /// pages are held by the converter; `tee` keeps the input (up to [`TEE_MEMORY`]) while a
    /// spill may still come
    Memory { tee: Option<Vec<u8>> },
    /// pages are held by the converter; the input also goes to `file` (a spill may still come)
    Teeing { file: SpillFile, bytes: u64 },
    /// the input goes to `file`; the first pass counts its pages and drops them
    Spilled { file: SpillFile, stats: DocStatsPass<'p>, bytes: u64 },
}

/// Input kept in memory before it goes to the temporary file (a shorter document never makes
/// one).
const TEE_MEMORY: usize = 4 << 20;

/// An unnamed temporary file: removed as soon as it is created (on Unix the open descriptor
/// keeps it), else, or when that removal fails, when dropped.
struct SpillFile {
    file: std::fs::File,
    /// the name still to remove
    path: Option<std::path::PathBuf>,
}

impl SpillFile {
    fn create() -> std::io::Result<SpillFile> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let mut last = None;
        for _ in 0..16 {
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".doppler-spill-{}-{nanos:x}-{n}", std::process::id()));
            let mut open = std::fs::OpenOptions::new();
            open.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
            match open.open(&path) {
                Ok(file) => {
                    let keep = !cfg!(unix) || std::fs::remove_file(&path).is_err();
                    return Ok(SpillFile { file, path: keep.then_some(path) });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no temporary file name")))
    }
}

impl Drop for SpillFile {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// What a [`Run`] reads, and its unconsumed input.
enum Input {
    /// doppler XHTML: the parser, at most 3 bytes of a UTF-8 sequence split across reads, and
    /// the decoded text not parsed yet
    Xhtml { parser: Parser, partial: Vec<u8>, text: String },
    /// `pdftotext -records`
    Records(records::Reader),
}

impl Input {
    fn xhtml(glyphs: bool) -> Input {
        Input::Xhtml { parser: Parser::with_glyphs(glyphs), partial: Vec::new(), text: String::new() }
    }

    /// A new reader of the same kind (for a second pass).
    fn fresh(&self, glyphs: bool) -> Input {
        match self {
            Input::Xhtml { .. } => Input::xhtml(glyphs),
            Input::Records(_) => Input::Records(records::Reader::new()),
        }
    }

    /// Reads `bytes` (`eof`: the input ends; XHTML decodes what it held back) and passes the
    /// pages they complete to `emit`. A malformed record stream is an error (fixed text).
    fn push(&mut self, bytes: &[u8], eof: bool, emit: &mut dyn FnMut(doppler_md::model::Page)) -> std::io::Result<()> {
        match self {
            Input::Xhtml { parser, partial, text } => {
                model::decode_lossy(partial, bytes, eof, text);
                parser.push(text, emit);
                text.clear();
                Ok(())
            }
            Input::Records(reader) => {
                reader.push(bytes, emit).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }
        }
    }

    /// The end of the input: the last pages, and the report.
    fn finish(self, emit: &mut dyn FnMut(doppler_md::model::Page)) -> ParseReport {
        match self {
            Input::Xhtml { parser, .. } => parser.finish(emit),
            Input::Records(reader) => reader.finish(emit),
        }
    }
}

/// One conversion: input pieces in through [`Run::read_from`], pages out on stdout (or the
/// writer given) joined by form feeds. Holds the parser's unconsumed input (usually part of a
/// tag or record), the converter's window of pages, and at most 3 bytes of an incomplete UTF-8
/// sequence.
pub struct Run<'p> {
    p: &'p Params,
    o: Options,
    win: Window,
    input: Input,
    conv: Converter<'p>,
    out: Box<dyn PageSink>,
    written: usize,
    /// flush after every page (a streaming window), not only at the end
    flush_pages: bool,
    write_error: Option<std::io::Error>,
    /// stop reading once the body estimate is fixed (`--estimate-body`)
    stop_at_body: bool,
    link_style: Option<doppler_md::extract::layout::LinkStyle>,
    join_tables: bool,
    furniture: bool,
    furniture_margins: bool,
    record_metadata: Option<bool>,
    spill: Option<Spill>,
    phase: Phase<'p>,
}

impl<'p> Run<'p> {
    /// `win`: the furniture window, body estimate and context (see [`Converter`]).
    #[allow(dead_code)] // doppler-md only
    pub fn new(p: &'p Params, o: &Options, win: Window) -> Self {
        Self::with_output(p, o, win, Box::new(std::io::stdout().lock()))
    }

    /// [`Run::new`], writing the pages to `out`.
    pub fn with_output(p: &'p Params, o: &Options, win: Window, out: Box<dyn Write>) -> Self {
        Self::with_page_sink(p, o, win, Box::new(MarkdownOutput(BufWriter::new(out))))
    }

    pub fn with_page_sink(p: &'p Params, o: &Options, win: Window, out: Box<dyn PageSink>) -> Self {
        let flush_pages = win.furniture.is_some();
        Run {
            p,
            o: *o,
            input: Input::xhtml(o.math),
            conv: Converter::with(p, *o, win.clone()),
            win,
            out,
            written: 0,
            flush_pages,
            write_error: None,
            stop_at_body: false,
            link_style: None,
            join_tables: false,
            furniture: false,
            furniture_margins: false,
            record_metadata: None,
            spill: None,
            phase: Phase::Memory { tee: None },
        }
    }

    /// Spill to a temporary file and convert in two passes past `spill`'s limits (see
    /// [`Spill`]); only without a furniture window (a window holds a bounded number of pages
    /// anyway) and with the whole document's body estimate (or a given body). Before any input.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn spill(&mut self, spill: Spill) {
        // the first pass estimates the body over the whole document: only for the document
        // sample (`--body-pages` without a window samples the first pages), or a given body
        let body_given = self.win.body_size.is_some() && self.win.body_color.is_some();
        let whole_body = self.win.body_sample() == BodySample::Document || body_given;
        if self.win.furniture.is_none() && whole_body && self.conv.pages_read() == 0 {
            self.spill = Some(spill);
            self.phase = Phase::Memory { tee: Some(Vec::new()) };
        }
    }

    /// Stop reading once the body estimate is fixed (the rest of the input is not needed).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn stop_at_body(&mut self) {
        self.stop_at_body = true;
    }

    /// Whether reading stopped early because the body estimate was fixed.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn body_known(&self) -> bool {
        self.conv.body().is_some()
    }

    pub fn content_truncated(&self) -> bool {
        self.conv.content_truncated()
            || matches!(&self.phase, Phase::Spilled { stats, .. } if stats.content_truncated())
    }

    /// The links of marked images (see [`doppler_md::extract::layout`]); before any input.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn set_link_style(&mut self, style: doppler_md::extract::layout::LinkStyle) {
        self.link_style = Some(style.clone());
        self.conv.set_link_style(style);
    }

    #[allow(dead_code)] // pdftomarkdown only
    pub fn enable_page_table_joining(&mut self) -> bool {
        self.join_tables = self.conv.enable_page_table_joining();
        self.join_tables
    }

    /// Whether the input went to a temporary file (two passes).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn spilled(&self) -> bool {
        matches!(self.phase, Phase::Spilled { .. })
    }

    /// Converts everything `input` yields. Stops early, with `Ok`, once stdout fails (the error
    /// is reported by [`Run::finish`]).
    pub fn read_from(&mut self, input: &mut dyn Read) -> std::io::Result<()> {
        let mut buf = vec![0u8; CHUNK];
        while self.write_error.is_none() {
            let n = match input.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            self.take(&buf[..n])?;
            if self.stop_at_body && self.conv.body().is_some() && !self.content_truncated() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// One piece of input: to the copy (in memory or the temporary file), then to the parser
    /// and the converter, or the first pass once spilled.
    fn take(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let max = self.spill.map_or(0, |s| s.max_bytes);
        match &mut self.phase {
            Phase::Memory { tee: Some(t) } => t.extend_from_slice(bytes),
            Phase::Memory { tee: None } => {}
            Phase::Teeing { file, bytes: total } | Phase::Spilled { file, bytes: total, .. } => {
                *total = total.saturating_add(bytes.len() as u64);
                if *total > max {
                    return Err(spill_error(format!(
                        "the input is longer than the temporary copy's limit ({max} bytes)"
                    )));
                }
                file.file.write_all(bytes).map_err(|e| spill_error(format!("writing the temporary copy: {e}")))?;
            }
        }
        if let Phase::Spilled { stats, .. } = &mut self.phase {
            return self.input.push(bytes, false, &mut |page| stats.push(page));
        }
        self.feed(bytes, false)?;
        self.advance();
        Ok(())
    }

    /// Moves towards two passes: the input copy goes from memory to a temporary file once it
    /// outgrows [`TEE_MEMORY`] (or the pages their limit), and past the spill limits the pages
    /// held become the first pass's counts ([`DocStatsPass::from_held`]) and are dropped; the
    /// first pass goes on with the next page. Without a temporary file the pages stay held (the
    /// same output, more memory).
    fn advance(&mut self) {
        let Some(spill) = self.spill else { return };
        let pages = self.conv.pages_read();
        let over = |bytes: u64| pages > spill.after_pages || bytes > spill.after_bytes as u64;
        if let Phase::Memory { tee: Some(t) } = &mut self.phase
            && (t.len() > TEE_MEMORY || over(t.len() as u64))
        {
            let tee = std::mem::take(t);
            self.phase = match SpillFile::create().and_then(|mut f| f.file.write_all(&tee).map(|()| f)) {
                Ok(file) => Phase::Teeing { file, bytes: tee.len() as u64 },
                Err(_) => Phase::Memory { tee: None },
            };
        }
        if let Phase::Teeing { bytes, .. } = &self.phase
            && over(*bytes)
        {
            let fresh = self.fresh_converter();
            let held = std::mem::replace(&mut self.conv, fresh);
            let Some(stats) = DocStatsPass::from_held(held) else {
                unreachable!("a spill only runs on a whole-document converter that has written nothing")
            };
            let Phase::Teeing { file, bytes } = std::mem::replace(&mut self.phase, Phase::Memory { tee: None }) else {
                unreachable!()
            };
            self.phase = Phase::Spilled { file, stats, bytes };
        }
    }

    /// A converter set up as this run's first one (before any input).
    fn fresh_converter(&self) -> Converter<'p> {
        let mut c = Converter::with(self.p, self.o, self.win.clone());
        self.setup(&mut c);
        c
    }

    fn setup(&self, c: &mut Converter<'p>) {
        if let Some(style) = &self.link_style {
            c.set_link_style(style.clone());
        }
        if self.join_tables {
            c.enable_page_table_joining();
        }
        if let Some(layout) = self.record_metadata {
            c.collect_record_metadata(layout);
        }
        if self.furniture_margins {
            c.collect_furniture_margins();
        } else if self.furniture {
            c.collect_furniture();
        }
    }

    /// Use source page numbers and collect independent table notes.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn collect_record_metadata(&mut self, layout: bool) {
        self.record_metadata = Some(layout);
        self.conv.collect_record_metadata(layout);
    }

    /// Keep the removed running headers and footers in the report (see
    /// [`Converter::collect_furniture`]); before any input.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn collect_furniture(&mut self) {
        self.furniture = true;
        self.conv.collect_furniture();
    }

    /// Also collect outer-margin geometry metadata (`--furniture-margins`); before any input.
    #[allow(dead_code)] // pdftomarkdown only
    pub fn collect_furniture_margins(&mut self) {
        self.furniture = true;
        self.furniture_margins = true;
        self.conv.collect_furniture_margins();
    }

    /// Read `pdftotext -records` instead of XHTML (before any input; not with glyphs).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn read_records(&mut self) {
        self.input = Input::Records(records::Reader::new());
    }

    /// Whether the input was complete: always for XHTML (pdftotext's exit status says so), for
    /// records once the end record was read (or nothing at all came).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn input_complete(&self) -> bool {
        match &self.input {
            Input::Xhtml { .. } => true,
            Input::Records(r) => r.complete(),
        }
    }

    /// Whether writing to stdout failed (the rest of the input is not needed).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn write_failed(&self) -> bool {
        self.write_error.is_some()
    }

    /// Ends the input and writes the remaining pages (`want_report`: the JSON report line to
    /// stderr). Exit status 2 with `no_page` on stderr when the input had no `<page>`, 1 on a
    /// write error.
    #[allow(dead_code)] // doppler-md only
    pub fn finish(self, prog: &str, want_report: bool, no_page: &str) -> u8 {
        let (report, written) = self.finish_report();
        conclude(prog, &report, written, want_report, no_page)
    }

    /// Ends the input and writes the remaining pages; the report and how writing went.
    pub fn finish_report(mut self) -> (Report, std::io::Result<()>) {
        if matches!(self.phase, Phase::Spilled { .. }) {
            return self.finish_spilled();
        }
        if self.write_error.is_none() {
            // only XHTML holds input back at the end (a record reader keeps an incomplete
            // record, which input_complete reports)
            let _ = self.feed(&[], true);
        }
        let Run { input, mut conv, mut out, mut written, flush_pages, mut write_error, .. } = self;
        let parse = input.finish(&mut |page| {
            conv.push(page, &mut |number, md| {
                write_page(&mut out, &mut written, flush_pages, &mut write_error, number, &md)
            })
        });
        let report = conv
            .finish(parse, &mut |number, md| write_page(&mut out, &mut written, false, &mut write_error, number, &md));
        if write_error.is_none()
            && let Err(e) = out.flush()
        {
            write_error = Some(e);
        }
        (report, write_error.map_or(Ok(()), Err))
    }

    /// The end of a two-pass run: the first pass ends, and the second converts the temporary
    /// copy page by page with the first pass's statistics.
    fn finish_spilled(mut self) -> (Report, std::io::Result<()>) {
        let placeholder = Phase::Memory { tee: None };
        let Phase::Spilled { mut file, mut stats, .. } = std::mem::replace(&mut self.phase, placeholder) else {
            unreachable!("finish_spilled without a spill")
        };
        let second = self.input.fresh(self.o.math);
        let mut first = std::mem::replace(&mut self.input, Input::xhtml(self.o.math));
        let _ = first.push(&[], true, &mut |page| stats.push(page));
        let _ = first.finish(&mut |page| stats.push(page));
        let stats = stats.finish();
        let pages = stats.pages();
        let Some(mut conv) = Converter::with_doc_stats(self.p, self.o, self.win.clone(), stats) else {
            unreachable!("a spill only runs without a furniture window")
        };
        self.setup(&mut conv);
        let Run { mut out, mut written, mut write_error, .. } = self;
        let mut input = second;
        let mut buf = vec![0u8; CHUNK];
        let mut read_error = file.file.rewind().err();
        while read_error.is_none() && write_error.is_none() {
            let n = match file.file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    read_error = Some(e);
                    break;
                }
            };
            // the first pass read these bytes without an error, so the second does too
            if let Err(e) = input.push(&buf[..n], false, &mut |page| {
                conv.push(page, &mut |number, md| {
                    write_page(&mut out, &mut written, false, &mut write_error, number, &md)
                })
            }) {
                read_error = Some(e);
            }
        }
        let _ = input.push(&[], true, &mut |page| {
            conv.push(page, &mut |number, md| write_page(&mut out, &mut written, false, &mut write_error, number, &md))
        });
        let parse = input.finish(&mut |page| {
            conv.push(page, &mut |number, md| write_page(&mut out, &mut written, false, &mut write_error, number, &md))
        });
        let report = conv
            .finish(parse, &mut |number, md| write_page(&mut out, &mut written, false, &mut write_error, number, &md));
        if write_error.is_none()
            && let Err(e) = out.flush()
        {
            write_error = Some(e);
        }
        // the second pass reads what the first did: the same pages (unless the file failed)
        let error = match (read_error, write_error) {
            (Some(e), _) => Some(spill_error(format!("reading the temporary copy: {e}"))),
            (None, Some(e)) => Some(e),
            (None, None) if report.pages_read != pages && report.page_found() => {
                Some(spill_error(format!("the second pass read {} pages, the first {pages}", report.pages_read)))
            }
            (None, None) => None,
        };
        (report, error.map_or(Ok(()), Err))
    }

    /// Passes `bytes` to the parser, its pages to the converter, and the converter's pages to
    /// the output.
    fn feed(&mut self, bytes: &[u8], eof: bool) -> std::io::Result<()> {
        let Run { input, conv, out, written, flush_pages, write_error, .. } = self;
        input.push(bytes, eof, &mut |page| {
            conv.push(page, &mut |number, md| write_page(out, written, *flush_pages, write_error, number, &md))
        })
    }
}

fn spill_error(msg: String) -> std::io::Error {
    std::io::Error::other(msg)
}

/// Prints the report (`want_report`) and gives the exit status: 2 with `no_page` on stderr
/// when the input had no `<page>`, 1 on a write error, else 0.
pub fn conclude(prog: &str, report: &Report, written: std::io::Result<()>, want_report: bool, no_page: &str) -> u8 {
    if want_report {
        crate::diag::report(report.to_json());
    }
    if report.content_truncated {
        crate::diag::message(format!("{prog}: decoded content byte budget exhausted; output is incomplete"));
        return 1;
    }
    if !report.page_found() {
        crate::diag::message(format!("{prog}: {no_page}"));
        return 2;
    }
    if let Err(e) = written {
        crate::diag::message(format!("{prog}: {e}"));
        return 1;
    }
    0
}

/// Writes one page (after a form feed, unless it is the first). After a write error, drops
/// the rest.
fn write_page(
    out: &mut Box<dyn PageSink>,
    written: &mut usize,
    flush: bool,
    error: &mut Option<std::io::Error>,
    number: usize,
    md: &str,
) {
    if error.is_some() {
        return;
    }
    let separated = *written > 0;
    *written += 1;
    let r = out.page(number, separated, md);
    let r = if flush { r.and_then(|_| out.flush()) } else { r };
    if let Err(e) = r {
        *error = Some(e);
    }
}

use doppler_md::{BODY_SIZE_MAX, BODY_SIZE_MIN, STREAM_WINDOW, body_color_ok, body_size_ok};

/// The largest `--window` (pages either side): the converter holds the window + 1 pages.
pub const MAX_WINDOW: usize = 64;
/// The largest `--body-pages` (pages with text; at most twice as many are held).
pub const MAX_BODY_PAGES: usize = 256;
/// The largest `--context` (pages either side of a range; more than the window buys nothing).
#[allow(dead_code)] // pdftomarkdown only
pub const MAX_CONTEXT: usize = 64;

/// The window and body options shared by both binaries.
#[derive(Default)]
pub struct WindowArgs {
    stream: bool,
    window: Option<usize>,
    body_pages: Option<usize>,
    body_size: Option<f64>,
    body_color: Option<String>,
    headings: HeadingLevels,
}

/// Help text for [`WindowArgs`].
pub const WINDOW_HELP: &str = concat!(
    "  --stream       write pages as they are converted: --window 4, body from 16 pages with text\n",
    "  --window N     furniture window, 0 to 64: running headers/footers, repeated watermark\n",
    "                 words and pictures are judged over the N pages either side of each page\n",
    "                 (not the whole document); each page is written once the next N are\n",
    "                 complete and the body sample is taken. 16 differs least from the whole\n",
    "                 document; 4 removes more chapter running heads; 2 removes some content;\n",
    "                 0 removes no repeated content at all\n",
    "  --body-pages N estimate the body font size and colour from the pages up to the N-th with\n",
    "                 text, 1 to 256 (at most 2N pages, and fewer when they hold over 262144\n",
    "                 words and rules); none is written before then (default with a window: 16;\n",
    "                 without one, the whole document)\n",
    "  --body-size PT use this body font size, 0.5 to 1000, not an estimate (the report's\n",
    "                 body_size, exactly as printed)\n",
    "  --body-color C use this body colour, not an estimate (the report's body_color, exactly)\n",
    "  --heading-levels size|rank\n",
    "                 size (default): a heading's level from its size relative to the body size;\n",
    "                 rank: from its size's rank among the document's heading sizes (the first\n",
    "                 16 pages with text are read before any page is written)\n",
);

impl WindowArgs {
    /// Takes `flag` (and its value from `next`) when it is one of these options.
    pub fn take(&mut self, flag: &str, next: &mut dyn FnMut() -> Option<String>) -> Option<Result<(), String>> {
        let count = |v: Option<String>, what: &str, min: usize, max: usize| -> Result<usize, String> {
            let v = v.ok_or(format!("{what} needs a number of pages"))?;
            match v.parse::<usize>() {
                Ok(n) if (min..=max).contains(&n) => Ok(n),
                _ => Err(format!("{what}: not a number of pages from {min} to {max}: {v:?}")),
            }
        };
        let r = match flag {
            "--stream" => {
                self.stream = true;
                Ok(())
            }
            "--window" => count(next(), "--window", 0, MAX_WINDOW).map(|n| self.window = Some(n)),
            "--body-pages" => count(next(), "--body-pages", 1, MAX_BODY_PAGES).map(|n| self.body_pages = Some(n)),
            // the range every estimate is in (lib::body_size clamps to it)
            "--body-size" => match next().map(|v| (v.parse::<f64>(), v)) {
                Some((Ok(pt), _)) if body_size_ok(pt) => {
                    self.body_size = Some(pt);
                    Ok(())
                }
                Some((_, v)) => {
                    Err(format!("--body-size: not a font size in points ({BODY_SIZE_MIN} to {BODY_SIZE_MAX}): {v:?}"))
                }
                None => Err("--body-size needs a font size in points".into()),
            },
            "--body-color" => match next() {
                Some(c) if body_color_ok(&c) => {
                    self.body_color = Some(c);
                    Ok(())
                }
                Some(_) => Err("--body-color: at most 64 characters, no control characters".into()),
                None => Err("--body-color needs a colour (as the report's body_color)".into()),
            },
            "--heading-levels" => match next().as_deref() {
                Some("size") => {
                    self.headings = HeadingLevels::Size;
                    Ok(())
                }
                Some("rank") => {
                    self.headings = HeadingLevels::Rank;
                    Ok(())
                }
                Some(v) => Err(format!("--heading-levels: size or rank, not {v:?}")),
                None => Err("--heading-levels needs size or rank".into()),
            },
            _ => return None,
        };
        Some(r)
    }

    /// The furniture window these options ask for (`None`: the whole document).
    #[allow(dead_code)] // pdftomarkdown only
    pub fn furniture(&self) -> Option<usize> {
        self.window.or(self.stream.then_some(STREAM_WINDOW))
    }

    /// The converter window these options ask for.
    pub fn window(&self) -> Window {
        Window {
            furniture: self.furniture(),
            // None: the library's default (DEFAULT_BODY_PAGES with a window, else the whole
            // document)
            body: self.body_pages.map(BodySample::TextPages),
            body_size: self.body_size,
            body_color: self.body_color.clone(),
            headings: self.headings,
            ..Window::default()
        }
    }
}
