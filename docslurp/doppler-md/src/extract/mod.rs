//! Image and graphic extraction for `pdftomarkdown --images-dir DIR`.
//!
//! After the conversion, the report's images say what became of every picture and vector
//! figure. The marked ones (`block`, `inline`) that are large enough and do not repeat an
//! earlier one are rendered by `pdfregions` (docslurp/extraction/PROTOCOL.md): pictures as
//! RGB crops at the extraction dpi, vector figures as SVG. Crops are encoded as WebP (lossy,
//! or lossless when they hold text) or PNG; SVG is checked against an allowlist and compacted.
//! A refused SVG figure becomes a lossless PNG wrapped in an SVG, so its `.svg` link stays
//! valid. Files go where the Markdown links point ([`layout`]: `page-0012/image-003.webp`);
//! `manifest.jsonl` ([`manifest`]), written last, lists every image and every file.
//!
//! Full-page scans (`page-scan`): with `--scan-pages copy` (the default) only a scan whose own
//! bytes can be copied (a JPEG, or 1-bit samples) is one; any other scan is the page's backdrop,
//! unlinked (reason `scan-not-copyable`), and its picture is left to the host's page rendering.
//! With `--scan-pages image` scans are taken out without rendering where the scan image's
//! dictionary allows and nothing else shows over it: a JPEG is copied without its metadata
//! (`.jpg`), a bilevel image decoded once to a 1-bit PNG, any other single image decoded once at
//! native size (at most [`regions::MAX_COPY_PIXELS`]) and scaled to `--scan-max-dpi` at most;
//! tiles, layers, turned or covered images, larger ones and `--scan-pages render` are rendered
//! at `--scan-dpi`. A copy that fails its checks is `not-extracted` (reason `copy`),
//! never rendered into another format. Scans have their own budget per batch (`--scan-max`,
//! `--scan-max-bytes`), so a scanned book never starves the figures, nor the reverse.
//!
//! Extraction runs in batches of `--images-batch-pages` pages, one renderer process each, with
//! that batch's own budgets (`--images-max`, `--images-max-bytes`, `--images-timeout`). A
//! batch that hits a budget, times out or whose renderer fails keeps the files it wrote; its
//! other images are `not-extracted` with the reason, the batch records the page it was cut at,
//! and the next batch goes on. Two failed batches in a row, or three in all (stopped by the
//! scans' budget, a time limit or the renderer: a document whose batches keep failing is not
//! worth more work) stop the rest (`aborted`); a batch stopped by the figures' budget alone is
//! not failed, and its images are resumable ([`resume`]). The document ceilings
//! (`--images-doc-max-bytes`, and `--images-deadline`, by default 120 s plus 0.5 s per converted
//! page, at most an hour) stop the rest too. Only a write failure or a
//! renderer that cannot be started fails the extraction: the caller removes the folder.

pub mod encode;
pub mod layout;
pub mod manifest;
pub mod outdir;
pub mod plan;
pub mod regions;
pub mod resume;
pub mod settings;
pub mod svg;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::Report;
use crate::images::{Fate, Note, ScanSource};
use encode::Raster;
use layout::{RepeatKey, kind, repeat_key};
use manifest::js;
use outdir::OutDir;
use regions::{Halt, Job, Mode, Outcome, Renderer, RunError};
use settings::{RasterFormat, Repeats, ScanPages, Settings, VectorFormat};

/// Extra time past `--images-timeout` before the renderer is killed (it stops itself at the
/// timeout, exit status 3).
const GRACE: Duration = Duration::from_secs(2);
/// Raw SVG larger than this is not compacted: the figure is rendered as a raster.
pub const MAX_SVG_INPUT: usize = 8 << 20;
/// Failed batches in a row that stop the rest of the extraction.
const MAX_FAILED_IN_A_ROW: usize = 2;
/// Failed batches in all that stop the rest of the extraction (alternating failed and cheap
/// batches never come two in a row).
const MAX_FAILED: usize = 3;

/// Why a batch stopped before its end, as the manifest says it (the batch's `status` and the
/// `reason` of the images it did not get to).
const STOPS: [&str; 6] = ["budget", "doc_budget", "timeout", "deadline", "renderer", "aborted"];

/// What became of one image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// no link in the Markdown (its fate)
    Unlinked,
    /// waiting for its batch
    Pending,
    Extracted,
    NotExtracted(&'static str),
}

/// One image of the manifest.
#[derive(Clone, Debug)]
struct Entry {
    status: Status,
    /// the renderer's error code or a record problem, with `NotExtracted("error")`
    error: Option<String>,
    format: Option<&'static str>,
    source: Option<&'static str>,
    bytes: u64,
    sha256: Option<String>,
    width: u32,
    height: u32,
    repeat_of: Option<String>,
    fallback: Option<String>,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            status: Status::Pending,
            error: None,
            format: None,
            source: None,
            bytes: 0,
            sha256: None,
            width: 0,
            height: 0,
            repeat_of: None,
            fallback: None,
        }
    }
}

impl Entry {
    /// Not extracted because its batch stopped (not for a reason of its own).
    fn stopped(&self) -> bool {
        matches!(self.status, Status::NotExtracted(r) if STOPS.contains(&r))
    }
}

/// One batch of the manifest: its pages, how it ended and where it was cut.
#[derive(Clone, Debug)]
struct Batch {
    pages: (u32, u32),
    status: &'static str,
    cut_page: Option<u32>,
}

/// Where extraction spent its time, for the report (`images_ms`, `images_cpu_ms`). The
/// encoders run on this thread, so their wall time is their CPU time; `wait` is time blocked
/// on the renderer's records; `render` is the renderer processes' CPU (user + system, from
/// `/proc/self/stat`'s waited-for children). `copy` and `decode` are for copied page scans.
#[derive(Clone, Debug, Default)]
pub struct Timing {
    pub wait: Duration,
    pub webp: Duration,
    pub png: Duration,
    pub svg: Duration,
    pub copy: Duration,
    pub decode: Duration,
    /// children's user and system CPU in milliseconds, when `/proc` says
    pub children_ms: Option<(u64, u64)>,
}

impl Timing {
    /// `"images_ms":{...},"images_cpu_ms":{...}`.
    pub fn to_json(&self) -> String {
        let ms = |d: Duration| format!("{:.1}", d.as_secs_f64() * 1000.0);
        let (user, sys) = self.children_ms.unwrap_or((0, 0));
        format!(
            "\"images_ms\":{{\"render\":{},\"copy\":{},\"decode\":{},\"webp\":{},\"png\":{},\"svg\":{},\"wait\":{}}},\"images_cpu_ms\":{{\"children_user\":{user},\"children_sys\":{sys},\"known\":{}}}",
            user + sys,
            ms(self.copy),
            ms(self.decode),
            ms(self.webp),
            ms(self.png),
            ms(self.svg),
            ms(self.wait),
            self.children_ms.is_some()
        )
    }
}

