# Fuzzing DocSlurp's code

Upstream Poppler is fuzzed continuously by OSS-Fuzz; the code this fork adds is not. The
harnesses here cover it:

| Harness | What it runs |
| --- | --- |
| `pagecount_fuzzer` | `pdfpagecount`'s page-tree walk: `XRef::prefetchForPageCount` (object stream budgets, replay), `countPages`, the repeat after a mid-walk xref rebuild. Checks that a successful walk counts at least one page and repeats to the same count. |
| `pagefacts_basic_fuzzer`, `pagefacts_full_fuzzer` | Page facts at `-level basic` and `-level full` (every family: fonts, odd text, images, vectors and grids, forms, annotations, optional content, structure, math tables, scan regions), as `pdfpagefacts` runs them. Checks every line is one printable-ASCII JSON object line. |
| `pdftotext_layout_fuzzer` | `pdftotext -bbox-layout -wordmeta -rules` (the XHTML `pdftomarkdown` reads); the input's last byte adds `-compact-layout` (on unless bit 0), `-glyphs`, `-images` (with the scan-copy allow-list), `-tagged-span-evidence`, `-page-facts-fd` (level full), `-recover-fonts`, `-crop-sizes` and `-records` (the binary handoff instead of XHTML). |
| `fontrecovery_fuzzer` | `pdftotext -recover-fonts` in plain, `-layout` and `-raw` modes: `FontRecovery.cc` and `Type3FontRecovery.cc` (embedded CFF, TrueType and Type 3 programs against installed fonts). |
| `scancopy_fuzzer` | `pdfregions`: a copy job per image XObject a page names (the `ScanCopyAudit` allow-list, then JPEG cleaning, JPX/JBIG2 headers, sample decoding), and by the last byte a raster and two SVG jobs (the shared SVG pass). |
| `doppler_md_xhtml_parse` (cargo-fuzz `xhtml_parse`) | doppler-md's XHTML parser. Checks the documented equivalences: `decode_lossy` in two pieces equals `String::from_utf8_lossy`, and `model::Parser` fed in two pieces gives the pages and report of one `parse_with`. |
| `doppler_md_convert` (cargo-fuzz `convert`) | The whole XHTML to Markdown conversion, whole-document and streaming (`--stream`'s window), with `--html`, `--math`, `--markers` and page markers picked by the first byte. |

All PDF harnesses open the input from memory and draw at most the first 4 pages; inputs over
1 MiB are skipped and the `.options` files cap `max_len` at 256 KiB. The page-facts and
font-recovery harnesses also stop drawing after 4 s of an input (Gfx's abort check), and every
text device has the decoded content read budget on, so a slow input is cut short rather than
reported as a timeout; libFuzzer's `-timeout` (60 s: one page's 64 MiB content budget can take tens of seconds under sanitizers) is left for real hangs. `fuzz_common.h`
holds these limits.

The harnesses that drive a util (`pdfpagecount.cc`, `pdftotext.cc`, `pdfregions.cc`) include its
source with `main` renamed, so they run the util's own functions and option variables, not a
copy. None of this is built unless `-DDOPPLER_FUZZ=ON`: the normal build and its output are
unchanged.

## Running locally

Linux and clang (libFuzzer, ASan, UBSan). On macOS use the container image in this directory
(the tree does not build natively on macOS yet, and neither does doppler-md's library):

```bash
docker build -t doppler-fuzz -f fuzz/Dockerfile fuzz
docker run --rm -it --cpus 3 -v "$PWD":/src -v doppler-fuzz-build:/build -w /src doppler-fuzz bash
```

then, inside it (`BUILD` is the build tree, `WORK` defaults to `$BUILD/fuzz-work`):

```bash
export BUILD=/build/fuzz
fuzz/run-local.sh build                 # ASan + UBSan, -O1; the harnesses and the utils
fuzz/run-local.sh seeds --from-tests    # seed corpora (see below)
fuzz/run-local.sh run pagecount_fuzzer 1500
fuzz/run-local.sh all 1500 2            # every harness for 25 min, two at a time
```

`run` keeps the corpus in `$WORK/corpus/<name>/` (seeded on first use), crashes, timeouts and
OOMs in `$WORK/artifacts/<name>/` and the log in `$WORK/logs/<name>.log`. `RSS_MB` (default
2048), `MALLOC_MB` and `TIMEOUT` set libFuzzer's limits; options after `--` go to libFuzzer.
`fuzz/run-local.sh repro NAME FILE...` replays inputs and `minimize NAME FILE` shrinks a crash
to `FILE.min`.

The doppler-md targets use cargo-fuzz (nightly Rust, in the image):

```bash
cd docslurp/doppler-md
python3 ../../fuzz/make_md_seeds.py fuzz/corpus/convert --pdftotext /build/fuzz/utils/pdftotext --pdfs /build/fuzz/fuzz-work/seeds/pdftotext_layout_fuzzer
cp fuzz/corpus/convert/* fuzz/corpus/xhtml_parse/ 2>/dev/null || cp -r fuzz/corpus/convert fuzz/corpus/xhtml_parse
cargo +nightly fuzz run xhtml_parse -- -max_total_time=1500 -rss_limit_mb=2048
cargo +nightly fuzz run convert -- -max_total_time=1500 -rss_limit_mb=2048
```

### Seeds

`make_seeds.py OUTDIR` writes a corpus per harness from the regression tests' own generators
(`test/docslurp/page-facts/pf_fixtures.py` and small page-tree, scan, Type 3 and Type 0 builders),
so no third-party PDF is committed or downloaded. With `--from-tests BINDIR` it also runs every
`test/docslurp/**/test_*.py` against wrappers of the utils in BINDIR and keeps each PDF a test
hands to a util (the tests' pass or fail does not matter): a much richer corpus, for local runs.
`make_md_seeds.py` does the same for doppler-md: its XHTML fixtures, and with `--pdftotext` the
fork's XHTML of a directory of PDFs. Each doppler-md seed starts with the control byte the
targets read their options from.

### Reproducers

A minimized crashing input goes in `fuzz/regressions/<harness>/` (a crash in doppler-md in
`docslurp/doppler-md/tests/` as an ordinary test), with the fix. With `-DDOPPLER_FUZZ=ON`, ctest
replays each directory through its harness (`fuzz-regressions-<harness>`); the normal build
replays every PDF there through the utils (`docslurp-fuzz-regressions`, in
`test/docslurp/fuzz-regressions/`), which must exit without a signal.

A crash that looks like an exploitable memory-safety bug is not described in public: no issue,
PR text, commit message or test name says what it is until the fix is released. Commit the fix
and its reproducer with a neutral message and report the details privately.

`-DDOPPLER_FUZZ_ENGINE=standalone` builds the harnesses with a plain `main()` that replays files
(any compiler, no libFuzzer), for replaying reproducers where clang is not available.

## CI: ClusterFuzzLite

`.github/workflows/fuzz.yml` builds `.clusterfuzzlite/` (Ubuntu 24.04 OSS-Fuzz builder: the C++
harnesses with AddressSanitizer, the doppler-md targets, seed corpora, `.options`, the dictionary
and DejaVu fonts for font recovery) and runs every target in one batch: weekly (Mondays) for
1500 s shared by all of them, and by hand from the Actions tab with a chosen `fuzz-seconds`.
There is no fuzzing on pull requests. Crashes are uploaded as the run's artifacts, and so is the
corpus (ClusterFuzzLite's default store without a `storage-repo`), which the next run starts from
along with the seeds.

## Differential check against upstream

`fuzz/differential/pdftotext_diff.py` compares this fork's `pdftotext` (plain mode) with stock
upstream Poppler's built from the commit the fork is based on (the parent of the commit that added
`DOCSLURP.md`, or `UPSTREAM_REF`):

```bash
fuzz/differential/pdftotext_diff.py --build-upstream /build/upstream     # once; prints the binary
fuzz/differential/pdftotext_diff.py --fork build/utils/pdftotext \
    --upstream /build/upstream/build/utils/pdftotext --out /tmp/pdftotext-diff CORPUS_DIR
```

Every PDF is classed `same`, `differs` (both succeeded, a unified diff is written to `--out`),
`status` (one failed or timed out and the other did not) or `both-failed`, with a TSV report;
a signal on the fork's side is flagged as a crash and makes the exit status 1. The fork changes
text extraction on purpose, so differences are for review, not failures. Run it on any corpus
you have the right to use (a fuzzing corpus works). There is no CI job for it.
