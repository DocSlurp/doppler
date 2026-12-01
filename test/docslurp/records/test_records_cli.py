"""pdftotext -records: what it needs and refuses, the stream's framing (magic, version, word
scale, records ending in an end record), one record per XHTML word, rule, image and page, and
page facts identical to the XHTML run's. The values are compared by the converter's tests
(docslurp/doppler-md/tests/records.rs) and its differential script."""
import os
import re
import subprocess
import sys

sys.path.insert(0, os.environ.get("DOCSLURP_TESTLIB_DIR", os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
import docslurp_testlib as t  # noqa: E402

MAGIC = b"\x89DPLREC\n"
NAMES = {0x10: "page", 0x11: "page_end", 0x12: "flow", 0x13: "block", 0x14: "line", 0x15: "line_end", 0x16: "font",
         0x17: "word", 0x18: "raw_word", 0x19: "rule", 0x1a: "image", 0x1b: "graphic", 0x1c: "xref", 0x1f: "end"}


def varint(b, i):
    v, shift = 0, 0
    while True:
        c = b[i]
        i += 1
        v |= (c & 0x7f) << shift
        shift += 7
        if c < 0x80:
            return v, i


def records(stream):
    """[(name, payload)] of a whole stream; asserts the framing."""
    t.check(stream[:8] == MAGIC, "magic", stream[:16])
    t.check(stream[8] == 1, "version 1")
    out, i = [], 10
    while i < len(stream):
        kind = stream[i]
        n, j = varint(stream, i + 1)
        t.check(kind in NAMES and j + n <= len(stream), "known record within the stream", (kind, n))
        out.append((NAMES.get(kind), stream[j:j + n]))
        i = j + n
    t.check(out and out[-1] == ("end", b""), "ends with an end record", out[-1:] if out else None)
    t.check(sum(1 for r in out if r[0] == "end") == 1, "one end record")
    return out


utils = t.Utils.from_args()
pdftotext = os.path.join(utils.bindir, "pdftotext")
content = (b"BT /F1 12 Tf 72.123456 700.654321 Td (Same style words & <tags>) Tj "
           b"/F1 9 Tf 1 0 0 rg (red) Tj ET "
           b"BT /F1 12 Tf 3 Tr 72 600 Td (hidden words) Tj ET "
           b"BT /F1 12 Tf 0 Tr 0 1 -1 0 300 300 Tm (Rotated) Tj ET "
           b"0 0 1 RG 2 w 72 560 m 540 560 l S 0.5 g 72 500 200 20 re f "
           b"q 100 0 0 50 72 400 cm BI /W 2 /H 2 /BPC 8 /CS /G ID \x00\xff\xff\x00 EI Q")
with t.TempDir() as d:
    path = d.write("page.pdf", t.simple_page_pdf(content))
    base = ["-q", "-bbox-layout", "-wordmeta", "-rules", "-images", "-crop-sizes"]
    for compact in (["-compact-layout"], []):
        xhtml = utils.run("pdftotext", *base, *compact, path, "-")
        stream = utils.run("pdftotext", *base, *compact, "-records", path, "-", binary=True)
        recs = records(stream)
        t.check(stream[9] == (3 if compact else 6), "word scale", stream[9])
        kinds = [r[0] for r in recs]
        t.check(kinds.count("word") + kinds.count("raw_word") == xhtml.count("<word "), "one record per word", kinds)
        t.check(kinds.count("rule") == len(re.findall(r"<(rule|box) ", xhtml)), "one record per rule and box")
        t.check(kinds.count("image") == xhtml.count("<image "), "one record per image")
        t.check(kinds.count("page") == kinds.count("page_end") == xhtml.count("<page "), "one record per page")
        t.check(kinds.count("line") == kinds.count("line_end") == xhtml.count("<line "), "one record per line")
        t.check(len(stream) < len(xhtml), "records are smaller than the XHTML", (len(stream), len(xhtml)))

    # the page facts do not depend on the handoff
    facts = []
    for extra in ([], ["-records"]):
        r, w = os.pipe()
        proc = subprocess.Popen([pdftotext, *base, "-compact-layout", *extra, "-page-facts-fd", str(w), path, "-"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, pass_fds=(w,))
        os.close(w)
        with os.fdopen(r, "rb") as f:
            lines = f.read()
        proc.wait(timeout=60)
        t.check(proc.returncode == 0, "page facts run", proc.stderr.read())
        proc.stderr.close()
        facts.append(re.sub(rb'"(totalMs|factsMs|peakRssKiB)":\d+,?', b"", lines))
    t.check(facts[0] == facts[1] and facts[0], "same page facts with and without -records")

    # what -records needs and refuses: usage errors, nothing on stdout
    for args in (["-bbox-layout", "-records"], ["-records", "-wordmeta"], ["-bbox", "-wordmeta", "-records"],
                 ["-bbox-layout", "-wordmeta", "-glyphs", "-records"],
                 ["-bbox-layout", "-wordmeta", "-tagged-span-evidence", "-records"]):
        p = subprocess.run([pdftotext, "-q", *args, path, "-"], capture_output=True, timeout=60)
        t.check(p.returncode == 99 and not p.stdout, "refused: " + " ".join(args), (p.returncode, p.stdout[:40]))

    # a file that is not a PDF: no stream at all
    bad = d.write("bad.pdf", b"%PDF-1.7\nnot a document")
    p = subprocess.run([pdftotext, "-q", "-bbox-layout", "-wordmeta", "-records", bad, "-"], capture_output=True, timeout=60)
    t.check(p.returncode != 0 and not p.stdout, "unreadable input writes nothing", (p.returncode, p.stdout[:40]))
t.finish()