/// User and system CPU (ms) of this process's waited-for children, from `/proc/self/stat`.
fn children_cpu_ms() -> Option<(u64, u64)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    // the fields after the command name, which is in parentheses and may hold anything
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // f[0] is field 3 (state); cutime and cstime are fields 16 and 17
    let (cu, cs): (u64, u64) = (f.get(13)?.parse().ok()?, f.get(14)?.parse().ok()?);
    let hz = rustix::param::clock_ticks_per_second().max(1);
    Some((cu.saturating_mul(1000) / hz, cs.saturating_mul(1000) / hz))
}

/// The manifest's size and SHA-256 of a referenced file, relative to the images folder.
#[derive(Clone, Debug)]
pub struct ImageAsset {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Publish file references only once the manifest commits, or when a resume kept it intact.
fn record_files(report: &mut Report, entries: &[Entry]) {
    for (note, entry) in report.images.iter_mut().zip(entries) {
        note.file = if entry.status == Status::Extracted { note.link.clone() } else { None };
    }
    let Some(assets) = &mut report.image_assets else { return };
    let mut by_id = HashMap::new();
    let mut by_path = HashMap::new();
    for (note, entry) in report.images.iter().zip(entries) {
        if let (Some(path), Some(sha256)) = (&note.file, &entry.sha256) {
            let asset = ImageAsset { path: path.clone(), bytes: entry.bytes, sha256: sha256.clone() };
            by_id.insert(note.id.as_str(), path.as_str());
            by_path.insert(path.as_str(), asset);
        }
    }
    for (note, entry) in report.images.iter().zip(entries) {
        // An object repeat has the same link (including when a later placement wrote the
        // file); a repeat found from rendered pixels names its source only in the manifest.
        let asset = note.link.as_deref().and_then(|p| by_path.get(p)).or_else(|| {
            let source = by_id.get(entry.repeat_of.as_deref()?)?;
            by_path.get(source)
        });
        if let Some(asset) = asset {
            assets.insert(note.id.clone(), asset.clone());
        }
    }
}

/// The outcome of an extraction that wrote its manifest.
#[derive(Clone, Copy, Debug)]
pub struct Summary {
    pub written: usize,
    /// every batch finished (manifest `complete`)
    pub complete: bool,
}

/// The page, vector flag and index of an id, for sorting.
fn id_order(id: &str) -> (u64, bool, u64) {
    let rest = id.trim_start_matches('p');
    let (page, n) = rest.split_once('.').unwrap_or((rest, "0"));
    let vector = n.starts_with('g');
    (page.parse().unwrap_or(0), vector, n.trim_start_matches('g').parse().unwrap_or(0))
}

struct Run<'a> {
    s: &'a Settings,
    notes: &'a [Note],
    entries: Vec<Entry>,
    dir: &'a mut OutDir,
    written: usize,
    total_bytes: u64,
    /// this batch's files and bytes (pictures and figures)
    batch_written: usize,
    batch_bytes: u64,
    /// page scans: this batch's files and bytes, a scan over that budget in this batch, and
    /// the document's
    scan_batch_written: usize,
    scan_batch_bytes: u64,
    scan_over: bool,
    /// a picture or figure over this batch's budget (the rest of the batch goes on for scans)
    figures_over: bool,
    /// page scans rendered although their dictionary allows a decode (past the copy cap)
    scan_render: HashSet<usize>,
    scans_written: usize,
    scan_bytes: u64,
    /// content repeats: (key, sha256 of the rendered payload) -> entry
    seen_payload: HashMap<(RepeatKey, [u8; 32]), usize>,
    /// repeat keys held by more than one job: only their payloads can repeat one another, so
    /// only they are hashed (a raw crop is megabytes; hashing every one was ~4% of the pass)
    shared_keys: HashSet<RepeatKey>,
    /// this batch's figures whose SVG failed: rendered again as rasters
    fallbacks: Vec<(usize, String)>,
    /// this batch's deadline: past it, records are not encoded or compacted any more
    deadline: Instant,
    /// the document's deadline (`--images-deadline`), when given
    doc_deadline: Option<Instant>,
    /// set when `--images-doc-max-bytes` was reached
    doc_full: bool,
    timing: Timing,
}

