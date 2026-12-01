"""The decoded content budget is per run, not per page (ContentReadBudget).

Every page of these documents draws the same FlateDecode content stream (one /Contents
reference shared by all pages). The stream is a few dozen KB on disk and 40 MiB decoded:
under the page's own limit (64 MiB), so a budget that started afresh on every page read it
once per page, N pages costing N times the budget. The run's budget (64 MiB plus 1 MiB a page
started) stops the run on the second page: pdftotext exits 8 with a fixed message and the
pages up to that one, pdfpagefacts exits 3. A run of one page, or a -f/-l range of one page,
reads it whole. The real reproducer (100 MiB of `q Q` on 3 pages) is the same shape.
"""

import os
import re
import subprocess
import sys
import time
import zlib

sys.path.insert(0, os.environ.get("DOCSLURP_TESTLIB_DIR", os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
import docslurp_testlib as t  # noqa: E402

utils = t.Utils.from_args()
CONTENT_BUDGET = 8
LIMIT = 3  # pdfpagefacts
MIB = 1 << 20
MARKER = "ZZDOCMARKER"  # in the document's text; never on stderr


def shared_content_pdf(pages, decoded=40 * MIB):
    """`pages` pages whose /Contents all name object 3: a word, then spaces to `decoded` bytes."""
    head = b"BT /F1 12 Tf 72 700 Td (" + MARKER.encode() + b") Tj ET\n"
    data = head + b" " * (decoded - len(head) - 4) + b"q Q\n"
    body = zlib.compress(data, 9)
    kids = " ".join("%d 0 R" % (5 + i) for i in range(pages))
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, pages),
        b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(body) + body + b"\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ] + ["<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 3 0 R >>"] * pages
    return t.build_pdf(objects)


def inline_image_pdf(pages, raw=40 * MIB):
    """`pages` pages sharing one content stream: a word, then an inline image of `raw` bytes of
    unfiltered data (read through the content stream, charged like any content byte)."""
    head = b"BT /F1 12 Tf 72 700 Td (" + MARKER.encode() + b") Tj ET\n"
    width = 1024
    height = raw // width
    data = head + b"q 100 0 0 100 0 0 cm BI /W %d /H %d /CS /G /BPC 8 ID\n" % (width, height) + b"\x00" * (width * height) + b"\nEI Q\n"
    body = zlib.compress(data, 9)
    kids = " ".join("%d 0 R" % (5 + i) for i in range(pages))
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, pages),
        b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(body) + body + b"\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ] + ["<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 3 0 R >>"] * pages
    return t.build_pdf(objects)


def heavy_first_page_pdf(pages=3):
    """Page 1 draws 80 MiB (past the page's own limit), the later pages a word each."""
    head = b"BT /F1 12 Tf 72 700 Td (" + MARKER.encode() + b") Tj ET\n"
    heavy = zlib.compress(head + b" " * (80 * MIB), 9)
    light = zlib.compress(head, 9)
    kids = " ".join("%d 0 R" % (6 + i) for i in range(pages))
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [%s] /Count %d >>" % (kids, pages),
        b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(heavy) + heavy + b"\nendstream",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(light) + light + b"\nendstream",
    ] + ["<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents %d 0 R >>" % (3 if i == 0 else 5) for i in range(pages)]
    return t.build_pdf(objects)


def run(util, *args, timeout=120):
    proc = subprocess.run([os.path.join(utils.bindir, util)] + [str(a) for a in args], capture_output=True, timeout=timeout)
    return proc.returncode, proc.stdout.decode("utf-8", "replace"), proc.stderr.decode("utf-8", "replace")


def pages_of(xhtml):
    return re.findall(r"<page [^>]*>", xhtml)


