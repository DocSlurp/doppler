#!/usr/bin/env python3
"""Seed corpora for the harnesses in fuzz/, built from the regression tests' own generators.

    make_seeds.py OUTDIR [--from-tests BINDIR] [--max-bytes N]

writes OUTDIR/<harness>/<sha1 prefix> for every harness. Nothing here is a third-party PDF:

- always: every small page-facts fixture (test/docslurp/page-facts/pf_fixtures.py, one per fact
  family plus xref and object-stream variants) and the builders below (page trees, scans with
  real JPEG and CCITT data, Type 3 and Type 0 fonts), into every harness;
- --from-tests BINDIR (local runs): also every PDF the regression tests in test/docslurp/ hand
  to a util. Each test runs with --bindir pointing at wrappers that save the PDF arguments
  (and stdin, for pdfpagefacts -) by util, then run the real util from BINDIR; whether the
  test passes does not matter. pdfpagecount's PDFs seed pagecount_fuzzer, pdfpagefacts' the
  page-facts harnesses, pdfregions' scancopy_fuzzer, pdftotext's pdftotext_layout_fuzzer (and
  fontrecovery_fuzzer when run with -recover-fonts); every harness also gets every other
  test's PDFs, as they all open whole documents.
"""

import argparse
import hashlib
import inspect
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
TESTS = os.path.join(HERE, "..", "test", "docslurp")
sys.path.insert(0, TESTS)
sys.path.insert(0, os.path.join(TESTS, "page-facts"))
os.environ.setdefault("DOCSLURP_TESTLIB_DIR", TESTS)
import docslurp_testlib as t  # noqa: E402
import pf_fixtures as pf  # noqa: E402

HARNESSES = [
    "pagecount_fuzzer",
    "pagefacts_basic_fuzzer",
    "pagefacts_full_fuzzer",
    "pdftotext_layout_fuzzer",
    "fontrecovery_fuzzer",
    "scancopy_fuzzer",
]
# which harnesses a util's PDFs seed first (all harnesses get them in the end)
BY_UTIL = {
    "pdfpagecount": ["pagecount_fuzzer"],
    "pdfpagefacts": ["pagefacts_basic_fuzzer", "pagefacts_full_fuzzer"],
    "pdfregions": ["scancopy_fuzzer"],
    "pdftotext": ["pdftotext_layout_fuzzer", "fontrecovery_fuzzer"],
}
# page-facts fixtures that are cost-limit bombs: slow to build and far over any max_len
SKIP = ("bomb", "shared_widget", "form_cache", "shared_names", "many_names", "nested_prev", "image_refusal", "image_budget", "run_budget")


def page_tree(depth, fanout, shared=False, count=None):
    """Pages nested <depth> levels with <fanout> kids per node; <shared>: every node's kids are
    the same objects (a DAG); <count>: the root's /Count (default: the real count)."""
    objs = ["<< /Type /Catalog /Pages 2 0 R >>", None, pf.HELV]
    content = len(objs) + 1
    objs.append(t.stream("", b"BT /F1 12 Tf 72 700 Td (page) Tj ET").decode("latin-1"))

    def node(level, parent):
        num = len(objs) + 1
        objs.append(None)
        if level == depth:
            objs[num - 1] = "<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents %d 0 R >>" % (parent, content)
            return num, 1
        kids, total = [], 0
        first = None
        for _ in range(fanout):
            if shared and first is not None:
                kids.append(first)
                total += first_count
                continue
            k, c = node(level + 1, num)
            if first is None:
                first, first_count = k, c
            kids.append(k)
            total += c
        objs[num - 1] = "<< /Type /Pages /Parent %d 0 R /Kids [%s] /Count %d >>" % (parent, " ".join("%d 0 R" % k for k in kids), total)
        return num, total

    first_count = 0
    kids, total = [], 0
    for _ in range(fanout):
        k, c = node(1, 2)
        kids.append(k)
        total += c
    objs[1] = "<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), total if count is None else count)
    return t.build_pdf(objs)


def scan_pdf(kind, words=False, extra_ops=b""):
    """One page that is a scan: a full-page image XObject (real JPEG, CCITT G4 or raw gray
    samples), optionally with an invisible OCR text layer."""
    if kind == "jpeg":
        data, filt, cs, bpc = t.jpeg(64, 80), "/DCTDecode", "/DeviceGray", 8
    elif kind == "jpeg-rgb":
        data, filt, cs, bpc = t.jpeg(48, 64, comps=3), "/DCTDecode", "/DeviceRGB", 8
    elif kind == "ccitt":
        data, filt, cs, bpc = t.ccitt_g4_white(64, 80), "/CCITTFaxDecode /DecodeParms << /K -1 /Columns 64 /Rows 80 >>", "/DeviceGray", 1
    else:
        data, filt, cs, bpc = zlib.compress(bytes((x * 3) & 0xFF for x in range(64 * 80))), "/FlateDecode", "/DeviceGray", 8
    w, h = (48, 64) if kind == "jpeg-rgb" else (64, 80)
    img = t.stream("/Type /XObject /Subtype /Image /Width %d /Height %d /ColorSpace %s /BitsPerComponent %d /Filter %s" % (w, h, cs, bpc, filt), data)
    ops = b"q 612 0 0 792 0 0 cm /Im1 Do Q\n" + extra_ops
    if words:
        ops += b"BT 3 Tr /F1 10 Tf 72 700 Td (scanned words under the image) Tj ET\n"
    return t.simple_page_pdf(ops, resources="<< /Font << /F1 4 0 R >> /XObject << /Im1 6 0 R >> >>", extra_objects=[img])