/// Extracts the images of `report` into `dir` and writes `manifest.jsonl` last: sets each note's
/// link (from `s`, as the Markdown has them) and `file`, and the report's `images_written`,
/// `images_complete`, `images_confined` and `images_timing`. `source_sha256` names the PDF in
/// the manifest, `settings_sha256` the settings a resume must repeat. With `previous` (an
/// earlier run's manifest, `--images-resume`), only its resumable images are extracted, the
/// others keep their entries, and the manifest is replaced; nothing at all changes when none
/// is resumable. `Err` is a hard failure (a write failure, a renderer that cannot be started,
/// or a previous manifest that does not list these images): the caller removes what this run
/// wrote (and the folder, unless resumed).
pub fn extract(
    report: &mut Report,
    s: &Settings,
    source_sha256: &str,
    settings_sha256: &str,
    previous: Option<&resume::Previous>,
    renderer: &Renderer,
    dir: &mut OutDir,
) -> Result<Summary, String> {
    let start = Instant::now();
    let cpu_before = children_cpu_ms();
    // the whole extraction's time: --images-deadline, else scaled with the converted pages
    let doc_deadline = s.deadline_for(report.parse.pages);
    // the links the Markdown has (an images plan's notes get them here)
    layout::Linker::new(s.link_style()).assign(&mut report.images);
    let notes = &report.images;
    let mut entries: Vec<Entry> = vec![Entry::default(); notes.len()];
    let min_side = s.min_side_pt();
    let mut jobs: Vec<(Job, usize)> = Vec::new();
    let index: HashMap<&str, usize> = notes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
    let mut promoted: HashSet<&str> = HashSet::new();
    let mut scan_render: HashSet<usize> = HashSet::new();
    if let Some(prev) = previous
        && prev.entries.len() != notes.len()
    {
        return Err(format!(
            "--images-resume: {} lists {} images, this conversion has {}",
            manifest::NAME,
            prev.entries.len(),
            notes.len()
        ));
    }
    for (i, n) in notes.iter().enumerate() {
        // a resume keeps every entry but the resumable ones, which go through the same
        // decisions as in the first run (all of which depend on the notes and settings only)
        if let Some(prev) = previous {
            let Some((old, path)) = prev.entries.get(&n.id) else {
                return Err(format!("--images-resume: {} does not list image {}", manifest::NAME, n.id));
            };
            let linked = if old.status == Status::Unlinked { None } else { n.link.as_ref() };
            if path.as_ref() != linked {
                return Err(format!("--images-resume: image {} is at another path in {}", n.id, manifest::NAME));
            }
            // outside --images-resume-pages, a resumable entry stays as it was (still resumable)
            if !old.resumable() || !s.resumes_page(n.page) {
                entries[i] = old.clone();
                continue;
            }
        }
        let e = &mut entries[i];
        let scan = n.fate == Fate::PageScan;
        if n.scan.is_some() && !scan {
            // part of a scan placed as a picture (--scan-pages skip) or as the page's backdrop
            // (a scan --scan-pages copy does not copy): never extracted
            e.status = if n.fate.marked() { Status::NotExtracted("scan-pages") } else { Status::Unlinked };
            continue;
        }
        if !n.fate.marked() {
            e.status = Status::Unlinked;
            continue;
        }
        if n.link.is_none() {
            e.status = Status::NotExtracted("id");
            continue;
        }
        if let Some((a, b)) = s.pages
            && !(a..=b).contains(&n.page)
        {
            e.status = Status::NotExtracted("pages");
            continue;
        }
        let (x0, y0, x1, y1) = n.bbox;
        let finite = [x0, y0, x1, y1].iter().all(|v| v.is_finite());
        if !finite || x1 <= x0 || y1 <= y0 {
            e.status = Status::NotExtracted("bbox");
            continue;
        }
        if !scan && (x1 - x0).min(y1 - y0) < min_side {
            e.status = Status::NotExtracted("min_side");
            continue;
        }
        if let Some(first) = &n.repeat_of {
            // the first placement's file is this one's link; when that placement lies outside
            // --images-pages, the first repeat inside them writes it
            let target = index.get(first.as_str()).copied();
            let outside = target.is_some_and(|t| entries[t].status == Status::NotExtracted("pages"));
            if !(outside && promoted.insert(first.as_str())) {
                let e = &mut entries[i];
                e.status = Status::NotExtracted("repeat");
                e.repeat_of = Some(first.clone());
                continue;
            }
            entries[i].repeat_of = Some(first.clone());
        }
        // a document whose cross-reference table the producer rebuilt is render-only for
        // scans: one reference may resolve to another object body than the page draws (a page
        // before the rebuild still said copyable). A scan to decode is rendered (same raster
        // format, so the same link); a JPEG or bilevel copy, whose link names its own format,
        // is not extracted
        let rebuilt = scan && report.parse.xref_rebuilt;
        if rebuilt && matches!(n.scan, Some(ScanSource::Jpeg | ScanSource::Bilevel)) {
            let e = &mut entries[i];
            e.status = Status::NotExtracted("copy");
            e.error = Some("xref".to_string());
            continue;
        }
        // a scan to decode past the copy cap is rendered instead (same raster format, so the
        // same link): its samples would cost more than a render
        let pixels = u64::from(n.px.0).saturating_mul(u64::from(n.px.1));
        let decode_rendered =
            n.scan == Some(ScanSource::Decode) && (pixels > regions::MAX_COPY_PIXELS || report.parse.xref_rebuilt);
        if scan && decode_rendered {
            scan_render.insert(i);
        }
        let job = match (scan, n.scan, n.obj) {
            (true, Some(ScanSource::Jpeg | ScanSource::Bilevel | ScanSource::Decode), Some(obj))
                if !decode_rendered =>
            {
                Job { id: n.id.clone(), page: n.page, bbox: n.bbox, mode: Mode::Copy, dpi: 0, obj: Some(obj) }
            }
            (true, _, _) => {
                Job { id: n.id.clone(), page: n.page, bbox: n.bbox, mode: Mode::Raster, dpi: s.scan_dpi, obj: None }
            }
            _ => {
                let mode = if n.vector && s.vector_format == VectorFormat::Svg { Mode::Svg } else { Mode::Raster };
                Job { id: n.id.clone(), page: n.page, bbox: n.bbox, mode, dpi: s.dpi, obj: None }
            }
        };
        jobs.push((job, i));
    }
    // the renderer takes the jobs by page; the report lists them by page already
    jobs.sort_by_key(|(j, _)| j.page);
    // a fallback raster re-renders a job's own note, so the first pass's keys cover every record
    let mut key_count: HashMap<RepeatKey, usize> = HashMap::new();
    // (page scans are not compared by payload: each is its page's own, and decoded ones are
    // megabytes; repeats of one scan object are linked at conversion)
    for (_, i) in jobs.iter().filter(|(_, i)| notes[*i].fate != Fate::PageScan) {
        *key_count.entry(repeat_key(&notes[*i])).or_default() += 1;
    }
    let shared_keys = key_count.into_iter().filter(|(_, c)| *c > 1).map(|(k, _)| k).collect();
    // what the folder already holds (a resume): counted in the totals and the document ceiling
    let held = |scans: bool| {
        entries
            .iter()
            .zip(notes)
            .filter(|(e, n)| e.status == Status::Extracted && (!scans || n.fate == Fate::PageScan))
            .fold((0usize, 0u64), |(c, b), (e, _)| (c + 1, b.saturating_add(e.bytes)))
    };
    let (held_files, held_bytes) = held(false);
    let (held_scans, held_scan_bytes) = held(true);
    if previous.is_some() && jobs.is_empty() {
        // nothing to resume: the folder and its manifest stay exactly as they are, and so does
        // its `complete` (the same formula as below, over the lines it already has)
        let complete = !entries.iter().any(Entry::stopped) && previous.is_some_and(|p| p.batches.iter().all(Batch::ok));
        record_files(report, &entries);
        report.images_written = Some(held_files);
        report.images_complete = Some(complete);
        return Ok(Summary { written: held_files, complete });
    }
    let mut run = Run {
        s,
        notes,
        entries,
        dir,
        written: held_files,
        total_bytes: held_bytes,
        batch_written: 0,
        batch_bytes: 0,
        scan_batch_written: 0,
        scan_batch_bytes: 0,
        scan_over: false,
        figures_over: false,
        scan_render,
        scans_written: held_scans,
        scan_bytes: held_scan_bytes,
        seen_payload: HashMap::new(),
        shared_keys,
        fallbacks: Vec::new(),
        deadline: start,
        doc_deadline: Some(start + doc_deadline),
        doc_full: false,
        timing: Timing::default(),
    };
    let batch_pages = s.batch_pages.max(1);
    let run_no = previous.map_or(0, |p| p.resumes.saturating_add(1));
    // a narrowed resume's lines name only the pages it may retry, so an earlier line for the
    // others is not covered by one of this run's (see `merge_batches`). No new field: the
    // host's manifest validator takes exactly `pages`, `status` and `cut_page`.
    let clip = s.resume_pages.filter(|_| previous.is_some());
    let mut batches: Vec<Batch> = Vec::new();
    let (mut failed_in_a_row, mut failed) = (0, 0);
    let mut confined: Option<bool> = None;
    let mut k = 0;
    while k < jobs.len() {
        let index = jobs[k].0.page.saturating_sub(1) / batch_pages;
        let end = k + jobs[k..].iter().take_while(|(j, _)| j.page.saturating_sub(1) / batch_pages == index).count();
        let first_page = index * batch_pages + 1;
        let pages = (first_page, first_page.saturating_add(batch_pages - 1));
        let pages = clip.map_or(pages, |(a, b)| (pages.0.max(a), pages.1.min(b)));
        let batch = &jobs[k..end];
        k = end;
        let skip = if failed_in_a_row >= MAX_FAILED_IN_A_ROW || failed >= MAX_FAILED {
            Some("aborted")
        } else if run.doc_full {
            Some("doc_budget")
        } else if run.doc_deadline.is_some_and(|d| Instant::now() >= d) {
            Some("deadline")
        } else {
            None
        };
        if let Some(why) = skip {
            for (_, i) in batch {
                run.entries[*i].status = Status::NotExtracted(why);
            }
            batches.push(Batch { pages, status: why, cut_page: Some(batch[0].0.page) });
            continue;
        }
        let (status, c, counts) = run.batch(batch, renderer)?;
        confined = match (confined, c) {
            (Some(a), Some(b)) => Some(a && b),
            (a, b) => a.or(b),
        };
        let cut_page = batch.iter().filter(|(_, i)| run.entries[*i].stopped()).map(|(j, _)| j.page).min();
        // a batch stopped by the scans' budget, a time limit or its renderer counts as failed:
        // we do not pay for bad inputs. One stopped only by the figures' budget does not (a
        // resume finishes it), nor does it break a run of failed batches.
        if counts {
            failed_in_a_row += 1;
            failed += 1;
        } else if status == "ok" {
            failed_in_a_row = 0;
        }
        batches.push(Batch { pages, status, cut_page: if status == "ok" { None } else { cut_page } });
    }
    if let Some(prev) = previous {
        // a resume keeps the earlier lines that still say something about a page no newer
        // line covers (each page with an image: whether one of its images is still stopped)
        let mut pages: BTreeMap<u32, bool> = BTreeMap::new();
        for (n, e) in notes.iter().zip(&run.entries) {
            *pages.entry(n.page).or_default() |= e.stopped();
        }
        batches = merge_batches(batches, &prev.batches, pages);
    }
    let complete = batches.iter().all(Batch::ok) && !run.entries.iter().any(Entry::stopped);
    if let (Some(b), Some(a)) = (cpu_before, children_cpu_ms()) {
        run.timing.children_ms = Some((a.0.saturating_sub(b.0), a.1.saturating_sub(b.1)));
    }
    // the files first, then the manifest that lists them
    run.dir.sync()?;
    let lines = manifest_lines(&run, source_sha256, settings_sha256, run_no, &batches, complete, doc_deadline)?;
    if previous.is_some() {
        run.dir.replace(manifest::NAME, &lines)?;
    } else {
        run.dir.write(manifest::NAME, &lines)?;
    }
    run.dir.sync_top()?;
    let written = run.written;
    let timing = run.timing;
    let entries = run.entries;
    record_files(report, &entries);
    report.images_written = Some(written);
    report.images_confined = confined;
    report.images_complete = Some(complete);
    report.images_deadline_ms = Some(u64::try_from(doc_deadline.as_millis()).unwrap_or(u64::MAX));
    report.images_timing = s.report_timing.then_some(timing);
    Ok(Summary { written, complete })
}

