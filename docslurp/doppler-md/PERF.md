# doppler-md performance log: parsing, I/O, allocation and startup

Workload: the 258 golden inputs (`md-golden/raw/*.raw`, 1,917 pages, 134 MB), one process launch
per file, stdout to `/dev/null`, single core. CPU is user+sys from `getrusage(RUSAGE_CHILDREN)`
around the whole set; each figure is the median of at least 5 runs, with the binaries interleaved
(alternating order) because the host is shared. Pages/min = 1,917 / (CPU s / 60). Where CPU
differences were within noise, total user-space instructions and cycles (`perf stat -e
instructions:u,cycles:u` over the same loop) settle the call. Every kept change passed
`scripts/parity.sh` (258/258 byte-identical) and `cargo test`.

| step | CPU s (user / sys) | pages/min | instructions |
| --- | --- | --- | --- |
| baseline `d800a2bfa` | 1.649 (1.271 / 0.373) | 69,800 | 11.39 G |
| loop 1 `81a351c87` | 1.374 (1.019 / 0.366) | 83,700 | 8.70 G |
| loop 2 `c7b5fcb9b` | 1.004 (0.752 / 0.252) | 114,600 | 6.46 G |
| loop 3 `6dd3e3ebe` | 0.839 (0.611 / 0.222) | 137,100 | 5.73 G |
| loop 4 `3c0a35254` | 0.833 (0.623 / 0.228) | 138,100 | 5.04 G |
| loop 5 `e301d7fe6` | 0.721 (0.553 / 0.168) | 159,400 | 4.97 G |
| loop 6 `facb943ea` | (robustness; neutral) | | 4.97 G |
| loop 7 `e33854948` | 0.702 (0.539 / 0.165) | 163,800 | 4.84 G |
| **final, re-measured against baseline** | **0.698 (0.538 / 0.159)** vs 1.649 | **164,800** vs 69,800 | 4.84 G vs 11.39 G |


Startup alone (258 launches on an empty file): 0.081 s user + 0.102 s sys at baseline, 0.063 s
user + 0.025 s sys at the end; `/usr/bin/true` takes 0.077 + 0.033.

## Loop 1: input decoding, attribute scan, number parsing

Profile (`perf record -g`): `Attrs::parse` 13.6%, `Utf8Chunks::next` (the lossy UTF-8 decoder)
5.2%, `dec2flt` + `py_float` about 7.6%, regex compilation about 10%, malloc/free about 7%.

- `String::from_utf8_lossy` walks the input with `Utf8Chunks`, which is much slower than the
  strict validator. Now `str::from_utf8` runs first and the lossy decoder runs only on invalid
  input (same replacement semantics).
- Attribute names are scanned byte-wise for ASCII (decoding a `char` only at non-ASCII bytes), and
  one attribute buffer is reused across tags.
- `py_float` takes Clinger's exact fast path for `-?\d+(\.\d*)?` with at most 15 significant
  digits and at most 22 fractional digits: the mantissa and the power of ten are both exact, so a
  single IEEE division is correctly rounded and bit-identical to `str::parse` (a new test compares
  bits on 20,000 generated decimals plus edge cases). Everything else goes through the old path.

Result: 1.649 -> 1.374 s (-17%). Kept.

## Loop 2: regex compilation at startup

Profile: regex compilation (`regex_syntax` parser, Thompson compiler, `Utf8Sequences`) about 15%
of all samples after loop 1. The three patterns are compiled in every process, with Python's
Unicode `\d`/`\s` interpolated as hundreds of explicit ranges for non-ASCII haystacks.

Hypothesis: hand-written matchers remove the compile cost entirely. `src/patterns.rs` implements
`NUMBERED_RE`, `NUMERIC_RE` and `LEADING_PUNCT_RE` directly; `NUMERIC_RE`'s ambiguous first
alternative is a set-of-positions simulation, so every matcher is linear. `tests/patterns.rs`
builds the original patterns with the same explicit Unicode classes and compares all three on
400,000 generated strings (two alphabets, one biased toward number shapes) plus fixed cases;
two deliberate mutations of the matchers were both caught. `regex` moved to `[dev-dependencies]`.

