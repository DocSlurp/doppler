# DocSlurp development notes

This repository, github.com/DocSlurp/doppler, is DocSlurp's fork of poppler (upstream:
gitlab.freedesktop.org/poppler/poppler). Work lands on `master` through PRs.

## Toolchain

- System packages (Arch): `sudo pacman -S --needed glib2-devel gobject-introspection boost`
  plus the usual poppler deps (freetype2, fontconfig, libjpeg, openjpeg2, libpng, libtiff,
  cairo, glib2, nss, gpgme, lcms2, curl, qt6-base).
- cmake, ninja and ccache come from mise (`mise use -g cmake ninja ccache`); in a non-login
  shell run `eval "$(mise env -s bash)"` first.
- To share ccache hits between several checkouts or worktrees, set ccache's `base_dir` to a
  directory that contains all of them.
- Test data: `git clone --depth 1 https://gitlab.freedesktop.org/poppler/test.git ../poppler-test`.

## Build and test

```bash
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo \
  -DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache \
  -DENABLE_QT5=OFF -DTESTDATADIR=$PWD/../poppler-test
cmake --build build -j 8
ctest --test-dir build -j 8 --output-on-failure
```

Binaries land in `build/utils/` (`pdftotext`, `pdftoppm`, `pdfimages`, `pdfinfo`, ...) and run
from the build tree without installing.

## Releases and installing

Releases are on <https://github.com/DocSlurp/doppler/releases>. A release `vX.Y.Z` has:

| File | What it is |
| --- | --- |
| `doppler-X.Y.Z-linux-x86_64.tar.gz`, `doppler-X.Y.Z-linux-aarch64.tar.gz` | the utilities for Linux |
| `doppler-X.Y.Z-macos-arm64.tar.gz` | the utilities for macOS on Apple silicon, when the build and smoke test run |
| `doppler-X.Y.Z-src.tar.gz` | the source those binaries were built from |
| `doppler-X.Y.Z-third-party-src.tar.gz` | the sources of the libraries linked into the Linux binaries |
| `SHA256SUMS` | checksums of all of the above |

**Tarballs.** Unpack one anywhere and run the programs in `bin/`; nothing is installed and no
`LD_LIBRARY_PATH` is needed. Keep the folder together: `pdftomarkdown` runs the `pdftotext`
beside it.

```bash
curl -fsSLO https://github.com/DocSlurp/doppler/releases/download/v0.2.3/doppler-0.2.3-linux-x86_64.tar.gz
tar -xzf doppler-0.2.3-linux-x86_64.tar.gz
doppler-0.2.3-linux-x86_64/bin/pdftomarkdown report.pdf > report.md
```

Each has `pdftomarkdown`, `doppler-md`, `pdftotext`, `pdfinfo`, `pdftoppm`, `pdfimages`,
`pdfregions`, `pdfpagecount`, `pdfpagefacts` and the other Poppler utilities, with `COPYING`,
`SOURCE` (the commit and the source tarball) and `THIRD-PARTY-NOTICES`. Check a download with
`sha256sum -c SHA256SUMS --ignore-missing` or
`gh attestation verify doppler-0.2.3-linux-x86_64.tar.gz --repo DocSlurp/doppler`.

Runtime requirements:

- **Linux:** glibc 2.28 or newer (Debian 10, Ubuntu 18.10, RHEL 8, and anything later, including
  current Debian, Ubuntu, Fedora and Arch). Nothing else: Poppler, FreeType, fontconfig, cairo
  and the image codecs are linked into the programs, so a distribution's own Poppler is never
  loaded, whatever its version. On arm64, `doppler-md` and `pdftomarkdown` also load `libgcc_s.so.1`,
  which every glibc distribution installs by default. Not for musl systems (Alpine).
- **macOS:** macOS 26 or newer on Apple silicon. For v0.2.0 and earlier, use the container image. The libraries it needs are in the tarball's
  `lib/`. The programs are signed ad hoc, not notarized: a tarball downloaded with a browser is
  quarantined, so download with `curl` or run `xattr -dr com.apple.quarantine doppler-*/`.