def type3_pdf():
    """A Type 3 font whose glyph names are numbers and uniXXXX names (Type 3 recovery)."""
    procs = {"g65": b"500 0 0 0 400 600 d1 0 0 m 400 0 l 200 600 l f", "66": b"500 0 0 0 400 600 d1 0 0 400 600 re f", "uni0043": b"500 0 d0 0 0 m 400 300 l S"}
    objs = [
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 500 700] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs 7 0 R /Encoding << /Type /Encoding /Differences [65 /g65 /66 /uni0043] >> /FirstChar 65 /LastChar 67 /Widths [500 500 500] /Resources << >> >>",
        "<< /g65 8 0 R /66 9 0 R /uni0043 10 0 R >>",
    ] + [t.stream("", procs[k]) for k in ("g65", "66", "uni0043")]
    return t.simple_page_pdf(b"BT /T3 24 Tf 72 700 Td (ABCABC) Tj ET", resources="<< /Font << /F1 4 0 R /T3 6 0 R >> >>", extra_objects=objs)


def type0_pdf():
    """An Identity-H Type 0 font without an embedded program or ToUnicode."""
    objs = [
        "<< /Type /Font /Subtype /Type0 /BaseFont /AAAAAA+Missing /Encoding /Identity-H /DescendantFonts [7 0 R] >>",
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /AAAAAA+Missing /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 8 0 R /DW 700 >>",
        "<< /Type /FontDescriptor /FontName /AAAAAA+Missing /Flags 4 /FontBBox [0 -200 1100 1000] /Ascent 900 /Descent -200 /CapHeight 800 /StemV 80 /ItalicAngle 0 >>",
    ]
    return t.simple_page_pdf(b"BT /F2 12 Tf 40 500 Td <0024002500260027> Tj ET", resources="<< /Font << /F2 6 0 R >> >>", extra_objects=objs)


def ruled_table_pdf():
    """A ruled grid with words in its cells (-rules, table search)."""
    ops = [b"0.5 w"]
    for y in (700, 680, 660, 640):
        ops.append(b"72 %d m 372 %d l S" % (y, y))
    for x in (72, 172, 272, 372):
        ops.append(b"%d 640 m %d 700 l S" % (x, x))
    for r, y in enumerate((686, 666, 646)):
        for c, x in enumerate((80, 180, 280)):
            ops.append(b"BT /F1 9 Tf %d %d Td (r%dc%d) Tj ET" % (x, y, r, c))
    return t.simple_page_pdf(b"\n".join(ops))


def generated():
    """(name, bytes) of every generated seed."""
    out = []
    for name, fn in sorted(vars(pf).items()):
        if not name.endswith("_pdf") or not callable(fn) or any(s in name for s in SKIP):
            continue
        try:
            required = [p for p in inspect.signature(fn).parameters.values() if p.default is inspect.Parameter.empty and p.kind not in (p.VAR_POSITIONAL, p.VAR_KEYWORD)]
        except (TypeError, ValueError):
            continue
        if required:
            continue
        try:
            data = fn()
        except Exception as e:  # a fixture that needs something this machine lacks
            print("skipping %s: %s" % (name, e), file=sys.stderr)
            continue
        if isinstance(data, (bytes, bytearray)):
            out.append((name, bytes(data)))
    for update in ("stream", "table-then-stream"):
        out.append(("xref_stream_" + update, pf.xref_stream_pdf(update)))
    out += [
        ("tree_flat", page_tree(1, 5)),
        ("tree_deep", page_tree(6, 2)),
        ("tree_shared", page_tree(4, 3, shared=True)),
        ("tree_count_low", page_tree(2, 3, count=1)),
        ("tree_count_high", page_tree(2, 3, count=500)),
        ("scan_jpeg", scan_pdf("jpeg")),
        ("scan_jpeg_ocr", scan_pdf("jpeg", words=True)),
        ("scan_jpeg_rgb", scan_pdf("jpeg-rgb")),
        ("scan_ccitt", scan_pdf("ccitt", words=True)),
        ("scan_flate", scan_pdf("flate")),
        ("scan_jpeg_overpaint", scan_pdf("jpeg", extra_ops=b"0 0 1 rg 100 100 50 50 re f\n")),
        ("scan_jpeg_clip", scan_pdf("jpeg", extra_ops=b"q 10 10 300 300 re W n /Im1 Do Q\n")),
        ("type3", type3_pdf()),
        ("type0_missing", type0_pdf()),
        ("ruled_table", ruled_table_pdf()),
    ]
    return out