Result: 1.452 -> 1.004 s (-31%; this run measured loop 1 at 1.452 s). Binary 2.8 MB -> 1.1 MB.
Kept. `tables.rs` changes only in the two pattern definitions, which now call `patterns`.

## Loop 3: per-word allocation

Profile: `Attrs::parse_into` 16%, `py_float` 7%, `model::parse` 7.5%, malloc/free 6.5%,
`str::contains` (font style) 3%, `to_lowercase` 0.8%.

- `Attrs` keeps a fixed slot for each of the 11 attribute names the converter reads (later
  duplicates still win), so there is no Vec and no lookup scan.
- The last font name's (bold, italic) and the last colour's `Rc<str>` are reused (fonts and
  colours repeat word after word).
- Word text goes straight into an `Rc<str>` when it has no control character, instead of through a
  `String` (one allocation and copy fewer).
- A line's words collect into one reused buffer and are moved out with an exact-size allocation.

Result: 1.011 -> 0.839 s (-17%, median of 7). Kept.

## Loop 4: attribute name scan

Byte-table lookup for ASCII `\w` and a `match` (length switch) for the key index. CPU 0.836 ->
0.833 s, within noise; instructions 5.73 G -> 5.04 G (-12%), cycles -3%. Kept on the instruction
count. A unit test checks the key table and duplicate/odd attribute strings.

## Loop 5: build and link settings (process startup)

perf showed `ld-linux` at 3% of samples and 258 empty-file launches cost 0.083 s of system time
against 0.033 s for `/usr/bin/true`.

- `.cargo/config.toml` links glibc statically (`+crt-static`, static-pie) for x86_64 and aarch64
  Linux. The binary uses no NSS, iconv or dlopen. Empty-file startup sys 0.083 -> 0.026 s; golden
  set 0.812 -> 0.721 s (-11%).
- `lto = "fat"` instead of thin: 0.812 -> 0.795 s, cycles -3%, within noise; kept (same build time).

Rejected in this loop:
- `panic = "abort"`: 0.736 vs 0.738 s, no gain, and it changes the exit status of a panic.
- `strip = true`: 0.757 vs 0.736 s, no gain (symbols are never paged in).

## Loop 6: unterminated attribute values (robustness)

With no closing quote left in a tag, no later `name="value"` pair can match, so the scan stops
instead of re-running memchr from every later name (quadratic for a tag of repeated `a="`).
Neutral on the golden set. Tried in the same loop and rejected: a plain byte loop instead of
`memchr` for the closing quote (+1% instructions, cycles within noise).

## Loop 7: tag scanner searches

Profile: `memchr` 6%, and `memmem::find` built a new searcher for every `<word>`. Every search for
`>`, `</word>` and the newline test also ran to the end of the input when nothing matched, which
made the scan quadratic on unclosed tags.

Each search now remembers its last answer; queries only move forward, so a search resumes where
the previous one ended. One `memmem::Finder` is built per parse. The newline test only needs the
first newline after the text start.

Result: 0.764 -> 0.702 s (-8%, median of 9), instructions -2.6%. On hostile inputs: one line with
300,000 unclosed `<word>` tags goes from more than 60 s (timeout) to 14 ms; 300,000 unclosed
`<page` tags from 4.1 s to 7 ms. Output on 63 truncated and garbled inputs (random truncation,
byte noise, dropped quotes, `</word>` and `>`, spliced chunks) is byte-identical to the baseline
binary, and no input panics.

## Rejected without a commit

- Skipping destructors at exit (`mem::forget` of the parsed pages, input and output): -2.7%
  instructions, CPU 0.761 -> 0.739 s, within noise. Forgetting the pages would need a library
  API change (`to_markdown` drops them inside) or a leak in library use, so it isn't worth it.
- Writing output pieces without `join`: stdout is a `LineWriter`, and one `write_all` of a large
  buffer goes straight through, so the current single write is already the cheap path.

## Where the time is now (final profile)