- **Optional, both:** fonts and a fontconfig configuration (`/etc/fonts`), used when a PDF does
  not embed a font it draws with (rendering with `pdftoppm` or `pdfregions`, and
  `--recover-fonts`); and the `poppler-data` package in `/usr/share/poppler`, for Chinese,
  Japanese and Korean documents that rely on predefined CMaps. Plain text extraction from PDFs
  with embedded fonts needs neither.

**Container image.** `ghcr.io/docslurp/doppler:X.Y.Z` (and `:latest`), for linux/amd64 and
linux/arm64: Debian slim with the Linux tarball in `/opt/doppler`, its `bin/` on `PATH`, fonts
and `poppler-data` installed. It runs as a non-root user (uid 10001) in `/work` and has no
entrypoint, so name the tool:

```bash
docker run --rm -v "$PWD":/work ghcr.io/docslurp/doppler pdftomarkdown report.pdf > report.md
```

**Rust crate.** `cargo install doppler-md --locked` builds `doppler-md` (the XHTML to Markdown
filter) and the `doppler_md` library, which work on their own. It also builds `pdftomarkdown`,
but not the `pdftotext` it runs: that is this repository's C++, which `cargo` cannot build.
`pdftomarkdown` uses only the `pdftotext` beside its own executable (or `$PDFTOTEXT`), never
one from `PATH`, and says so when there is none. To convert PDFs, use a tarball or the image.

**Source (GPL).** Doppler is licensed under GPL-2.0-or-later. The complete corresponding source
of a release's binaries is `doppler-X.Y.Z-src.tar.gz` on the same release (also the tag
`vX.Y.Z` of this repository); every tarball and the image carry `SOURCE`, which names it, and
`COPYING`. The libraries linked into the Linux binaries are listed, with their licenses, in
`THIRD-PARTY-NOTICES`, and their sources are in `doppler-X.Y.Z-third-party-src.tar.gz`.

### Cutting a release

1. Set `version` in `docslurp/doppler-md/Cargo.toml` (and `Cargo.lock`: `cargo update -p
   doppler-md`), and merge that to `master`.
2. Tag that commit and push the tag: `git tag vX.Y.Z <commit> && git push origin vX.Y.Z`.

`.github/workflows/release.yml` does the rest. It fails if the tag and the crate version
differ or the commit is not on `master`; builds the tarballs (`docslurp/release/`); runs them
in clean Arch, Fedora, Debian, Ubuntu and AlmaLinux 8 containers and on macOS; then publishes
the GitHub release, the image and, when the `release` environment has a `CARGO_REGISTRY_TOKEN`
secret, the crate. To rehearse, run the workflow by hand ("Run workflow", `dry_run` checked): it
builds and tests everything and publishes nothing.

Every release also creates the tag and release `docslurp-<sha7>` on the same commit, with
`doppler-<sha7>-src.tar.gz` (the same source under the prefix `doppler-<sha7>/`): the source
pin DocSlurp's own builds download. For a commit that is not a release, make that tarball by
hand: `git archive --format=tar.gz --prefix=doppler-<sha7>/ -o doppler-<sha7>-src.tar.gz <commit>`.

To build a Linux tarball locally (needs docker; about ten minutes the first time):
`docslurp/release/build-linux.sh 0.2.3`, then
`docslurp/release/smoke-test.sh dist/doppler-0.2.3-linux-x86_64.tar.gz some.pdf`. The Linux
build runs in an old-glibc image (manylinux_2_28) and links everything but glibc statically,
from the pinned sources in `docslurp/release/build-deps.sh`; update the versions and checksums
there to pick up library fixes.

## PDF to Markdown

**Use `pdftomarkdown` for text extraction, not `pdftotext`.** Calling `pdftotext` directly
(plain, `-layout`, `-bbox`, `-tsv` or `-bbox-layout` XHTML piped into `doppler-md`) is
deprecated for DocSlurp ingestion. `pdftomarkdown` chooses the pdftotext flags, applies the
layout, table, heading and furniture handling, and its output is what the golden set and the
quality measurements cover. `pdftotext` stays in the build because `pdftomarkdown` runs it;
treat it as an internal backend and do not depend on its flags or output format.