WRAPPER = """#!/bin/sh
# saves the PDFs handed to %(util)s, then runs the real one
for a in "$@"; do
  case "$a" in
    -) ;;
    -*) ;;
    *) if [ -f "$a" ] && [ "$(head -c 4 "$a" 2>/dev/null)" = "%%PDF" ]; then
         cp "$a" "%(dir)s/$(cksum < "$a" | tr ' ' _)" 2>/dev/null
       fi ;;
  esac
done
case " $* " in
  *" -recover-fonts "*) for a in "$@"; do [ -f "$a" ] && cp "$a" "%(fonts)s/$(cksum < "$a" | tr ' ' _)" 2>/dev/null; done ;;
esac
# pdfpagefacts reads the PDF from stdin when its file is "-" (for pdftotext "-" is the output)
if [ "%(util)s" = pdfpagefacts ]; then
  case " $* " in
    *" - ")
      tmp="%(dir)s/stdin.$$"
      cat > "$tmp"
      saved="%(dir)s/stdin_$(cksum < "$tmp" | tr ' ' _)"
      mv "$tmp" "$saved"
      exec "%(real)s" "$@" < "$saved" ;;
  esac
fi
exec "%(real)s" "$@"
"""


def from_tests(bindir, scratch, timeout):
    """(util, bytes) of every PDF the regression tests hand to a util."""
    wrap = os.path.join(scratch, "bin")
    saved = os.path.join(scratch, "saved")
    os.makedirs(wrap)
    for util in sorted(os.listdir(bindir)):
        real = os.path.join(bindir, util)
        if not (os.path.isfile(real) and os.access(real, os.X_OK)):
            continue
        dest = os.path.join(saved, util)
        os.makedirs(dest, exist_ok=True)
        fonts = os.path.join(saved, "recover-fonts")
        os.makedirs(fonts, exist_ok=True)
        path = os.path.join(wrap, util)
        with open(path, "w") as f:
            f.write(WRAPPER % {"util": util, "dir": dest, "fonts": fonts, "real": os.path.abspath(real)})
        os.chmod(path, stat.S_IRWXU)
    scripts = []
    for root, _, files in os.walk(TESTS):
        scripts += [os.path.join(root, f) for f in files if f.startswith("test_") and f.endswith(".py")]
    env = dict(os.environ, DOCSLURP_TESTLIB_DIR=TESTS, PAGE_FACTS_FUZZ_CASES="16")
    for script in sorted(scripts):
        try:
            subprocess.run([sys.executable, "-I", script, "--bindir", wrap], env=env, cwd=scratch, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=timeout)
            print("ran %s" % os.path.relpath(script, TESTS), file=sys.stderr)
        except subprocess.TimeoutExpired:
            print("timed out %s (kept what it saved)" % os.path.relpath(script, TESTS), file=sys.stderr)
    out = []
    for util in sorted(os.listdir(saved)):
        for name in sorted(os.listdir(os.path.join(saved, util))):
            with open(os.path.join(saved, util, name), "rb") as f:
                out.append((util, f.read()))
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("outdir")
    ap.add_argument("--from-tests", metavar="BINDIR", help="also harvest the PDFs the regression tests run the utils in BINDIR on")
    ap.add_argument("--max-bytes", type=int, default=262144, help="skip larger seeds (default 262144, the harnesses' max_len)")
    ap.add_argument("--test-timeout", type=int, default=300, help="seconds per test script with --from-tests")
    args = ap.parse_args()

    seeds = {h: {} for h in HARNESSES}

    def add(harnesses, data):
        if not data.startswith(b"%PDF") or len(data) > args.max_bytes:
            return False
        key = hashlib.sha1(data).hexdigest()[:20]
        for h in harnesses:
            seeds[h][key] = data
        return True

    n = sum(add(HARNESSES, data) for _, data in generated())
    print("%d generated seeds" % n, file=sys.stderr)
    if args.from_tests:
        scratch = tempfile.mkdtemp(prefix="doppler-seeds.")
        try:
            harvested = from_tests(args.from_tests, scratch, args.test_timeout)
        finally:
            shutil.rmtree(scratch, ignore_errors=True)
        m = 0
        for util, data in harvested:
            if util == "recover-fonts":
                m += add(["fontrecovery_fuzzer"], data)
            else:
                m += add(BY_UTIL.get(util, []) or HARNESSES, data)
                add(HARNESSES, data)
        print("%d PDFs harvested from the regression tests" % m, file=sys.stderr)

    for h, files in seeds.items():
        d = os.path.join(args.outdir, h)
        os.makedirs(d, exist_ok=True)
        for key, data in files.items():
            with open(os.path.join(d, key), "wb") as f:
                f.write(data)
        print("%s: %d seeds" % (h, len(files)), file=sys.stderr)


if __name__ == "__main__":
    main()