`to_markdown` (with `parse` inlined) 12%, `Attrs::parse_into` 12%, `py_float` 9% (mostly the
exact division), malloc/free about 12% combined, memchr 5%, memcmp 4%. SipHash appears at about 3%
from `HashSet<usize>`/`HashSet<(usize, usize)>` in `to_markdown`/`furniture` and from the colour
`Counter` in `body_size`. Those are in the algorithmic code and were left alone here; a faster
hasher would need care because the keys come from hostile input. Kernel time left over is
mostly page faults for reading the input (about 33k pages) and for the parsed structures.

## doppler_md.py v23 rules (right-to-left tables, table header lines)

The two new rules add a pass over each region's items and render tables at output time.
`DATA_CELL_RE` is a hand-written matcher in `src/patterns.rs` with the same randomized check as
the others. Measured against `b23e93187` on a busy host (load about 7), alternating the two
binaries over 5 rounds: per-file-launch CPU median 1.070 s vs 1.112 s pinned to one core and
0.934 s vs 0.905 s unpinned, both within noise. User-space instructions over the set were
4.090 G vs 4.053 G (+0.9%) and cycles 2.65 G vs 2.71 G. Output is 258/258 against
`golden-v23`, and the adversarial pages take the same time.

## pdftomarkdown: one command, compact coordinates, HTML tables (2026-10-29)

`pdftomarkdown FILE.pdf` replaces `pdftotext -bbox-layout -wordmeta -rules FILE - | doppler-md`.
CPU is user+sys of the whole command (pdftotext plus conversion), interleaved, median of n runs.

- **One process instead of a pipe:** Ghostscript.pdf (477 pages) 2.344 s vs 2.331 s for the
  pipe, n=9: the same within noise. Of that, pdftotext is about 91%; the conversion of its 44 MB
  of XHTML takes about 0.2 s, so no converter change can save more than about 9% end to end.
- **`--html`:** conversion alone on the saved XHTML, 193 ms vs 200 ms for GFM tables, n=15
  with overlapping ranges: no measurable cost.
- **`-compact-layout` (the new default; `--strict` turns it off):** confirmation on three
  PDFs not used for screening, n=7, with heavy host load (about 20), so the absolute times run
  high:

  | PDF | `--strict` | default (compact) | change |
  | --- | ---: | ---: | ---: |
  | Ghostscript.pdf, 477 pages | 3.834 s | 3.160 s | -17.6% |
  | AAPL 10-K FY2025, 80 pages | 0.680 s | 0.505 s | -25.8% |
  | US Code title 1 | 0.266 s | 0.176 s | -33.8% |

  The ranges do not overlap. Screening over 29 real PDFs: pdftotext CPU 8.47 s -> 6.55 s
  (-22.7%), Markdown byte-identical for 25.

Quality gate: the DocSlurp Markdown judge v3.6 (the frozen v3.5 judge plus HTML tables scored as
pipe tables) on the 254 wild-v2 cases with authored references, with every arm's XHTML made from
the PDFs by the same pdftotext. Accepting a change required quality (overall and per level), the
strict and tolerant table scores and headings to stay within 0.005, and the hallucinated-token
and substitution rates (diagnostics the judge reports separately, not part of its score) to rise
by at most 0.002.

| arm | quality | content | tables | tolerant tables | headings | hallucinated | substituted | cases changed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `--strict` (the pipe) | 0.7666 | 0.9217 | 0.8097 | 0.9020 | 0.743 | 0.0728 | 0.0458 | |
| compact (default) | 0.7669 | 0.9217 | 0.8097 | 0.9020 | 0.742 | 0.0729 | 0.0458 | 12 |
| `--strict --html` | 0.7666 | 0.9217 | 0.8097 | 0.8891 | 0.743 | 0.0728 | 0.0458 | 223 |

Compact passes: every level is within 0.001 (L8 and L9 slightly up). On the four real PDFs that
changed, the differences are reading-order swaps of a few lines where words sit on a layout
threshold (a footnote quote mark, a two-line table header cell) and one scanned map table that
merges two OCR fragments into one cell. Their word multisets are identical apart from markup:
two en dashes that strict read as `-` list bullets stay as text, and the map table has one
column fewer.