| Instead of | Use |
|---|---|
| `pdftotext FILE.pdf -` | `pdftomarkdown FILE.pdf` |
| `pdftotext -f N -l M FILE.pdf -` | `pdftomarkdown -f N -l M FILE.pdf` |
| `pdftotext -upw PW FILE.pdf -` | `pdftomarkdown --upw PW FILE.pdf` |
| `pdftotext -bbox-layout -wordmeta -rules -annots FILE.pdf - \| doppler-md` | `pdftomarkdown --strict FILE.pdf` |
| (restitching pictures, tables and paragraphs across pages) | `pdftomarkdown --markers FILE.pdf`, see [doppler-md](docslurp/doppler-md/README.md#restitching-markers---markers) |
| `pdfimages` / cropping figures yourself | `pdftomarkdown --images-dir DIR FILE.pdf` (WebP/SVG per marked picture and figure, the original JPEG (metadata stripped) or a 1-bit PNG per scanned page, at the path its Markdown link names, `manifest.json`), see [doppler-md](docslurp/doppler-md/README.md#extracting-images-and-figures---images-dir) |
| `... \| doppler-md --html` | `pdftomarkdown --html FILE.pdf` |
| (recovering running headers and footers the Markdown drops, plus opt-in outer-margin geometry) | `pdftomarkdown --furniture-out FILE.jsonl [--furniture-margins] FILE.pdf` (`doppler-furniture/1` JSON Lines, ASCII only: a header line, `{"type":"line","page":N,"edge":"top"\|"bottom","text":...}` per removed line, opt-in `{"type":"margin","page":N,"edge":"top"\|"bottom","y0":...,"y1":...,"sizeRatio":...,"gapRatio":...,"ruleSep":...,"text":...}` with `--furniture-margins` — also emitted in `--jsonl` — and an end line; at most 8 lines a page, 512/200 characters a line, 20,000 lines each, 12 MiB ceiling; the Markdown unchanged), see [doppler-md](docslurp/doppler-md/README.md#removed-running-headers-and-footers---furniture-out) |


Many files: `pdftomarkdown --batch MANIFEST.jsonl` (one JSON object per line: `input`,
`output` and that file's options) converts them in one process with a long-lived pdftotext fork
server (`pdftotext -worker`), about twice the files per second on one-page PDFs, each file with
its own pdftotext process, limits and converter, and the same bytes as a single run; results are
JSON Lines on stdout. Long documents without a window are converted in two passes over a
temporary copy of pdftotext's output past 256 pages (`--spill-pages`), so memory stays flat and
the Markdown is unchanged. See
[doppler-md](docslurp/doppler-md/README.md#batches---batch).

Streaming: use `pdftomarkdown --stream` (a 4-page furniture window, body size and colour from
the first 16 pages with text) or no window. The two are separate options: `--window N` is how
far either side running headers, footers and repeated watermarks are looked for (16 differs
least from the whole document; 4 removes more chapter running heads; 2 starts removing
content; 0 removes none of it), and `--body-pages N`, `--body-size PT` and `--body-color C` set
the body estimate. Sharding a long PDF into `-f`/`-l` ranges: take the body once
(`pdftomarkdown --stream --estimate-body FILE.pdf`), then convert each range with
`--stream --body-size .. --body-color ..` (the values exactly as printed; `--context` defaults
to the window); the pages are byte-identical to a whole
`--stream` run, and the report's `range.identity` lists what could still differ (the running
sum of the ranges' `doc_work` against each range's `doc_work_limit`). The document work
budget grows with the page count (50 million units plus 20,000 a page, at most 250 million). See
[doppler-md](docslurp/doppler-md/README.md#streaming).

`docslurp/doppler-md` builds `pdftomarkdown` (`cargo build --release` there), which runs this
fork's `pdftotext -bbox-layout -wordmeta -rules -annots -compact-layout -records` and converts its
layout records (binary; `--handoff xhtml` reads the XHTML instead, with the same output) to
Markdown in one step: `PDFTOTEXT=build/utils/pdftotext
docslurp/doppler-md/target/release/pdftomarkdown [--html] [--strict] FILE.pdf`. `--html` writes
tables as HTML, `--strict` keeps full-precision coordinates (the old pipe's exact output). See
its README and PERF.md.

## Page counts

`pdfpagecount FILE.pdf` prints the page count that DocSlurp bills, authorizes and limits by.
It walks the page tree from the catalog's `/Pages` root and counts leaf pages; it never reads
`/Count`, the linearization dictionary, Info, XMP or text, so a document cannot claim its own
count. Do not parse `pdfinfo`'s `Pages:` line or use `getNumPages()` for these decisions.

- **Output:** one decimal integer (at least 1) and a newline on stdout, nothing else. `-claimed`
  adds the root `/Count` (or `none` if it is not an integer) on a second line, for diagnostics
  only. Every failure leaves stdout empty.
- **Diagnostics:** fixed strings on stderr, never document data. Poppler's messages are dropped
  and, on POSIX, fd 2 points at `/dev/null` while the file is processed, so Poppler code that
  writes to stderr directly is silenced too.
- **Limits:** `-max-pages N` (default 100000, at most 10^9) and `-max-depth N` (default 256).
  Kid entries examined, including ones that count nothing, are capped at `2 * max-pages + 64`.
  `-max-memory MiB` (default 4096, 0 for none) caps the process's address space on POSIX, and
  `-timeout S` (default 600, 0 for none) the wall-clock time. Exceeding any limit, running out
  of memory or time exits 3 (`pdfpagecount: timeout` for the time). Long options also accept `--`.
- **Exit codes** (also in [Limits and exit codes](#limits-and-exit-codes)): 0 ok; 1 cannot open (missing, not a PDF, unrepairable) or stdout cannot be
  written; 2 encrypted and needs a password (an empty user password is tried; an unknown
  security handler also lands here); 3 limit exceeded; 4 malformed page tree; 99 usage. Treat
  any other status (a signal, say) as failure.
- **Malformed (4):** no valid `/Pages` reference or dictionary; zero pages; a kid that is not an
  indirect reference; an intermediate node whose `/Kids` is not an array; a page Poppler's `Page`
  rejects (bad `/Contents`, 10000+ annotations); a cycle; a root without `/Kids` that is not a
  lone page.

Kids are classified as `Catalog::cacheSubTree` builds the page list every util renders from:
`/Type /Page`, or any dictionary without `/Kids`, is a page; any other dictionary is an
intermediate node whatever its `/Type`; a kid resolving to a non-dictionary is skipped. Subtrees
are memoized, so shared kids count every time they are referenced (Poppler renders them every
time) without exponential work. Before walking, every in-use object is fetched once, so a
damaged entry that would make a util rebuild the xref later (when it reads page content, say)
rebuilds it now and the walk sees the table the utils end up using; if a rebuild still happens
mid-walk, the walk restarts once. Stdin is not supported; pass a path.

**Calling it.** Run it, and the utils, under a memory limit (cgroup, or at least the built-in
`-max-memory`) and a wall-clock timeout: a few hundred KB of compressed `/Kids` or object streams
can make Poppler allocate gigabytes. Treat exit 3, a signal or any undocumented status as
failure (`gmalloc` failures abort with 134). Then pass
`-f 1 -l N` with the count to every util. That caps their work at the billed pages, but it does
not make them process all N: `pdftotext` and `pdftoppm` clamp `-l` to `getNumPages()`, so
compare the pages produced with N.

How the count differs from what Poppler processes:

- `getNumPages()` returns the root `/Count` (or linearization `/N`), not the walk. A `/Count`
  above the xref size, or a root with no numeric `/Count`, makes it 0 and the utils process
  nothing; this tool still reports the walked pages.
- Poppler stops its page list at `/Count`: with `/Count 1` and 50 kids it renders 1 page; this
  tool reports 50. A linearized `/N` below the walk has the same effect.
- With `/Count` (or `/N`) above the walk and no `-l`, `pdftotext` emits only real pages but
  `pdftoppm` writes blank images up to `/Count`. `-l N` stops that.
- Poppler skips a kid that points back at an ancestor; this tool reports the tree as malformed.
- A `/Type /Page` root without a numeric `/Count` is 1 page, ignoring any `/Kids`, as in Poppler.
  When `/Pages` points at a leaf inside a tree, Poppler renders only that leaf (or nothing if it
  is untyped); this tool reports 1, or malformed.
- `-max-depth` is measured on the first path that reaches a shared subtree.

Tests: `test/docslurp/pagecount/`.

## Page facts

Per-page facts for routing pages (text layer, scans, images and their encodings, the words
inside each image (whole box and by centre) and its bytes per pixel, fonts, odd characters,
vector drawing and rules, the ruled grids pdftomarkdown's table search starts from with each
grid's thin-rule lines and outer sides, forms, annotations, optional
content) and one document
line, as JSON lines (schema `doppler-page-facts/1`). Every field and value:
[docslurp/page-facts/README.md](docslurp/page-facts/README.md); JSON Schema beside it;
benchmarks in [docslurp/page-facts/PERF.md](docslurp/page-facts/PERF.md). The thin-rule and
centre counts are checked against DocSlurp's layout walker by
`test/docslurp/page-facts/test_walker_parity.py` (configure with `-DDOCSLURP_OSS_DIR=` a
docslurp-oss checkout; skipped without one).

- **With a conversion:** `pdftomarkdown --stream --page-facts FILE FILE.pdf` (or
  `--page-facts-fd N`; `--page-facts-level full`, `--page-facts-include LIST`). pdftotext
  computes them on the same pass (`-page-facts-fd N`); the Markdown does not change.
- **Without one:** `pdfpagefacts [-level basic|full] [-f N] [-l N] FILE.pdf|-` writes them to
  stdout: no text output, no images, no rendering; fixed-string diagnostics, `-max-memory`,
  `-max-pages`, `-timeout`, and a Landlock + seccomp sandbox entered after the file is opened
  and before it is parsed (`utils/Confine`, shared with pdfregions; `-confine require` by
  default). Exit 0 ok, 1 cannot open, 2 needs a password, 3 limit (pages, memory, time, the
  decoded content budget), 5 cannot confine, 99 usage; see [Limits and exit codes](#limits-and-exit-codes).
- The three write byte-identical lines for the same input, range and level (except with
  `-glyphs`, which `--math` adds, or when pdftotext's XHTML header rebuilds the cross-reference
  table: see the README; and a run that reads context pages outside its facts range, which
  spend the run's content budget too: it may stop, exit 8, where pdfpagefacts on the range
  does not). Facts are
  deterministic (timing only with `-timing`) and page-local (`-f p -l p` gives a page the
  same line as a whole run). They never contain document text, paths, URIs or field values,
  except the capped, sanitised and untrusted `producer`/`creator`.
- `pdftotext -images` also writes the scan verdict (`scan=`, `scanImage=` on `<page>`) and
  each image's dictionary facts (`filter=`, `bpc=`, `cs=`, `smask=`, `decode=`, `inline=`,
  `copy=` on `<image>`, then `orient=`, `overlaid=` and `copyable="1"`: how its pixels land
  on the page, whether the overpaint estimate saw anything over them, and whether the page
  passed the copy allow-list), appended last; the facts and the XHTML use the same classifier.
  `pdftomarkdown` places such pages as `page-scan` (`![page N scan](...)` first) and, with
  `--images-dir`, copies the pixels of a scan through `pdfregions` copy jobs (a JPEG without
  its metadata, bilevel as 1-bit PNG) instead of rendering it only when the page passes a
  fail-closed allow-list (`poppler/ScanCopyAudit.h`): nothing on the page but that one image
  paints (invisible OCR text and non-painting state are allowed), checked by pdftotext and
  again by pdfregions. Anything else (a page number, a redaction box, a clip, an annotation, a
  group, an ICC profile) renders the scan at `--scan-dpi` (200); see
  [Page scans](docslurp/doppler-md/README.md#page-scans).
- The scan test's thresholds are options of all three tools: `-scan-min-coverage F`
  (0.85), `-scan-max-words N` (20) and `-scan-layer-overlap F` (0.5) in pdfpagefacts and
  pdftotext, `--scan-min-coverage`, `--scan-max-words`, `--scan-layer-overlap` in
  pdftomarkdown (passed to pdftotext, and part of the images-plan digest). A changed one is
  recorded on the doc line (`scanThresholds`); with the defaults the lines are
  byte-identical to before.
- Page counts for billing stay with `pdfpagecount`: `pageCount` in the doc line is what
  poppler processes.

Tests: `test/docslurp/page-facts/` (one fixture per family, schema, determinism, locality,
pdftotext == pdfpagefacts, a 320-case mutation fuzz) and `docslurp/doppler-md/tests/page_facts.rs`.

## Limits and exit codes

Every util that reads a PDF bounds its time, memory and content work; a few hundred KB of
compressed streams can otherwise cost minutes or gigabytes. Run them under a cgroup memory
limit and a wall-clock timeout as well, and treat any status not listed below (a signal, say)
as failure. Past `-max-memory`, an allocation through Poppler's `gmalloc` aborts (status 134)
or makes the document unreadable (1) instead of exiting with the tool's memory status.

| Limit | `pdftotext` | `pdftomarkdown` | `pdfpagecount` | `pdfpagefacts` | `pdfregions` |
| --- | --- | --- | --- | --- | --- |
| wall clock | `-timeout S` (+ `-timeout-per-page P`, `-timeout-max M`; default none) | `--text-timeout` etc. for pdftotext (60 s + 1 s a page, at most 3600 s); `--images-timeout` per pdfregions batch | `-timeout S` (600) | `-timeout S` (600) | `-timeout S` (120) |
| address space (`RLIMIT_AS`, POSIX) | `-max-memory MiB` (4096) | `--text-max-memory MiB`, passed to pdftotext only when given | `-max-memory MiB` (4096) | `-max-memory MiB` (4096) | `-max-memory MiB` (2048) |
| decoded content | 64 MiB a page; 64 MiB + 1 MiB a page for the run, at most 4 GiB | pdftotext's | none (reads no content) | as pdftotext | none (renders; time and memory bound it) |

For every limit, 0 means none. `-max-memory` only ever lowers the soft limit (a lower one the
caller set stays), keeps the hard one, and is skipped in sanitizer builds. pdftotext holds a PDF
read from stdin in memory, so a PDF of several GB on stdin needs a higher `-max-memory` (or a
path).

**Decoded content budget** (`poppler/ContentReadBudget.h`). pdftotext and pdfpagefacts count
the decoded bytes the content lexer reads: page content streams, forms, patterns, Type 3
glyphs, annotation appearances and inline image data, every time they are drawn, so a stream
that several pages share (or a form drawn many times) is charged on each draw. A page may read
64 MiB; past that it is truncated (`contentTruncated="1"` on its `<page>`, a failed page facts
line) and the run goes on. The run as a whole (a document, or a `-f`/`-l` range of it) may read
64 MiB plus 1 MiB for every page it has started, at most 4 GiB (reached at page 4,032): the
k-th page of a run may read what the pages before it left of 64 MiB + k MiB. A page that runs
into that limit is truncated and the run stops after it: pdftotext writes that page, closes
its output (`</doc>`, `</html>`) and exits 8 with `pdftotext: document content budget exceeded`
on stderr (not with `-q`); pdfpagefacts exits 3 with `pdfpagefacts: document content budget
exceeded`. Neither writes the page facts run line then. Normal documents are far inside the
budget: born-digital pages decode to 9 to 90 KiB on average (Ghostscript's manual 9 KiB, a
142-page statistics publication 89 KiB, at most 520 KiB on one page), so 1 MiB a page leaves
more than ten times that, and a 20,000-page document of the densest kind uses 1.7 of its
4 GiB. The 64 MiB base keeps a one-page run (or a one-page range) able to read a whole page's
64 MiB. A run of drawings that average more than about 1 MiB a page (CAD sheets, dense maps)
past the base stops with exit 8; convert it in smaller ranges. The cost per MiB depends on the
operators: about 10 ms for whitespace, 30 ms for path segments, 100 ms for `q Q`. The budget
counts bytes, not every cost of drawing them: a `Do` of a tiny form costs about 6 µs for its
6 bytes, the data of an inline image is decoded to be skipped (its raw bytes are counted, not
the decoded ones), and an appearance generated for `NeedAppearances` is not counted (a page past
its budget draws no more annotations). So it bounds the amplification of shared and repeated
streams, not run time: keep a `-timeout`.
Before, the budget restarted on every page (the run's cap was 2 GiB): three pages that all
drew one 100 MiB stream of `q Q` read 192 MiB (19.8 s of CPU), fifty of them 2 GiB (264 s);
both now stop on page 2, after 66 MiB (6.7 and 9.1 s of CPU on a loaded host).

A range is credited only the pages it reads (its own and any context pages before and after
it), not the pages before it, so k ranges of a document can read up to k times 64 MiB more than
one run over it, and a range can stop where the whole run does not (or, after heavy earlier
pages, the other way round). This never changes output silently: a run within its budget is
unaffected by it, and one past it fails with exit 8 (pdftomarkdown: exit 1), so
`range.identity` has no entry for it.

| Code | `pdftotext` | `pdftomarkdown` | `pdfpagecount` | `pdfpagefacts` | `pdfregions` |
| --- | --- | --- | --- | --- | --- |
| 0 | ok | ok | ok | ok | ok |
| 1 | cannot open or decrypt | pdftotext failed (stderr names its status), cannot be run, or an I/O error | cannot open, or stdout cannot be written | cannot open, or stdout cannot be written | cannot open or decrypt |
| 2 | cannot open the output file | bad arguments; no `<page>` in pdftotext's output; a refused `--images-resume` | encrypted, needs a password | encrypted, needs a password | bad arguments or a malformed job |
| 3 | refused by the PDF's permissions | | limit: pages, depth, memory, time | limit: pages, memory, time, content budget | limit: memory, time |
| 4 | page facts could not be written (the text is complete) | | malformed page tree | | stdout cannot be written |
| 5 | | Markdown written, images in part (`--images-dir`) | | cannot confine (`-confine require`) | cannot confine |
| 6 | past `-timeout` | Markdown written; images, plan or page facts failed | | | |
| 7 | a page past its 64 MiB content limit (truncated; the rest is complete) | | | | |
| 8 | the run's content budget: stopped after that page | | | | |
| 9 | out of memory under `-max-memory` | | | | |
| 99 | bad arguments (also a page range past the last page) | | bad arguments | bad arguments | |

pdftomarkdown runs pdftotext with `-q` and turns every pdftotext failure into its own exit 1
with a fixed message naming pdftotext's status (6: time, 7: a page's content limit, 8: the
run's content budget, 9: memory).

## DocSlurp regression tests

`test/docslurp/` holds Python tests that build small PDFs in memory
(`docslurp_testlib.py`) and run the freshly built utils against them. Each subdirectory
with a `CMakeLists.txt` is picked up automatically; register a case with
`docslurp_add_test(<name> <script.py>)`. Run only these with
`ctest --test-dir build -R docslurp --output-on-failure`.

## Benchmarking

The machine is often loaded, so compare user CPU time (not wall time), interleave baseline
and candidate runs, and report the median of at least five runs. Useful inputs:
`/usr/share/doc/ghostscript/Ghostscript.pdf` (477 pages) and the PDFs in the poppler test data.