impl Run<'_> {
    /// Renders and writes one batch (its jobs sorted by page), then its SVG fallbacks. Returns
    /// how the batch ended (`ok` or one of [`STOPS`]), whether the renderer said it was
    /// confined, and whether it counts as failed for the abort rule (any stop but one by the
    /// figures' budget alone). `Err` only for hard failures.
    fn batch(
        &mut self,
        jobs: &[(Job, usize)],
        renderer: &Renderer,
    ) -> Result<(&'static str, Option<bool>, bool), String> {
        let s = self.s;
        self.batch_written = 0;
        self.batch_bytes = 0;
        self.scan_batch_written = 0;
        self.scan_batch_bytes = 0;
        self.scan_over = false;
        self.figures_over = false;
        self.fallbacks.clear();
        self.deadline = Instant::now() + s.timeout + GRACE;
        if let Some(d) = self.doc_deadline {
            self.deadline = self.deadline.min(d + GRACE);
        }
        // the protocol's limit: the rest of a huge batch is over its budget
        let (sent, over) = jobs.split_at(jobs.len().min(regions::MAX_JOBS));
        let (mut status, mut confined) = self.render(sent, renderer, false)?;
        for (_, i) in over {
            self.entries[*i].status = Status::NotExtracted("budget");
        }
        if status == "ok" && (!over.is_empty() || self.scan_over || self.figures_over) {
            status = "budget";
        }
        // figures whose SVG was refused: lossless rasters, in a second pass
        if !self.fallbacks.is_empty() {
            let fb: Vec<(Job, usize)> = self
                .fallbacks
                .iter()
                .map(|(e, _)| {
                    let n = &self.notes[*e];
                    (
                        Job { id: n.id.clone(), page: n.page, bbox: n.bbox, mode: Mode::Raster, dpi: s.dpi, obj: None },
                        *e,
                    )
                })
                .collect();
            if status == "ok" {
                let (again, c) = self.render(&fb, renderer, true)?;
                status = again;
                confined = match (confined, c) {
                    (Some(a), Some(b)) => Some(a && b),
                    (a, b) => a.or(b),
                };
            } else {
                for (_, i) in &fb {
                    if self.entries[*i].status == Status::Pending {
                        self.entries[*i].status = Status::NotExtracted(status);
                    }
                }
            }
        }
        // stopped by the figures' pool alone: no job past the protocol's limit, no scan over the
        // scans' pool (nor left without a file when the batch stopped)
        let figures_only = status == "budget"
            && over.is_empty()
            && !self.scan_over
            && !jobs.iter().any(|(_, i)| {
                self.notes[*i].fate == Fate::PageScan && self.entries[*i].status == Status::NotExtracted("budget")
            });
        Ok((status, confined, status != "ok" && !figures_only))
    }

    /// One renderer run over `jobs` (`fallbacks`: the raster pass of refused SVG figures); every
    /// job it leaves pending (and, in the first pass, not waiting for a raster fallback) gets
    /// the reason it stopped. `Err` only for hard failures.
    fn render(
        &mut self,
        jobs: &[(Job, usize)],
        renderer: &Renderer,
        fallbacks: bool,
    ) -> Result<(&'static str, Option<bool>), String> {
        let (job_list, owners): (Vec<Job>, Vec<usize>) = jobs.iter().cloned().unzip();
        let left = self.deadline.saturating_duration_since(Instant::now()).saturating_sub(GRACE);
        let timeout_arg = left.as_secs().clamp(1, self.s.timeout.as_secs().max(1));
        let r = renderer.run(&job_list, self.deadline, timeout_arg, &mut |k, outcome| self.record(owners[k], outcome));
        self.timing.wait += r.wait;
        let status = match r.result {
            Ok(()) => "ok",
            Err(RunError::Spawn(e)) | Err(RunError::Halted(Halt::Fatal(e))) => return Err(e),
            Err(RunError::Halted(Halt::Stop(why))) => why,
            Err(RunError::Timeout(_)) if self.doc_deadline.is_some_and(|d| Instant::now() >= d) => "deadline",
            Err(RunError::Timeout(_)) => "timeout",
            Err(RunError::Failed(_)) => "renderer",
        };
        for i in owners {
            if self.entries[i].status == Status::Pending && (fallbacks || !self.fallbacks.iter().any(|(f, _)| *f == i))
            {
                // a run that ended well answered every job
                self.entries[i].status = Status::NotExtracted(if status == "ok" { "renderer" } else { status });
            }
        }
        Ok((status, r.confined))
    }

    /// One record of the renderer for entry `e`. `Halt::Stop` ends the batch (a budget or a
    /// deadline: `e` stays pending and gets that reason); `Halt::Fatal` is a write failure.
    fn record(&mut self, e: usize, outcome: Outcome) -> Result<(), Halt> {
        let n = &self.notes[e];
        let s = self.s;
        let fallback = self.fallbacks.iter().find(|(f, _)| *f == e).map(|(_, why)| why.clone());
        if fallback.is_some() {
            self.entries[e].fallback = fallback.clone();
        }
        let now = Instant::now();
        if self.doc_deadline.is_some_and(|d| now >= d) {
            return Err(Halt::Stop("deadline"));
        }
        if now >= self.deadline {
            return Err(Halt::Stop("timeout"));
        }
        if n.fate == Fate::PageScan {
            return self.record_scan(e, outcome);
        }
        // a marked figure whose rendering is the same as an earlier one's is a repeat
        let payload: &[u8] = match &outcome {
            // the renderer refused an SVG as too large: a raster instead
            Outcome::Error(code) if code == "svgsize" && fallback.is_none() && n.vector => {
                self.fallbacks.push((e, "svg_size".into()));
                return Ok(());
            }
            Outcome::Error(code) => {
                self.entries[e].status = Status::NotExtracted("error");
                self.entries[e].error = Some(code.clone());
                return Ok(());
            }
            Outcome::Svg(text) if text.len() > MAX_SVG_INPUT => {
                self.fallbacks.push((e, "svg_input".into()));
                return Ok(());
            }
            Outcome::Rgb { data, .. } => data,
            Outcome::Svg(text) => text.as_bytes(),
            // copy records answer copy jobs only, which pictures and figures never are
            Outcome::Jpeg { .. } | Outcome::Gray1 { .. } | Outcome::Gray8 { .. } => {
                self.entries[e].status = Status::NotExtracted("error");
                self.entries[e].error = Some("mismatch".into());
                return Ok(());
            }
        };
        // no other job has this key: no payload can repeat it (nor be compared against it)
        let rk = repeat_key(n);
        let key = (s.repeats != Repeats::Keep && self.shared_keys.contains(&rk))
            .then(|| (rk, <[u8; 32]>::from(Sha256::digest(payload))));
        if let Some(key) = &key
            && let Some(&first) = self.seen_payload.get(key)
        {
            self.entries[e].repeat_of = Some(self.notes[first].id.clone());
            self.entries[e].status = Status::NotExtracted("repeat");
            return Ok(());
        }
        let (data, format, width, height): (Vec<u8>, &'static str, u32, u32) = match outcome {
            Outcome::Error(_) | Outcome::Jpeg { .. } | Outcome::Gray1 { .. } | Outcome::Gray8 { .. } => return Ok(()),
            Outcome::Rgb { width, height, data } => {
                // a refused SVG figure: a lossless PNG inside an SVG, so its .svg link holds
                if n.vector && fallback.is_some() && s.vector_format == VectorFormat::Svg {
                    match self.wrapped_png(n, &data, width, height) {
                        Some(svg) => (svg.into_bytes(), "svg", width, height),
                        None => {
                            self.entries[e].status = Status::NotExtracted("encode");
                            return Ok(());
                        }
                    }
                } else {
                    let fmt = self.raster_format(n);
                    let t = Instant::now();
                    let encoded = encode::encode_with(&data, width, height, fmt, s.effort());
                    *(if fmt == Raster::Png { &mut self.timing.png } else { &mut self.timing.webp }) += t.elapsed();
                    match encoded {
                        Ok(bytes) => (bytes, fmt.extension(), width, height),
                        Err(_) => {
                            self.entries[e].status = Status::NotExtracted("encode");
                            return Ok(());
                        }
                    }
                }
            }
            Outcome::Svg(text) => {
                let t = Instant::now();
                let small = svg::compact_until(&text, s.svg_precision, Some(self.deadline));
                self.timing.svg += t.elapsed();
                match small {
                    Ok(small) if small.len() as u64 <= s.svg_max_bytes.min(s.max_file_bytes) => {
                        let (x0, y0, x1, y1) = n.bbox;
                        let (w, h) = ((x1 - x0).ceil() as u32, (y1 - y0).ceil() as u32);
                        (small.into_bytes(), "svg", w, h)
                    }
                    Ok(_) => {
                        self.fallbacks.push((e, "svg_size".into()));
                        return Ok(());
                    }
                    Err(_) => {
                        self.fallbacks.push((e, "svg_allowlist".into()));
                        return Ok(());
                    }
                }
            }
        };
        // an encode or compaction can take long: its result counts only within the deadlines
        self.past_deadline()?;
        if data.len() as u64 > s.max_file_bytes {
            self.entries[e].status = Status::NotExtracted("file_bytes");
            return Ok(());
        }
        if self.batch_written + 1 > s.max_images || self.batch_bytes + data.len() as u64 > s.max_bytes {
            // the figures' pool of this batch is spent: the rest of the batch goes on for the
            // scans, unless their pool is spent too
            self.entries[e].status = Status::NotExtracted("budget");
            self.figures_over = true;
            if self.scan_pool_spent() {
                return Err(Halt::Stop("budget"));
            }
            return Ok(());
        }
        if self.total_bytes + data.len() as u64 > s.doc_max_bytes {
            self.doc_full = true;
            return Err(Halt::Stop("doc_budget"));
        }
        let Some(path) = n.link.clone() else {
            self.entries[e].status = Status::NotExtracted("id");
            return Ok(());
        };
        // the file is what its link's extension says
        if !path.ends_with(&format!(".{format}")) {
            self.entries[e].status = Status::NotExtracted("encode");
            return Ok(());
        }
        self.dir.write(&path, &data).map_err(Halt::Fatal)?;
        self.written += 1;
        self.batch_written += 1;
        self.total_bytes += data.len() as u64;
        self.batch_bytes += data.len() as u64;
        if let Some(key) = key {
            self.seen_payload.insert(key, e);
        }
        let entry = &mut self.entries[e];
        entry.status = Status::Extracted;
        entry.sha256 = Some(hex(&Sha256::digest(&data)));
        entry.format = Some(format);
        entry.source = Some("render");
        entry.bytes = data.len() as u64;
        entry.width = width;
        entry.height = height;
        Ok(())
    }

    /// One record for page scan `e`: checked against how its file is made (a JPEG copy, 1-bit
    /// rows, decoded samples, or a render), encoded, and written against the scan budget.
    fn record_scan(&mut self, e: usize, outcome: Outcome) -> Result<(), Halt> {
        let n = &self.notes[e];
        let s = self.s;
        let source =
            if self.scan_render.contains(&e) { ScanSource::Render } else { n.scan.unwrap_or(ScanSource::Render) };
        let wrong = |run: &mut Self, why: &str| {
            run.entries[e].status = Status::NotExtracted("copy");
            run.entries[e].error = Some(why.to_string());
            Ok(())
        };
        let t = Instant::now();
        let (data, format, width, height, how): (Vec<u8>, &'static str, u32, u32, &'static str) =
            match (outcome, source) {
                (Outcome::Error(code), _) => {
                    self.entries[e].status =
                        Status::NotExtracted(if source == ScanSource::Render { "error" } else { "copy" });
                    self.entries[e].error = Some(code);
                    return Ok(());
                }
                (Outcome::Jpeg { width, height, data }, ScanSource::Jpeg) => {
                    if (width, height) != n.px || !encode::jpeg_ok(&data, width, height) {
                        return wrong(self, "jpeg");
                    }
                    self.timing.copy += t.elapsed();
                    (data, "jpg", width, height, "copy")
                }
                (Outcome::Gray1 { width, height, data }, ScanSource::Bilevel) => {
                    if (width, height) != n.px {
                        return wrong(self, "size");
                    }
                    let png = encode::png_gray1(&data, width, height);
                    self.timing.png += t.elapsed();
                    match png {
                        Ok(png) => (png, "png", width, height, "decode"),
                        Err(_) => {
                            self.entries[e].status = Status::NotExtracted("encode");
                            return Ok(());
                        }
                    }
                }
                (Outcome::Gray8 { width, height, data }, ScanSource::Decode)
                | (Outcome::Rgb { width, height, data }, ScanSource::Decode) => {
                    if (width, height) != n.px {
                        return wrong(self, "size");
                    }
                    // at most --scan-max-dpi across the scan's box; grey is scaled before it
                    // is expanded to RGB
                    let (x0, y0, x1, y1) = n.bbox;
                    let fit = |px: u32, pt: f64| -> u32 {
                        let most = (pt / 72.0 * f64::from(s.scan_max_dpi)).round();
                        if most.is_finite() && most >= 1.0 && most < f64::from(px) { most as u32 } else { px }
                    };
                    let (w, h) = (fit(width, x1 - x0), fit(height, y1 - y0));
                    let rgb = if data.len() == width as usize * height as usize {
                        encode::gray_to_rgb(&encode::downscale(data, width, height, 1, w, h))
                    } else {
                        encode::downscale(data, width, height, 3, w, h)
                    };
                    self.timing.decode += t.elapsed();
                    match self.encode_raster(n, &rgb, w, h) {
                        Some((bytes, ext)) => (bytes, ext, w, h, "decode"),
                        None => {
                            self.entries[e].status = Status::NotExtracted("encode");
                            return Ok(());
                        }
                    }
                }
                (Outcome::Rgb { width, height, data }, ScanSource::Render) => {
                    match self.encode_raster(n, &data, width, height) {
                        Some((bytes, ext)) => (bytes, ext, width, height, "render"),
                        None => {
                            self.entries[e].status = Status::NotExtracted("encode");
                            return Ok(());
                        }
                    }
                }
                _ => return wrong(self, "kind"),
            };
        self.past_deadline()?;
        let len = data.len() as u64;
        if self.scan_batch_written + 1 > s.scan_max || self.scan_batch_bytes + len > s.scan_max_bytes {
            // the scan pool of this batch is spent: this scan is not written, the rest of the
            // batch (figures, and scans that still fit) goes on, unless the figures' pool is
            // spent too
            self.entries[e].status = Status::NotExtracted("budget");
            self.scan_over = true;
            if self.figures_over {
                return Err(Halt::Stop("budget"));
            }
            return Ok(());
        }
        if self.total_bytes + len > s.doc_max_bytes {
            self.doc_full = true;
            return Err(Halt::Stop("doc_budget"));
        }
        let Some(path) = n.link.clone() else {
            self.entries[e].status = Status::NotExtracted("id");
            return Ok(());
        };
        if !path.ends_with(&format!(".{format}")) {
            return wrong(self, "kind");
        }
        self.dir.write(&path, &data).map_err(Halt::Fatal)?;
        self.written += 1;
        self.scans_written += 1;
        self.scan_batch_written += 1;
        self.total_bytes += len;
        self.scan_bytes += len;
        self.scan_batch_bytes += len;
        let entry = &mut self.entries[e];
        entry.status = Status::Extracted;
        entry.sha256 = Some(hex(&Sha256::digest(&data)));
        entry.format = Some(format);
        entry.source = Some(how);
        entry.bytes = len;
        entry.width = width;
        entry.height = height;
        Ok(())
    }

    /// `Halt::Stop` once the document's deadline (`deadline`) or this batch's (`timeout`) has
    /// passed: the record just made (an encode can take seconds) is dropped.
    fn past_deadline(&self) -> Result<(), Halt> {
        let now = Instant::now();
        if self.doc_deadline.is_some_and(|d| now >= d) {
            return Err(Halt::Stop("deadline"));
        }
        if now >= self.deadline {
            return Err(Halt::Stop("timeout"));
        }
        Ok(())
    }

    /// Whether this batch's scan pool can take no more scans.
    fn scan_pool_spent(&self) -> bool {
        self.scan_over || self.scan_batch_written >= self.s.scan_max || self.scan_batch_bytes >= self.s.scan_max_bytes
    }

    /// RGB pixels in the raster format a picture `n` gets, timed; with the file extension.
    fn encode_raster(&mut self, n: &Note, rgb: &[u8], width: u32, height: u32) -> Option<(Vec<u8>, &'static str)> {
        let fmt = self.raster_format(n);
        let t = Instant::now();
        let encoded = encode::encode_with(rgb, width, height, fmt, self.s.effort());
        *(if fmt == Raster::Png { &mut self.timing.png } else { &mut self.timing.webp }) += t.elapsed();
        encoded.ok().map(|b| (b, fmt.extension()))
    }

    /// The SVG fallback of figure `n`: its crop as a lossless PNG in a minimal SVG of the
    /// figure's box, checked and rewritten by the same allowlist as any SVG.
    fn wrapped_png(&mut self, n: &Note, rgb: &[u8], width: u32, height: u32) -> Option<String> {
        let t = Instant::now();
        let png = encode::encode_with(rgb, width, height, Raster::Png, self.s.effort());
        self.timing.png += t.elapsed();
        let png = png.ok()?;
        let (x0, y0, x1, y1) = n.bbox;
        let (w, h) = (x1 - x0, y1 - y0);
        let raw = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}pt\" height=\"{h:.3}pt\" viewBox=\"0 0 {w:.3} {h:.3}\"><image width=\"{w:.3}\" height=\"{h:.3}\" href=\"data:image/png;base64,{}\"/></svg>",
            base64(&png)
        );
        let t = Instant::now();
        let svg = svg::compact_until(&raw, self.s.svg_precision, Some(self.deadline)).ok();
        self.timing.svg += t.elapsed();
        svg
    }

    fn raster_format(&self, n: &Note) -> Raster {
        let s = self.s;
        if n.vector {
            // a figure drawn with paths holds labels: lossless
            return if s.vector_format == VectorFormat::Png { Raster::Png } else { Raster::WebpLossless };
        }
        if s.raster_format == RasterFormat::Png {
            Raster::Png
        } else if s.raster_lossless || n.text {
            Raster::WebpLossless
        } else {
            Raster::WebpLossy(s.raster_quality)
        }
    }
}

/// Standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let v = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (k, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if k <= c.len() {
                out.push(T[((v >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

impl Batch {
    fn ok(&self) -> bool {
        self.status == "ok"
    }
}

/// The batch lines a resume writes: `own` (this run's, all kept) and those `earlier` lines that
/// still say something about a page no other line kept covers. `pages` holds each page with an
/// image and whether one of its images is still stopped. Own lines claim their pages first; then
/// each earlier line, stopped ones first and narrower first (deterministic, with no field saying
/// which run wrote a line), is kept when its range holds an unclaimed page (a still stopped one,
/// for a line that is not `ok`), and claims the pages of its range. So a narrowed resume keeps
/// the earlier record of the pages it left; a line whose stopped images were all retried since,
/// or that left none (a `renderer` stop after every image was answered), is dropped, and
/// `complete` can become true. Every line written claims a page with an image no other line
/// claimed: they never outnumber those pages (the reader's cap), and no two share a range. In
/// page order.
fn merge_batches(own: Vec<Batch>, earlier: &[Batch], mut pages: BTreeMap<u32, bool>) -> Vec<Batch> {
    // takes the pages of [a, b] out of `pages`, returning them
    fn take(pages: &mut BTreeMap<u32, bool>, (a, b): (u32, u32)) -> BTreeMap<u32, bool> {
        let mut inside = pages.split_off(&a);
        if let Some(after) = b.checked_add(1) {
            let mut rest = inside.split_off(&after);
            pages.append(&mut rest);
        }
        inside
    }
    for b in &own {
        take(&mut pages, b.pages);
    }
    let mut earlier: Vec<&Batch> = earlier.iter().collect();
    earlier.sort_by_key(|b| (b.ok(), b.pages.1 - b.pages.0, b.pages));
    let mut out = own;
    for b in earlier {
        let inside = take(&mut pages, b.pages);
        if inside.values().any(|stopped| b.ok() || *stopped) {
            out.push(b.clone());
        } else {
            // a line dropped claims nothing: its pages stay for a wider line
            pages.extend(inside);
        }
    }
    out.sort_by_key(|b| b.pages);
    out
}

/// `manifest.jsonl` ([`manifest`], schema `doppler-images/3`): the header (the PDF, the
/// settings, `resumes`), one line per image sorted by page, then pictures before vector
/// figures, by index; one line per batch; the end line (`complete`, `resumable`, the totals,
/// the line counts and the hash). The same input gives the same bytes.
fn manifest_lines(
    run: &Run,
    source_sha256: &str,
    settings_sha256: &str,
    resumes: u64,
    batches: &[Batch],
    complete: bool,
    deadline: Duration,
) -> Result<Vec<u8>, String> {
    let notes = run.notes;
    let s = run.s;
    let mut order: Vec<usize> = (0..run.entries.len()).collect();
    order.sort_by_key(|&i| id_order(&notes[i].id));
    let opt = |v: &Option<String>| v.as_deref().map(js).unwrap_or_else(|| "null".into());
    let mut w = manifest::Writer::new(Vec::with_capacity(512 + notes.len() * 400));
    w.header(&format!(
        "\"schema\":{},\"source_sha256\":{},\"settings_sha256\":{},\"link_prefix\":{},\"pages\":{},\"dpi\":{},\"min_side_pt\":{:.2},\"repeats\":{},\"scan_pages\":{},\"scan_dpi\":{},\"scan_max_dpi\":{},\"batch_pages\":{},\"deadline_ms\":{},\"resumes\":{resumes}",
        js(manifest::SCHEMA),
        js(source_sha256),
        js(settings_sha256),
        js(&s.link_prefix),
        s.pages.map(|(a, b)| format!("[{a},{b}]")).unwrap_or_else(|| "null".into()),
        s.dpi,
        s.min_side_pt(),
        js(match s.repeats {
            Repeats::Skip => "skip",
            Repeats::Link => "link",
            Repeats::Keep => "keep",
        }),
        js(s.scan_pages.as_str()),
        s.scan_dpi,
        s.scan_max_dpi,
        s.batch_pages,
        deadline.as_millis()
    ))?;
    let (mut repeats, mut fallbacks, mut linked, mut extracted, mut not_extracted, mut unlinked) = (0, 0, 0, 0, 0, 0);
    let mut line = String::with_capacity(512);
    for &i in &order {
        let n = &notes[i];
        let e = &run.entries[i];
        let (status, reason) = match e.status {
            // a scan that `--scan-pages copy` could not copy: the page's backdrop, its picture
            // left to the host's page rendering
            Status::Unlinked if s.scan_pages == ScanPages::Copy && n.scan.is_some() && n.fate != Fate::PageScan => {
                ("unlinked", Some("scan-not-copyable"))
            }
            Status::Unlinked => ("unlinked", None),
            Status::Extracted => ("extracted", None),
            Status::NotExtracted(r) => ("not-extracted", Some(r)),
            // a job no batch settled (every batch settles its jobs)
            Status::Pending => ("not-extracted", Some("renderer")),
        };
        let path = if e.status == Status::Unlinked { None } else { n.link.clone() };
        repeats += usize::from(reason == Some("repeat"));
        fallbacks += usize::from(e.fallback.is_some());
        linked += usize::from(path.is_some());
        extracted += usize::from(status == "extracted");
        not_extracted += usize::from(status == "not-extracted");
        unlinked += usize::from(status == "unlinked");
        let link = path.as_ref().map(|p| format!("{}{p}", s.link_prefix));
        let format = path.as_deref().and_then(|p| p.rsplit_once('.')).map(|(_, x)| x);
        line.clear();
        let _ = write!(
            line,
            "\"id\":{},\"page\":{},\"bbox\":[{:.2},{:.2},{:.2},{:.2}],\"kind\":{},\"fate\":{},\"obj\":{},\"path\":{},\"link\":{},\"status\":{}",
            js(&n.id),
            n.page,
            n.bbox.0,
            n.bbox.1,
            n.bbox.2,
            n.bbox.3,
            js(kind(n)),
            js(n.fate.as_str()),
            n.obj.map(|(a, b)| format!("[{a},{b}]")).unwrap_or_else(|| "null".into()),
            opt(&path),
            opt(&link),
            js(status)
        );
        if let Some(r) = reason {
            let _ = write!(line, ",\"reason\":{}", js(r));
        }
        if e.resumable() {
            line.push_str(",\"resumable\":true");
        }
        if let Some(err) = &e.error {
            let _ = write!(line, ",\"error\":{}", js(err));
        }
        if let Some(r) = &e.repeat_of {
            let _ = write!(line, ",\"repeat_of\":{}", js(r));
        }
        let _ = write!(
            line,
            ",\"format\":{},\"source\":{},\"bytes\":{},\"sha256\":{},\"width\":{},\"height\":{}",
            e.format.or(format).map(js).unwrap_or_else(|| "null".into()),
            e.source.map(js).unwrap_or_else(|| "null".into()),
            e.bytes,
            opt(&e.sha256),
            e.width,
            e.height
        );
        if let Some(f) = &e.fallback {
            let _ = write!(line, ",\"fallback\":{}", js(f));
        }
        w.image(&line)?;
    }
    for b in batches {
        w.batch(&format!(
            "\"pages\":[{},{}],\"status\":{},\"cut_page\":{}",
            b.pages.0,
            b.pages.1,
            js(b.status),
            b.cut_page.map_or_else(|| "null".to_string(), |c| c.to_string())
        ))?;
    }
    let cut = batches.iter().filter(|b| b.status != "ok").count();
    w.finish(&format!(
        "\"complete\":{complete},\"resumable\":{},\"totals\":{{\"images\":{},\"linked\":{linked},\"extracted\":{extracted},\"not_extracted\":{not_extracted},\"unlinked\":{unlinked},\"bytes\":{},\"repeats\":{repeats},\"fallbacks\":{fallbacks},\"scans\":{},\"scan_bytes\":{},\"batches\":{},\"batches_cut\":{cut}}}",
        run.entries.iter().any(Entry::resumable),
        notes.len(),
        run.total_bytes,
        run.scans_written,
        run.scan_bytes,
        batches.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(pages: (u32, u32), status: &'static str, cut_page: Option<u32>) -> Batch {
        Batch { pages, status, cut_page }
    }

    fn summary(b: &[Batch]) -> Vec<((u32, u32), &'static str, Option<u32>)> {
        b.iter().map(|b| (b.pages, b.status, b.cut_page)).collect()
    }

    /// pages 1..=6 with an image each, `stopped` still stopped after this run
    fn pages(stopped: &[u32]) -> BTreeMap<u32, bool> {
        (1..=6).map(|p| (p, stopped.contains(&p))).collect()
    }

    #[test]
    fn a_narrowed_resume_keeps_the_default_batchs_record_of_the_pages_it_left() {
        // the first run's one 64-page batch stopped on page 2 (pages 2..6 left); a resume of
        // pages 3-4 writes [3,4] (clipped): [1,64] still holds stopped pages 2, 5, 6
        let first = [line((1, 64), "budget", Some(2))];
        let got = merge_batches(vec![line((3, 4), "ok", None)], &first, pages(&[2, 5, 6]));
        assert_eq!(summary(&got), [((1, 64), "budget", Some(2)), ((3, 4), "ok", None)]);
        // then the rest: nothing earlier holds a page this run did not cover
        let got = merge_batches(vec![line((1, 64), "ok", None)], &got, pages(&[]));
        assert_eq!(summary(&got), [((1, 64), "ok", None)]);
    }

    #[test]
    fn a_line_is_dropped_once_its_stopped_pages_are_covered_by_other_lines() {
        // [1,64] left 2 and 5; a resume of 2 (still stopped), then one of 5
        let first = [line((1, 64), "budget", Some(2))];
        let r1 = merge_batches(vec![line((2, 2), "budget", Some(2))], &first, pages(&[2, 5]));
        assert_eq!(summary(&r1), [((1, 64), "budget", Some(2)), ((2, 2), "budget", Some(2))]);
        let r2 = merge_batches(vec![line((5, 5), "ok", None)], &r1, pages(&[2]));
        // [2,2] (narrower) claims page 2 first: [1,64] holds no other stopped page and goes
        assert_eq!(summary(&r2), [((2, 2), "budget", Some(2)), ((5, 5), "ok", None)]);
        // repeating narrowed resumes of one page does not pile lines up
        let r3 = merge_batches(vec![line((2, 2), "budget", Some(2))], &r2, pages(&[2]));
        assert_eq!(summary(&r3), [((2, 2), "budget", Some(2)), ((5, 5), "ok", None)]);
        // nor do overlapping ok ranges: each kept line claims a page no other line has
        let mut got = vec![line((1, 6), "ok", None)];
        for r in [(2, 3), (3, 4), (4, 5), (1, 2), (5, 6)] {
            got = merge_batches(vec![line(r, "ok", None)], &got, pages(&[]));
            assert!(got.len() <= 6, "{got:?}");
            let mut ranges: Vec<_> = got.iter().map(|b| b.pages).collect();
            ranges.dedup();
            assert_eq!(ranges.len(), got.len());
        }
    }

    #[test]
    fn a_stopped_line_with_no_stopped_image_does_not_pin_complete() {
        // a renderer that failed after answering every image of [1,2]: its line is not ok but
        // leaves nothing stopped; a later resume of [3,4] drops it, so every line is ok
        let first = [line((1, 2), "renderer", None), line((3, 4), "budget", Some(3))];
        let got = merge_batches(vec![line((3, 4), "ok", None)], &first, pages(&[]));
        assert_eq!(summary(&got), [((3, 4), "ok", None)]);
        assert!(got.iter().all(Batch::ok));
        // an ok line with pages no other line covers is kept, also when a dropped stopped line
        // overlapped it (a dropped line claims nothing)
        let first = [line((1, 2), "ok", None), line((3, 4), "budget", Some(3))];
        let got = merge_batches(vec![line((3, 4), "ok", None)], &first, pages(&[]));
        assert_eq!(summary(&got), [((1, 2), "ok", None), ((3, 4), "ok", None)]);
        let first = [line((1, 1), "renderer", None), line((1, 4), "ok", None)];
        let got = merge_batches(vec![line((3, 3), "ok", None)], &first, pages(&[]));
        assert_eq!(summary(&got), [((1, 4), "ok", None), ((3, 3), "ok", None)]);
    }

    #[test]
    fn base64_is_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe]), "//4=");
    }

    #[test]
    fn children_cpu_reads_proc() {
        if std::path::Path::new("/proc/self/stat").exists() {
            assert!(children_cpu_ms().is_some());
        }
    }
}