`--html` keeps every table's content (tolerant content F1 is unchanged in every case); it loses
exactly 0.01 on every table case, the judge's flat `htmlEncoding` penalty for a table "encoded as
HTML instead of a pipe table". That is a format preference, not lost data, so `--html` stays an
opt-in output for renderers that want it. Harness and aggregate results:
`docslurp-review/pdftomarkdown-20261029/`.

## Record handoff: `pdftotext -records` (2026-12-01)

`pdftomarkdown` reads pdftotext's layout as binary records instead of XHTML (`--handoff
records`, the default; see README.md "Record handoff"). For Ghostscript.pdf the handoff is 6.6 MB
instead of 42.2 MB. CPU is user+sys of the whole command (pdftotext plus conversion) on Linux
arm64 in a container that shares 2 CPUs with other builds (load average about 3). The runs
alternate between the binaries; each figure is a median. The base is master at e39e92248, and
both binaries are built from the same Poppler library.

| input | master | records | change | pdftotext alone | peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ghostscript.pdf, 497 pages (n=9) | 0.788 s | 0.593 s | -25% | 0.547 -> 0.431 s | 32.9 MiB, unchanged |
| 6 x Ghostscript.pdf (pdfunite), 2,982 pages (n=5) | 4.41 s | 3.38 s | -23% | 2.79 -> 2.38 s | 180.7 MiB, unchanged |
| a 1-page PDF (n=9) | 0.008 s | 0.007 s | noise | 0.006 s | 11.5 MiB |

The converter alone, fed saved pdftotext output for Ghostscript.pdf through a stand-in
pdftotext (n=9), takes 0.216 s on master's XHTML and 0.145 s on records (-33%). Before #96
added `-annots`, on a quieter host, the same comparison gave -25% (0.602 -> 0.453 s) and -23%
(3.52 -> 2.70 s).

Where the rest of the time goes. pdftotext's own text layout analysis dominates. Writing the
XHTML (stdio formatting, a `std::string` per attribute, escaping) was about a fifth of
pdftotext's time. In the converter, parsing the XHTML was about a third. Most of what remains
is layout analysis on both sides, which this change leaves alone. The record writer formats no
numbers: `DocRecords::fixedDigits` takes the decimal digits from the double with one `fma`, and
a word's font name is compared by its font object, not copied.

## Batches and long documents (2026-11-30)

Host: Linux arm64 container on an Apple M2 (2 vCPUs, shared with other builds; host load 8 to
30 during the runs, so wall times are noisy and CPU is the better guide). Baseline: master
`b1ef838aa` (pdftotext and pdftomarkdown built from it, same libpoppler). CPU is user+sys of
the whole command and its children, peak RSS is the largest single process (GNU time), median
of 5 interleaved runs. Inputs: 1,000 one-page PDFs (`pdfseparate` of 8 copies of the
Ghostscript manual joined with `pdfunite`), a mixed set of 173 files (150 one-page, 20 ten-page,
and three public IRS and NIST documents of 120 to 142 pages: 738 pages), the Ghostscript manual
(this edition 497 pages) and the 8 copies (3,976 pages).

**`--batch` against a process per file** (`for f in ...; do pdftomarkdown $f > out; done`):

| set | arm | wall s | CPU s | files/s |
| --- | --- | ---: | ---: | ---: |
| 1,000 one-page | master, a process per file | 22.04 | 13.43 | 45 |
| | this branch, a process per file | 18.43 | 13.07 | 54 |
| | this branch, `--batch` | 10.84 | 9.33 | 92 |
| mixed, 173 files | master, a process per file | 7.94 | 7.50 | 22 |
| | this branch, `--batch` | 5.05 | 4.82 | 34 |

2.03x files/s on one-page PDFs (1.6x on the mixed set, where pdftotext's own work on the longer
files dominates). Per one-page file: 10.8 ms instead of 22 ms here (the same machine's direct
`pdftotext` start alone is about 3 ms of that: exec, linking, GlobalParams). Every batch file's
Markdown is the single run's bytes (`tests/batch.rs`).

**Long documents** (no window; `--spill-pages 256`, the default, against holding every page):

| input | arm | wall s | CPU s | peak RSS MiB |
| --- | --- | ---: | ---: | ---: |
| 1 page | master / this branch | 0.00 | 0.00 | 13.5 / 13.5 |
| 497 pages | master | 0.76 | 0.71 | 30.1 |
| | this branch (two passes) | 1.08 | 0.88 | 16.2 |
| | this branch, `--spill-pages 0` (held) | 0.80 | 0.66 | 30.2 |
| | `--window 64` | 0.74 | 0.67 | 16.2 |
| 3,976 pages | master | 6.48 | 6.34 | 218.0 |
| | this branch (two passes) | 7.25 | 6.76 | 49.3 |
| | `--window 64` | 6.10 | 5.87 | 49.0 |

With two passes the peak is pdftotext's own (about 50 MiB on the 3,976 pages); the converter
alone (`doppler-md --spill-pages 256` on the saved 338 MB of XHTML) peaks at 15 MiB instead of
217 MiB, and its CPU goes from 1.24 s to 2.26 s: the XHTML is parsed twice and written to and
read from the temporary file. End to end that is 7% to 24% more CPU over runs (the second
benchmark round, not shown, measured +14% on 497 pages and +24% on 3,976), against 4x to 4.5x
less memory, with the Markdown and report unchanged; a window is cheaper but changes output.
The threshold: held pages cost 30 to 55 KB each, and the input copy (85 KB a page of compact
XHTML) is kept in memory only up to 4 MiB, then goes to the file. Peak RSS on 3,976 pages for
`--spill-pages` 64, 256, 512 and 1,024 measured 48.9, 50.9, 111 and 173 MiB before the copy went
to a file early and the held pages seeded the first pass; with that change 64 to 512 all stay at
pdftotext's 50 MiB. 256 keeps the converter under about 15 MiB while documents of up to 256
pages (most) pay nothing.

Identity: `--spill-pages 1` and `64` against `0`, Markdown and `--report` byte for byte, with no
option, `--html`, `--page-markers`, `--markers` and `--math` on the Ghostscript manual, IRS
Publication 17 and a congressional document (CDOC-110hdoc50); without `--math` on NIST SP
800-53r5; with no option, `--html` and `--page-markers` on the annotated US Constitution
(GPO-CONAN-2017, a 9 MB Markdown). Also `tests/two_pass.rs` (the fixtures and a synthesized long
document, 8 option sets, three input splittings) and `tests/batch.rs`. Not run: the 258-input golden set
(not on this machine); `doppler-md --spill-pages 1 RAW` against `doppler-md RAW` checks it.

## Independent JSON Lines output (2026-12-07)

`scripts/bench_jsonl.py` generates a 10,000-page born-digital PDF with twelve
lines of text per page, including quotation marks. Each page uses the same
content stream. The test compares the release binary in whole-document and
streaming modes and reconstructs all 8,179,999 Markdown bytes from JSONL for
each pair, checking offsets, counts and terminal status.

| Mode | Output | Wall s | CPU s | Peak RSS MiB | Output bytes |
|---|---|---:|---:|---:|---:|
| Whole document | Markdown | 2.578 | 2.989 | 42.8 | 8,179,999 |
| Whole document | JSONL | 2.596 | 3.002 | 43.1 | 10,453,415 |
| Streaming | Markdown | 2.076 | 2.792 | 43.0 | 8,179,999 |
| Streaming | JSONL | 2.132 | 2.878 | 43.1 | 10,453,409 |

Medians of three local runs on an Intel Core i7-7700K, alternating format
order across trials. Wall time includes startup and file output. Linux
`wait4` reports user plus system CPU time and peak RSS (largest process in
the command tree). Each conversion had a 150-second timeout. The JSONL
envelope and escaping added about 28% to output size on this text-only
fixture. Image extraction and optional layout annotations were outside the
measurement.

Reproduce from the crate directory after `cargo build --release` with
`PDFTOTEXT=/path/to/doppler/pdftotext python3 scripts/bench_jsonl.py target/release/pdftomarkdown`.