with t.TempDir() as d:
    three = d.write("shared-3.pdf", shared_content_pdf(3))
    one = d.write("shared-1.pdf", shared_content_pdf(1))
    t.check(os.path.getsize(three) < 200_000, "the fixture is small on disk", repr(os.path.getsize(three)))

    # one page: the whole stream is read (it is under the page's limit)
    rc, out, err = run("pdftotext", "-bbox-layout", one, "-")
    t.check(rc == 0 and MARKER in out and "contentTruncated" not in out, "one page reads its 40 MiB", repr((rc, err[-200:])))

    # three pages sharing it: the run stops on page 2, the page that spent the run's budget
    start = time.monotonic()
    rc, out, err = run("pdftotext", "-bbox-layout", three, "-")
    elapsed = time.monotonic() - start
    seen = pages_of(out)
    t.check(rc == CONTENT_BUDGET, "a shared stream past the run's budget: exit 8", repr((rc, err[-300:])))
    t.check(len(seen) == 2 and "contentTruncated" not in seen[0] and 'contentTruncated="1"' in seen[1], "pages 1 and 2 written, page 2 truncated, no page 3", repr(seen))
    t.check(out.rstrip().endswith("</html>"), "the XHTML is still closed", out[-80:])
    t.check("pdftotext: document content budget exceeded" in err, "fixed message on stderr", err[-300:])
    t.check(MARKER not in err, "no document text on stderr", err[-300:])
    rc, out, err = run("pdftotext", "-q", "-bbox-layout", three, "-")
    t.check(rc == CONTENT_BUDGET and err == "", "-q: exit 8, nothing on stderr", repr((rc, err)))

    # every output mode stops the same way
    rc, out, _ = run("pdftotext", "-q", three, "-")
    t.check(rc == CONTENT_BUDGET and out.startswith(MARKER) and out.count("\f") == 2, "plain text: pages 1 and 2, exit 8", repr((rc, out[:20], out.count("\f"))))
    rc, out, _ = run("pdftotext", "-q", "-bbox", three, "-")
    t.check(rc == CONTENT_BUDGET and len(pages_of(out)) == 2, "-bbox: two pages, exit 8", repr((rc, len(pages_of(out)))))
    rc, out, _ = run("pdftotext", "-q", "-tsv", three, "-")
    t.check(rc == CONTENT_BUDGET and out.count("###PAGE###") == 2, "-tsv: two pages, exit 8", repr((rc, out.count("###PAGE###"))))

    # inline image data counts too (read through EmbedStream from the shared stream)
    inline = d.write("inline-3.pdf", inline_image_pdf(3))
    rc, out, _ = run("pdftotext", "-q", "-bbox-layout", inline, "-")
    t.check(rc == CONTENT_BUDGET and len(pages_of(out)) == 2, "shared inline image data past the run's budget: exit 8 on page 2", repr((rc, len(pages_of(out)))))
    rc, out, _ = run("pdftotext", "-q", "-bbox-layout", "-l", 1, inline, "-")
    t.check(rc == 0 and "contentTruncated" not in out, "one page of it: exit 0", repr(rc))

    # only a page's own limit (64 MiB): that page is truncated, the run goes on, exit 7
    heavy = d.write("heavy-first.pdf", heavy_first_page_pdf())
    rc, out, err = run("pdftotext", "-bbox-layout", heavy, "-")
    seen = pages_of(out)
    t.check(rc == 7 and len(seen) == 3 and 'contentTruncated="1"' in seen[0] and "contentTruncated" not in seen[1] + seen[2], "a page past its own limit: exit 7, every page written", repr((rc, seen)))
    t.check("document content budget" not in err and out.count(MARKER) == 2, "exit 7: the later pages are whole", repr((err[-200:], out.count(MARKER))))

    # a range is credited its own pages: one page of the three reads it whole
    for page in (1, 2, 3):
        rc, out, err = run("pdftotext", "-q", "-bbox-layout", "-f", page, "-l", page, three, "-")
        t.check(rc == 0 and len(pages_of(out)) == 1 and "contentTruncated" not in out and MARKER in out, "-f %d -l %d: exit 0, whole page" % (page, page), repr((rc, err[-200:])))

    # pdfpagefacts has the same budget for the same pages: limit (3), its own fixed message
    rc, out, err = run("pdfpagefacts", three)
    lines = [l for l in out.splitlines() if l]
    t.check(rc == LIMIT and "pdfpagefacts: document content budget exceeded" in err, "pdfpagefacts: exit 3, fixed message", repr((rc, err)))
    t.check(len(lines) == 3 and '"run"' not in lines[-1], "pdfpagefacts: doc line and pages 1 and 2, no run line", repr([l[:60] for l in lines]))
    rc, _, err = run("pdfpagefacts", "-f", 3, "-l", 3, three)
    t.check(rc == 0, "pdfpagefacts -f 3 -l 3: exit 0", repr((rc, err)))

    # facts from pdftotext agree with pdfpagefacts and stop at the same page
    r, w = os.pipe()
    proc = subprocess.Popen([os.path.join(utils.bindir, "pdftotext"), "-q", "-bbox-layout", "-page-facts-fd", str(w), three, "-"], stdout=subprocess.DEVNULL, pass_fds=(w,))
    os.close(w)
    with os.fdopen(r, "rb") as facts:
        pdftotext_lines = [l for l in facts.read().decode().splitlines() if l]
    t.check(proc.wait(timeout=120) == CONTENT_BUDGET and len(pdftotext_lines) == 3, "pdftotext facts: exit 8, doc line and two pages", repr(len(pdftotext_lines)))

    print("three shared pages stopped in %.2f s" % elapsed)

    # pdftotext -max-memory MiB (default 4096, 0 for none): the address space, as pdfpagecount
    # and pdfpagefacts; an allocation past it exits 9 (one through gmalloc aborts: 134)
    for args in ((), ("-max-memory", 0), ("-max-memory", 4096)):
        rc, out, _ = run("pdftotext", *(args + (one, "-")))
        t.check(rc == 0 and MARKER in out, "pdftotext %r: exit 0" % (args,), repr(rc))
    for v in (-1, "x", 1073741825, "1.5", ""):
        rc, out, _ = run("pdftotext", "-max-memory", v, one, "-")
        t.check(rc == 99 and out == "", "-max-memory %r: exit 99" % (v,), repr(rc))
    if sys.platform.startswith("linux"):  # RLIMIT_AS is not enforced everywhere (macOS)
        rc, out, err = run("pdftotext", "-max-memory", 1, one, "-")
        # where the first allocation fails decides how: 9, a gmalloc abort, a document Poppler
        # could not read (1), or a stack that could not grow
        t.check(rc in (1, 9, -6, -11) and MARKER not in out and MARKER not in err, "-max-memory 1: fails", repr((rc, err[-200:])))
        if rc == 9:
            t.check(err == "pdftotext: out of memory\n", "exit 9: the fixed message", repr(err))

t.finish()
