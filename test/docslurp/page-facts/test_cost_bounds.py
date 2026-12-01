"""Page facts on hostile input: what facts cost next to the pdftotext pass they ride on.

Each case is a small generated PDF built so that one facts path used to cost far more than the
text pass (an adversarial review measured each): its facts CPU (pdftotext -page-facts-fd at
level full, and pdfpagefacts) must stay within a few seconds of, and at most about three times,
the CPU of the plain `pdftotext -bbox-layout` pass. Also: pdftotext -timeout, the unchanged
stderr of pdftotext with facts, and (with --probe) what confine() denies.
"""

import argparse
import json
import os
import resource
import tempfile
import subprocess
import sys
import time
import zlib

sys.path.insert(0, os.environ.get("DOCSLURP_TESTLIB_DIR", os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
import docslurp_testlib as t  # noqa: E402

parser = argparse.ArgumentParser()
parser.add_argument("--bindir", required=True)
parser.add_argument("--probe", default="")
args, _ = parser.parse_known_args()
BIN = args.bindir


class Doc:
    """Numbered PDF objects; reserve() hands out numbers, add() fills them."""

    def __init__(self):
        self.objs = {}
        self.n = 0

    def reserve(self):
        self.n += 1
        return self.n

    def add(self, body, num=None):
        num = num or self.reserve()
        self.objs[num] = body if isinstance(body, bytes) else body.encode("latin-1")
        return num

    def stream(self, data, extra="", compress=False):
        data = data if isinstance(data, bytes) else data.encode("latin-1")
        if compress:
            data = zlib.compress(data, 9)
            extra += " /Filter /FlateDecode"
        return self.add(b"<< " + extra.encode("latin-1") + b" /Length %d >>\nstream\n" % len(data) + data + b"\nendstream")

    def write_objstm(self, root, groups):
        """The PDF with each object of <groups> (lists of object numbers) inside an object stream of
        its own group, other objects direct, and a cross-reference stream."""
        import struct
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        entries = {}
        grouped = {k for g in groups for k in g}
        for num in sorted(self.objs):
            if num not in grouped:
                entries[num] = (1, len(out), 0)
                out += b"%d 0 obj\n" % num + self.objs[num] + b"\nendobj\n"
        nxt = self.n + 1
        for g in groups:
            hdr, body = bytearray(), bytearray()
            for j, k in enumerate(g):
                hdr += b"%d %d " % (k, len(body))
                body += self.objs[k] + b"\n"
                entries[k] = (2, nxt, j)
            data = zlib.compress(bytes(hdr) + bytes(body), 9)
            entries[nxt] = (1, len(out), 0)
            out += b"%d 0 obj\n<< /Type /ObjStm /N %d /First %d /Filter /FlateDecode /Length %d >>\nstream\n" % (nxt, len(g), len(hdr), len(data)) + data + b"\nendstream\nendobj\n"
            nxt += 1
        xs = nxt
        entries[xs] = (1, len(out), 0)
        rows = b"".join(struct.pack(">BIH", *entries.get(k, (0, 0, 0))) for k in range(xs + 1))
        data = zlib.compress(rows, 9)
        out += b"%d 0 obj\n<< /Type /XRef /Size %d /W [1 4 2] /Root %d 0 R /Filter /FlateDecode /Length %d >>\nstream\n" % (xs, xs + 1, root, len(data)) + data + b"\nendstream\nendobj\n"
        out += b"startxref\n%d\n%%%%EOF\n" % entries[xs][1]
        return bytes(out)

    def pages_tagged(self, contents, font, root):
        """One tagged page per content stream, page i naming parent-tree key i."""
        pages = self.reserve()
        kids = [self.add("<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /StructParents %d >>" % (pages, c, font, i)) for i, c in enumerate(contents)]
        self.add("<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), len(kids)), pages)
        cat = self.add("<< /Type /Catalog /Pages %d 0 R /StructTreeRoot %d 0 R /MarkInfo << /Marked true >> >>" % (pages, root))
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offs = {}
        for num in sorted(self.objs):
            offs[num] = len(out)
            out += b"%d 0 obj\n" % num + self.objs[num] + b"\nendobj\n"
        xref = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f \n" % (self.n + 1)
        for i in range(1, self.n + 1):
            out += b"%010d 00000 n \n" % offs[i] if i in offs else b"0000000000 65535 f \n"
        out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (self.n + 1, cat, xref)
        return bytes(out)

    def pages(self, contents, resources="", catalog_extra="", page_extra="", media="0 0 612 792"):
        """One page per content stream object number (repeats allowed); returns the PDF bytes."""
        pages = self.reserve()
        res = resources if isinstance(resources, list) else [resources] * len(contents)
        kids = [self.add("<< /Type /Page /Parent %d 0 R /MediaBox [%s] /Contents %d 0 R /Resources << %s >> %s >>" % (pages, media, c, r, page_extra)) for c, r in zip(contents, res)]
        self.add("<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), len(kids)), pages)
        root = self.add("<< /Type /Catalog /Pages %d 0 R %s >>" % (pages, catalog_extra))
        out = bytearray(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n")
        offs = {}
        for num in sorted(self.objs):
            offs[num] = len(out)
            out += b"%d 0 obj\n" % num + self.objs[num] + b"\nendobj\n"
        xref = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f \n" % (self.n + 1)
        for i in range(1, self.n + 1):
            out += b"%010d 00000 n \n" % offs[i] if i in offs else b"0000000000 65535 f \n"
        out += b"trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (self.n + 1, root, xref)
        return bytes(out)


# --- fixtures -------------------------------------------------------------------------------


def big_indexed():
    """An /Indexed colour space whose lookup string is 600 KB of hex."""
    return "[/Indexed /DeviceRGB 255 <" + "00" * 300000 + ">]"


def image_shared_space(draws=1000, distinct=1, icc=False):
    """<distinct> image XObjects naming one large indirect colour space (or an ICC profile whose
    /N is that large object), drawn <draws> times in all on one page."""
    d = Doc()
    big = d.add(big_indexed())
    if icc:
        prof = d.stream("x", "/N %d 0 R" % big)
        cs = "[/ICCBased %d 0 R]" % prof
    else:
        cs = "%d 0 R" % big
    xs = [d.stream("\xff", "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace %s" % cs) for _ in range(distinct)]
    ops = "".join("q 100 0 0 100 %d %d cm /X%d Do Q\n" % (i % 5 * 100, i // 5 % 7 * 100, i % distinct) for i in range(draws))
    content = d.stream(ops, compress=True)
    return d.pages([content], resources="/XObject << %s >>" % " ".join("/X%d %d 0 R" % (i, x) for i, x in enumerate(xs)))


def ocmd_chain(depth=20, form=False, width=2):
    """An XObject whose /OC is an OCMD /VE of <depth> levels, each an /And naming the level
    below <width> times by reference (2^depth evaluations without memoisation)."""
    d = Doc()
    ocg = d.add("<< /Type /OCG /Name (a) >>")
    prev = d.add("[/And %d 0 R %d 0 R]" % (ocg, ocg))
    for _ in range(depth - 1):
        prev = d.add("[/And %s]" % " ".join(["%d 0 R" % prev] * width))
    ocmd = d.add("<< /Type /OCMD /VE %d 0 R >>" % prev)
    if form:
        x = d.stream("0 0 m 1 1 l S", "/Type /XObject /Subtype /Form /BBox [0 0 10 10] /OC %d 0 R" % ocmd)
    else:
        x = d.stream("\xff", "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /OC %d 0 R" % ocmd)
    content = d.stream("q 100 0 0 100 0 0 cm /X Do Q")
    return d.pages([content], resources="/XObject << /X %d 0 R >>" % x, catalog_extra="/OCProperties << /OCGs [%d 0 R] /D << >> >>" % ocg)


def ocmd_wide(operands=12000):
    """An image whose /OC is an OCMD /VE /And of <operands> shown groups: past the operand
    budget, so visible, with limit-hit."""
    d = Doc()
    ocg = d.add("<< /Type /OCG /Name (a) >>")
    ve = d.add("[/And %s]" % " ".join(["%d 0 R" % ocg] * operands))
    ocmd = d.add("<< /Type /OCMD /VE %d 0 R >>" % ve)
    x = d.stream("\xff", "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /OC %d 0 R" % ocmd)
    content = d.stream("q 300 0 0 300 0 0 cm /X Do Q")
    return d.pages([content], resources="/XObject << /X %d 0 R >>" % x, catalog_extra="/OCProperties << /OCGs [%d 0 R] /D << >> >>" % ocg)


def error_dense(pages=4, draws=50):
    """Pages drawing a form 50 times whose 1 MB content is unknown operators of high bytes: one
    poppler error per 121 bytes."""
    d = Doc()
    junk = (b"\x80" * 120 + b"\n") * 8000
    fx = d.stream(junk, "/Type /XObject /Subtype /Form /BBox [0 0 10 10]", compress=True)
    content = d.stream("/X Do\n" * draws, compress=True)
    return d.pages([content] * pages, resources="/XObject << /X %d 0 R >>" % fx)


def save_restore_dense(pages=40):
    """Pages sharing one 16 MiB content stream of `q Q`: about 1.5 s of CPU a page, within the
    run's decoded content budget for several seconds (a run that -timeout must stop)."""
    d = Doc()
    content = d.stream(b"q Q\n" * (4 << 20), compress=True)
    return d.pages([content] * pages)


def slim_graphics(pages=2000):
    """Pages whose drawing fills all 16x16 summary cells: the upper half diagonal strokes that
    chain into one figure, the lower half isolated dots."""
    w, h = 612.0 / 16, 792.0 / 16
    ops = []
    for r in range(16):
        for c in range(16):
            x0, y0 = c * w, r * h
            if r >= 8:
                ops.append("%.1f %.1f m %.1f %.1f l S" % (x0 + w / 2, y0 + h / 2, x0 + w / 2 + 0.5, y0 + h / 2 + 0.5))
            else:
                ops.append("%.1f %.1f m %.1f %.1f l S" % (x0 - 1, y0 + 1, x0 + w + 1, y0 + h - 1))
    d = Doc()
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content] * pages)


def rule_grid(pages=500, n=512):
    """Pages of n horizontal and n vertical hairline rules that all cross."""
    ops = ["0.1 w"]
    for i in range(n):
        ops.append("5 %.1f m 600 %.1f l S" % (10 + i * 1.5, 10 + i * 1.5))
    for i in range(n):
        ops.append("%.2f 5 m %.2f 785 l S" % (5 + i * 1.15, 5 + i * 1.15))
    d = Doc()
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content] * pages)


def thin_rule_mesh(pages=20, n=2400):
    """Pages of n horizontal and n vertical thin rules that all cross (issue 43), under the
    layout walker's 5,000 rules a page: the thin-rule search's union-find would visit n x n
    pairs; it stops at its visit cap (2^20)."""
    ops = ["0.1 w"]
    for i in range(n):
        ops.append("5 %.3f m 600 %.3f l S" % (10 + i * 0.32, 10 + i * 0.32))
    for i in range(n):
        ops.append("%.3f 5 m %.3f 785 l S" % (5 + i * 0.245, 5 + i * 0.245))
    d = Doc()
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content] * pages)


def rule_budget(pages=11, n=19000):
    """<pages> pages of <n> one-point square fills (thin rules to pdftotext -rules), past the run's
    200,000-rule budget, then a page with a ruled 3 x 4 table."""
    d = Doc()
    noise = d.stream("\n".join("%d %d 1 1 re f" % (5 + (k % 600), 5 + 2 * (k // 600)) for k in range(n)), compress=True)
    table = ["0.5 w"] + ["72 %d m 472 %d l S" % (y, y) for y in (700, 670, 640, 610)] + ["%d 610 m %d 700 l S" % (x, x) for x in (72, 172, 272, 372, 472)]
    last = d.stream("\n".join(table), compress=True)
    return d.pages([noise] * pages + [last])


FONT = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"


def rule_spread(pages=50, bands=6):
    """Pages whose text is half a point high (the grid search scales its thresholds with the body
    size: rules 1.5 points long, a 4-point row gap) under bands of 4 rows of 165 rules 1.6
    points long. Rows are 1.1 points apart and rules 2.1 apart along a row, so none are joined;
    each row is 0.9 points right of the last, so no rule overlaps another's group enough to
    join it: every band keeps 660 groups open, and a grouping that visits every open group is
    quadratic (about 220,000 visits a band)."""
    ops = ["BT /F1 0.5 Tf 100 100 Td (aaaa bbbb cccc) Tj ET", "0.1 w"]
    for b in range(bands):
        for r in range(4):
            y = 760 - 10 * b - 1.1 * r
            for k in range(165):
                x = 5 + 3.7 * k + 0.9 * r
                ops.append("%.2f %.2f m %.2f %.2f l S" % (x, y, x + 1.6, y))
    d = Doc()
    font = d.add(FONT)
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content] * pages, resources="/Font << /F1 %d 0 R >>" % font)


def words_over_images(pages=20, images=32, words=60000):
    """Pages of <images> image draws under <words> one-letter words: every word is tested against
    every listed image."""
    d = Doc()
    font = d.add(FONT)
    im = d.stream(b"\xff\xd8x\xff\xd9", "/Type /XObject /Subtype /Image /Width 10 /Height 10 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode")
    ops = ["q 18 0 0 24 %d %d cm /Im Do Q" % (10 + 19 * (k % 32), 20 + 25 * (k // 32)) for k in range(images)]
    line = " ".join("a" for _ in range(100))
    for k in range(words // 100):
        ops.append("BT /F1 4 Tf %d %d Td (%s) Tj ET" % (5, 780 - (k % 190) * 4, line))
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content] * pages, resources="/Font << /F1 %d 0 R >> /XObject << /Im %d 0 R >>" % (font, im))




def oc_marked(kind, sections, operands=9990):
    """A page that shows "shown" and draws "hidden" in <sections> optional-content sections,
    each naming one OCMD over an OFF group with <operands> operands:
      ve      BDC /OC naming an indirect OCMD whose /VE is a flat /Or of <operands> references
      ocgs    BDC /OC naming an indirect OCMD whose /OCGs array has <operands> entries (/AnyOn)
      direct  BDC /OC naming a direct OCMD in /Properties (/VE flat /Or): never cached, so the
              page's operand budget runs out and later sections count as visible, limit-hit
      xobject Do of a form whose /OC is the indirect /VE OCMD"""
    d = Doc()
    off = d.add("<< /Type /OCG /Name (off) >>")
    font = d.add(FONT)
    refs = " ".join(["%d 0 R" % off] * operands)
    res = "/Font << /F1 %d 0 R >>" % font
    if kind == "ocgs":
        oc = "%d 0 R" % d.add("<< /Type /OCMD /OCGs [%s] /P /AnyOn >>" % refs)
    elif kind == "direct":
        oc = "<< /Type /OCMD /VE [/Or %s] >>" % refs
    else:
        oc = "%d 0 R" % d.add("<< /Type /OCMD /VE %d 0 R >>" % d.add("[/Or %s]" % refs))
    if kind == "xobject":
        x = d.stream("BT /F1 12 Tf 0 0 Td (hidden) Tj ET", "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << %s >> /OC %s" % (res, oc))
        res += " /XObject << /X %d 0 R >>" % x
        body = "/X Do\n" * sections
    else:
        res += " /Properties << /P0 %s >>" % oc
        body = "/OC /P0 BDC BT /F1 12 Tf 72 600 Td (hidden) Tj ET EMC\n" * sections
    content = d.stream("BT /F1 12 Tf 72 700 Td (shown) Tj ET\n" + body, compress=True)
    return d.pages([content], resources=res, catalog_extra="/OCProperties << /OCGs [%d 0 R] /D << /OFF [%d 0 R] >> >>" % (off, off))


def oc_history(kind):
    """Two pages over shared /Properties, both naming the same OCMDs, so a whole-document run
    answers page 2 from what page 1 cached. Page 2 ends with "hidden" in a section over an OFF
    group:
      spent   22 distinct OCMDs /VE /And of 9,990 shown groups, on each page: page 2's operand
              budget runs out before its last section, so "hidden" counts as visible, limit-hit
      under   10 such OCMDs: within budget, so "hidden" stays hidden, no limit-hit
      shared  page 1's one section is /VE /And R (R an indirect /And of 9,998 shown groups);
              page 2's only one is /VE [/And R off]: past the 10,000-operand expression limit,
              so visible, limit-hit, even though page 1 evaluated R already"""
    d = Doc()
    on = d.add("<< /Type /OCG /Name (on) >>")
    off = d.add("<< /Type /OCG /Name (off) >>")
    font = d.add(FONT)
    props = {}
    if kind == "shared":
        r = d.add("[/And %s]" % " ".join(["%d 0 R" % on] * 9998))
        props["A"] = d.add("<< /Type /OCMD /VE [/And %d 0 R] >>" % r)
        props["H"] = d.add("<< /Type /OCMD /VE [/And %d 0 R %d 0 R] >>" % (r, off))
        early, late = "/OC /A BDC EMC\n", ""
    else:
        n = 22 if kind == "spent" else 10
        for k in range(n):
            props["M%d" % k] = d.add("<< /Type /OCMD /VE [/And %s] >>" % " ".join(["%d 0 R" % on] * 9990))
        props["H"] = d.add("<< /Type /OCMD /OCGs [%d 0 R] >>" % off)
        early = late = "".join("/OC /M%d BDC EMC\n" % k for k in range(n))
    res = "/Font << /F1 %d 0 R >> /Properties << %s >>" % (font, " ".join("/%s %d 0 R" % kv for kv in props.items()))
    c1 = d.stream(early + "BT /F1 12 Tf 72 700 Td (one) Tj ET\n")
    c2 = d.stream(late + "BT /F1 12 Tf 72 700 Td (two) Tj ET\n/OC /H BDC BT /F1 12 Tf 72 600 Td (hidden) Tj ET EMC\n")
    return d.pages([c1, c2], resources=res, catalog_extra="/OCProperties << /OCGs [%d 0 R %d 0 R] /D << /OFF [%d 0 R] >> >>" % (on, off, off))


def nested_marked(depth):
    """<depth> nested BMC sections around one word, between two others (a few KB compressed)."""
    d = Doc()
    font = d.add(FONT)
    ops = "BT /F1 12 Tf 72 700 Td (before) Tj ET\n" + "/A BMC\n" * depth + "BT /F1 12 Tf 72 600 Td (inside) Tj ET\n" + "EMC\n" * depth + "BT /F1 12 Tf 72 500 Td (after) Tj ET\n"
    return d.pages([d.stream(ops, compress=True)], resources="/Font << /F1 %d 0 R >>" % font)


def filter_names(pages=2, draws=20000, names=50000):
    """An image XObject whose /Filter (and /ColorSpace) is one indirect array of <names>
    /FlateDecode names, drawn <draws> times a page: the array was fetched and the 50,000-filter
    chain built again on every Do (past 120 s for 10 pages)."""
    d = Doc()
    big = d.add("[%s]" % " ".join(["/FlateDecode"] * names))
    x = d.stream("\xff", "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace %d 0 R /Filter %d 0 R" % (big, big))
    content = d.stream("q 1 0 0 1 0 0 cm /X Do Q\n" * draws, compress=True)
    return d.pages([content] * pages, resources="/XObject << /X %d 0 R >>" % x)


def hex_chain(n):
    """A page whose content stream is ASCIIHex-encoded <n> times, with <n> filters."""
    d = Doc()
    font = d.add(FONT)
    data = b"BT /F1 12 Tf 72 700 Td (chained) Tj ET"
    for _ in range(n):
        data = data.hex().encode() + b">"
    content = d.stream(data, " ".join(["/Filter ["] + ["/ASCIIHexDecode"] * n + ["]"]))
    return d.pages([content], resources="/Font << /F1 %d 0 R >>" % font)


# --- measuring ------------------------------------------------------------------------------


def shared_program(fonts=6000, pages=30):
    """<fonts> TrueType font dictionaries sharing one FontFile2 that is 200 KB of empty stored
    deflate blocks (decodes to nothing): the program is read once, not once a font (was +3 s)."""
    d = Doc()
    bomb = b"\x78\x01" + b"\x00\x00\x00\xff\xff" * 40000 + b"\x01\x00\x00\xff\xff\x00\x00\x00\x01"
    prog = d.add(b"<< /Filter /FlateDecode /Length %d >>\nstream\n" % len(bomb) + bomb + b"\nendstream")
    per = fonts // pages
    contents, res = [], []
    for pg in range(pages):
        names = []
        for k in range(per):
            desc = d.add("<< /Type /FontDescriptor /FontName /Bomb%d /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 %d 0 R >>" % (k, prog))
            names.append("/T%d %d 0 R" % (pg * per + k, d.add("<< /Type /Font /Subtype /TrueType /BaseFont /Bomb%d /FirstChar 32 /LastChar 126 /FontDescriptor %d 0 R >>" % (k, desc))))
        contents.append(d.stream("".join("BT /T%d 6 Tf %d %d Td (x) Tj ET\n" % (pg * per + k, 30 + (k % 25) * 22, 760 - (k // 25) * 12) for k in range(per))))
        res.append("/Font << %s >>" % " ".join(names))
    return d.pages(contents, resources=res)


def font_compilation(pages=1200, fonts=4, size=14000):
    """An honest compilation: every page embeds its own <fonts> TrueType programs of <size>
    bytes (a table directory, then data): 67 MB of programs, past a 64 MB run total."""
    d = Doc()
    body = bytes((k * 131 + 7) % 251 for k in range(size - 28))
    sfnt = b"\x00\x01\x00\x00\x00\x01\x00\x10\x00\x00\x00\x00" + b"glyf" + b"\x00" * 12 + body
    contents, res = [], []
    for pg in range(pages):
        names = []
        for k in range(fonts):
            prog = d.add(b"<< /Length %d >>\nstream\n" % len(sfnt) + sfnt + b"\nendstream")
            desc = d.add("<< /Type /FontDescriptor /FontName /Face /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 %d 0 R >>" % prog)
            names.append("/T%d %d 0 R" % (k, d.add("<< /Type /Font /Subtype /TrueType /BaseFont /Face /FirstChar 32 /LastChar 126 /FontDescriptor %d 0 R >>" % desc)))
        contents.append(d.stream("".join("BT /T%d 10 Tf 72 %d Td (Revenue grew) Tj ET\n" % (k, 700 - 20 * k) for k in range(fonts))))
        res.append("/Font << %s >>" % " ".join(names))
    return d.pages(contents, resources=res)


def struct_tree(pages, entry_leaves=0, depth=1, decoys=0, objstm=0):
    """Tagged pages, each with its own parent-tree entry; the entries list <entry_leaves> leaves
    whose parent chains are <depth> deep (shared by every page), or, with <decoys>, the parent
    tree's root /Kids holds <decoys> nodes whose Limits lie below every key, then one node per
    page (a linear Kids scan reads every decoy on every page). With <objstm>, the elements and
    the entries sit in object streams of that many members (each entry stream parses to ~10 MB)."""
    d = Doc()
    first = d.n + 1
    root = d.reserve()
    docel = d.add("<< /Type /StructElem /S /Document /P %d 0 R >>" % root)
    leaves = []
    for i in range(max(entry_leaves, 1)):
        par = docel
        for _ in range(depth - 1):
            par = d.add("<< /S /Div /P %d 0 R >>" % par)
        leaves.append(d.add("<< /S /%s /P %d 0 R >>" % ("Formula" if i == 0 else "P", par)))
    if decoys:
        dec = [d.add("<< /Limits [-2 -1] /Nums [-2 null] >>") for _ in range(decoys)]
        nodes = [d.add("<< /Limits [%d %d] /Nums [%d [%d 0 R]] >>" % (i, i, i, leaves[0])) for i in range(pages)]
        tree = d.add("<< /Kids [%s] >>" % " ".join("%d 0 R" % k for k in dec + nodes))
    else:
        arr = "[%s]" % " ".join("%d 0 R" % e for e in leaves)
        entries = [d.add(arr) for _ in range(pages)]
        tree = d.add("<< /Nums [%s] >>" % " ".join("%d %d 0 R" % (i, e) for i, e in enumerate(entries)))
    d.add("<< /Type /StructTreeRoot /ParentTree %d 0 R >>" % tree, root)
    content = d.stream("BT /F1 12 Tf 72 700 Td (Quarterly growth beat the plan) Tj ET")
    font = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    if not objstm:
        return d.pages_tagged([content] * pages, font, root)
    packed = [k for k in range(first, tree) if k != root]
    ptree = d.reserve()
    kids = [d.add("<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /StructParents %d >>" % (ptree, content, font, i)) for i in range(pages)]
    d.add("<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), pages), ptree)
    cat = d.add("<< /Type /Catalog /Pages %d 0 R /StructTreeRoot %d 0 R /MarkInfo << /Marked true >> >>" % (ptree, root))
    return d.write_objstm(cat, [packed[i:i + objstm] for i in range(0, len(packed), objstm)])


def type3_inflate(fonts=2000):
    """<fonts> Type 3 fonts, each with 8 distinct tiny deflate glyph procedures that inflate to
    64 KB of spaces (no BI, no Do), all on one page (was 9.9 s against 0.83 s)."""
    d = Doc()
    names = []
    for f in range(fonts):
        procs = [d.stream(b"600 0 0 0 500 500 d1 %d " % (f * 8 + g) + b" " * 65536 + b" 0 0 500 500 re f", compress=True) for g in range(8)]
        names.append("/T%d %d 0 R" % (f, d.add("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << %s >> /Encoding << /Type /Encoding /Differences [97 %s] >> /FirstChar 97 /LastChar 104 /Widths [%s] /Resources << >> >>" % (" ".join("/g%d %d 0 R" % (g, procs[g]) for g in range(8)), " ".join("/g%d" % g for g in range(8)), " ".join(["600"] * 8)))))
    content = d.stream("".join("BT /T%d 6 Tf %d %d Td (abcdefgh) Tj ET\n" % (k, 20 + (k % 20) * 28, 780 - (k // 20) * 7) for k in range(fonts)))
    return d.pages([content], resources="/Font << %s >>" % " ".join(names))


def objstm_rounds(streams=9, members=300, leaves=2000, pages=1, pad=True, drain=False):
    """Structure elements in <streams> object streams of <members> elements (each padded to ~4 MB
    decoded with <pad>); every page's parent-tree entry lists <leaves> elements round-robin across
    the streams, so a small cache of parses would miss on every read. With <drain>, a second page
    whose objects (its dictionary, font, Table element) live in an object stream of their own
    follows: it must still be drawn (guarded parses never take drawing's member budget)."""
    d = Doc()
    cat, ptree, root = d.reserve(), d.reserve(), d.reserve()
    docel = d.add("<< /S /Document /P %d 0 R >>" % root)
    groups = []
    for g in range(streams):
        els = [d.add("<< /S /%s /P %d 0 R >>" % ("Formula" if g == 0 and j == 0 else "P", docel)) for j in range(members)]
        if pad:
            els.append(d.add("(" + "x" * (4 * 1024 * 1024 - 64 * members - 4096) + ")"))
        groups.append(els)
    rr = [groups[i % streams][(i // streams) % members] for i in range(streams * members)]
    entries = [d.add("[%s]" % " ".join("%d 0 R" % rr[(pg * leaves + i) % len(rr)] for i in range(leaves))) for pg in range(pages)]
    font = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    content = d.stream("BT /F1 12 Tf 72 700 Td (Quarterly growth beat the plan) Tj ET")
    kids = [d.add("<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R /StructParents %d >>" % (ptree, font, content, i)) for i in range(pages)]
    nums = " ".join("%d %d 0 R" % (i, e) for i, e in enumerate(entries))
    if drain:
        tbl = d.add("<< /S /Table /P %d 0 R >>" % docel)
        tr = d.add("<< /S /TR /P %d 0 R >>" % tbl)
        td = d.add("<< /S /TD /P %d 0 R >>" % tr)
        e2 = d.add("[%d 0 R]" % td)
        font2 = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        c2 = d.stream("BT /F1 12 Tf 72 720 Td (Region) Tj 200 0 Td (Revenue) Tj ET BT /F1 12 Tf 72 700 Td (North) Tj 200 0 Td (120) Tj ET")
        p2 = d.add("<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 %d 0 R >> >> /Contents %d 0 R /StructParents %d >>" % (ptree, font2, c2, pages))
        kids.append(p2)
        nums += " %d %d 0 R" % (pages, e2)
        groups.append([tbl, tr, td, e2, font2, p2])
    tree = d.add("<< /Nums [%s] >>" % nums)
    d.add("<< /Type /StructTreeRoot /ParentTree %d 0 R /K [%d 0 R] >>" % (tree, docel), root)
    d.add("<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), len(kids)), ptree)
    d.add("<< /Type /Catalog /Pages %d 0 R /StructTreeRoot %d 0 R /MarkInfo << /Marked true >> >>" % (ptree, root), cat)
    return d.write_objstm(cat, groups)


def font_objects(kind, size=4000000, pages=30):
    """Each page draws one font whose class read would reach an object stream: with <kind>
    "charproc" a Type 3 font's procedure is a non-stream member of its own object stream; "xobj"
    its /Resources /XObject is; "ttf" a TrueType font's /FontFile2 is; "length" its procedure is
    a stream whose /Length is. Beside that member each object stream holds a <size>-byte array of
    empty names (it parses to about <size> objects). The class reads must not parse any of them
    (council #51 final-5: 30 pages ran out of a 4 GB address space)."""
    d = Doc()
    cat, ptree = d.reserve(), d.reserve()
    helv = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    bomb = "[" + "/" * (size - 2) + "]"
    groups, kids = [], []
    for i in range(pages):
        x = d.add("<< /Note (quarterly) >>")
        if kind == "length":
            data = b"500 0 d0 0 0 m 400 0 l 400 600 l h f"
            x = d.add("%d" % len(data))
            proc = d.add(b"<< /Length %d 0 R >>\nstream\n" % x + data + b"\nendstream")
        groups.append([x, d.add(bomb)])
        if kind == "ttf":
            fd = d.add("<< /Type /FontDescriptor /FontName /GrowthSans%d /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 %d 0 R >>" % (i, x))
            font = d.add("<< /Type /Font /Subtype /TrueType /BaseFont /GrowthSans%d /FirstChar 97 /LastChar 98 /Widths [500 500] /FontDescriptor %d 0 R /Encoding /WinAnsiEncoding >>" % (i, fd))
        else:
            if kind == "charproc":
                procs, res = "/a %d 0 R /b %d 0 R" % (x, d.stream("500 0 d0 0 0 m 400 0 l 400 600 l h f")), "<< >>"
            elif kind == "xobj":
                do = d.stream("500 0 d0 /Im0 Do")
                procs, res = "/a %d 0 R /b %d 0 R" % (do, do), "<< /XObject %d 0 R >>" % x
            else:
                procs, res = "/a %d 0 R /b %d 0 R" % (proc, proc), "<< >>"
            font = d.add("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << %s >> /Encoding << /Type /Encoding /Differences [97 /a /b] >> /FirstChar 97 /LastChar 98 /Widths [500 500] /Resources %s >>" % (procs, res))
        content = d.stream("BT /H 11 Tf 72 740 Td (Revenue beat the plan in every region.) Tj ET BT /T 10 Tf 72 700 Td (ab) Tj ET")
        kids.append(d.add("<< /Type /Page /Parent %d 0 R /MediaBox [0 0 612 792] /Resources << /Font << /H %d 0 R /T %d 0 R >> >> /Contents %d 0 R >>" % (ptree, helv, font, content)))
    d.add("<< /Type /Pages /Kids [%s] /Count %d >>" % (" ".join("%d 0 R" % k for k in kids), pages), ptree)
    d.add("<< /Type /Catalog /Pages %d 0 R >>" % ptree, cat)
    return d.write_objstm(cat, groups)


def fail_open(case, n):
    """One 1200 x 1600 page whose mathtables signal sits past a list cap (council #51 final-7):
    "words": <n> single-glyph CMMI10 words in staggered rows (never stacked), then a CMMI fraction
    a/b with its bar at the bottom (past 4,096 math words its words are not looked at); "imgs":
    <n> table-ish images, then one formula strip beside prose (past the text pass's 2,000
    images it is not seen). Either way the page must say analysis-truncated."""
    d = Doc()
    fh = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    fm = d.add("<< /Type /Font /Subtype /Type1 /BaseFont /CMMI10 >>")
    data = zlib.compress(bytes(200 * 20))
    strip = d.add(b"<< /Type /XObject /Subtype /Image /Width 200 /Height 20 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode /Length %d >>\nstream\n" % len(data) + data + b"\nendstream")
    prose = ["BT /H 10 Tf 40 %d Td (Revenue grew in every region this quarter and the team beat the plan again.) Tj ET" % y for y in range(60, 300, 14)]
    ops = []
    if case == "words":
        for i in range(n):
            r, c = divmod(i, 58)
            ops.append("BT /M 8 Tf %.2f %.2f Td (x) Tj ET" % (20 + c * 20 + (r * 3.1) % 20, 1600 - 20 - r * 14))
        ops += prose
        ops.append("BT /M 8 Tf 600 110 Td (a) Tj ET 598 106 8 0.4 re f BT /M 8 Tf 600 99 Td (b) Tj ET")
    else:
        for i in range(n):
            r, c = divmod(i, 40)
            ops.append("q 20 0 0 20 %.2f %.2f cm /S Do Q" % (20 + c * 29, 1600 - 40 - r * 22 % 1200))
        ops += prose
        ops.append("q 150 0 0 15 600 170 cm /S Do Q")
    content = d.stream("\n".join(ops), compress=True)
    return d.pages([content], resources="/Font << /H %d 0 R /M %d 0 R >> /XObject << /S %d 0 R >>" % (fh, fm, strip), media="0 0 1200 1600")


def cpu_run(cmd, pass_fds=(), timeout=300):
    """(exit code, stdout, CPU seconds of the child)."""
    r0 = resource.getrusage(resource.RUSAGE_CHILDREN)
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, pass_fds=pass_fds, timeout=timeout)
    r1 = resource.getrusage(resource.RUSAGE_CHILDREN)
    return p.returncode, p.stdout, (r1.ru_utime - r0.ru_utime) + (r1.ru_stime - r0.ru_stime)


def plain_cpu(*args):
    """Plain pdftotext on ARGS: (exit code or None after 60 s wall, stdout, CPU seconds). The
    bounds below are on CPU, not wall time: they guard against superlinear work, which a busy
    host's scheduling would otherwise hide or fake."""
    try:
        return cpu_run([os.path.join(BIN, "pdftotext"), "-q"] + list(args), timeout=60)
    except subprocess.TimeoutExpired:
        return None, b"(timed out)", 60.0


def pdftotext_facts(path, *extra):
    """pdftotext with the facts at level full on a descriptor: (exit code, facts, CPU s)."""
    out = os.path.join(os.path.dirname(path), "facts.jsonl")
    fd = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        rc, _, cpu = cpu_run([os.path.join(BIN, "pdftotext"), "-q", "-bbox-layout", "-page-facts-fd", str(fd), "-page-facts-level", "full"] + list(extra) + [path, os.devnull], pass_fds=(fd,))
    finally:
        os.close(fd)
    with open(out, "rb") as f:
        return rc, f.read(), cpu


def bounded(label, path, slack=3.0, factor=3.0):
    """Checks facts CPU against the plain pass: at most base + slack and factor x base (plus
    0.5 s for start-up noise on a fast base). Returns the pdfpagefacts lines."""
    _, _, base = cpu_run([os.path.join(BIN, "pdftotext"), "-q", "-bbox-layout", path, os.devnull])
    rc1, facts1, cpu1 = pdftotext_facts(path)
    rc2, facts2, cpu2 = cpu_run([os.path.join(BIN, "pdfpagefacts"), "-level", "full", "-timeout", "0", path])
    limit = min(base + slack, factor * base + 0.5)
    t.check(rc1 == 0 and rc2 == 0, "%s: both runs exit 0" % label, repr((rc1, rc2)))
    t.check(cpu1 <= limit and cpu2 <= limit, "%s: facts CPU within base + %.0f s and %.0fx base" % (label, slack, factor), "base %.2f s, pdftotext+facts %.2f s, pdfpagefacts %.2f s, limit %.2f s" % (base, cpu1, cpu2, limit))
    t.check(facts1 == facts2, "%s: pdftotext -page-facts-fd and pdfpagefacts agree" % label)
    print("  %s: base %.2f s, pdftotext+facts %.2f s, pdfpagefacts %.2f s" % (label, base, cpu1, cpu2))
    return [json.loads(l) for l in facts2.decode("ascii").splitlines()]


# a peak RSS survives exec, so pdfpagefacts is started from a small launcher, not from this
# process (which holds the generated documents): it prints "<exit code> <peak RSS KB>"
RSS_LAUNCHER = """import os, subprocess, sys
p = subprocess.Popen(sys.argv[1:], stdout=sys.stdout, stderr=subprocess.DEVNULL)
_, status, ru = os.wait4(p.pid, 0)
sys.stderr.write("%d %d" % (os.waitstatus_to_exitcode(status), ru.ru_maxrss))
"""


def max_rss(*args):
    """pdfpagefacts ARGS: (exit code, page lines, peak RSS in MB of that run alone)."""
    with tempfile.TemporaryFile() as out:
        r = subprocess.run([sys.executable, "-I", "-c", RSS_LAUNCHER, os.path.join(BIN, "pdfpagefacts")] + list(args), stdout=out, stderr=subprocess.PIPE, timeout=300)
        out.seek(0)
        lines = [json.loads(l) for l in out.read().decode("ascii").splitlines()]
    rc, kb = (int(v) for v in r.stderr.split()[-2:])
    return rc, [l for l in lines if l["type"] == "page"], kb / 1024


def page(ls, n):
    return next(l for l in ls if l["type"] == "page" and l["page"] == n)


with t.TempDir() as d:
    # 1. image dictionaries are read once per image XObject, and a large indirect colour space
    #    is parsed once per document (was 3.5 s against 0.02 s for 1000 draws)
    ls = bounded("1000 draws of an image with a 600 KB indirect /Indexed space", d.write("cs.pdf", image_shared_space()))
    im = page(ls, 1)["images"]
    t.check(im["imageCount"] == 1000 and im["items"] and all(i["colorSpace"] == "indexed" for i in im["items"]), "shared indirect colour space: every draw counted, indexed", repr({k: im[k] for k in ("imageCount", "items")})[:300])
    ls = bounded("1000 draws of an ICC image whose /N is a 600 KB object", d.write("icc.pdf", image_shared_space(icc=True)))
    t.check(page(ls, 1)["images"]["imageCount"] == 1000, "ICC /N by reference: every draw counted")
    ls = bounded("1000 distinct images sharing a 600 KB colour space", d.write("cs-distinct.pdf", image_shared_space(distinct=1000)))
    t.check(page(ls, 1)["images"]["imageCount"] == 1000, "distinct images sharing a colour space: every draw counted")

    # 2. optional-content expressions with shared indirect levels: linear, not 2^depth (depth 22
    #    took 17 s), in the facts paths and in poppler's own form drawing
    for form in (False, True):
        kind = "form" if form else "image"
        path = d.write("ocmd-%s.pdf" % kind, ocmd_chain(depth=22, form=form))
        ls = bounded("/OC /VE of 22 shared levels on an %s" % kind, path, factor=3.0)
        _, _, secs = plain_cpu(path, os.devnull)
        t.check(secs < 3, "/OC /VE of 22 shared levels on an %s: plain pdftotext is fast" % kind, "%.2f CPU-s" % secs)
        if not form:
            t.check(page(ls, 1)["images"]["imageCount"] == 1, "deep /VE of shown groups: the image is visible")
    ls = bounded("/OC /VE /And of 12000 operands", d.write("ocmd-wide.pdf", ocmd_wide()))
    p1 = page(ls, 1)
    t.check(p1["images"]["imageCount"] == 1 and "limit-hit" in p1["parseWarnings"], "/VE past the operand budget: visible, limit-hit", repr((p1["images"]["imageCount"], p1["parseWarnings"])))

    # 3. error-dense content: errors are classified from their format strings, never formatted
    #    for facts (was 11x the pass)
    #    (15 draws a page: the 4 pages stay within the run's decoded content budget, 64 MiB + 1 MiB
    #    a page)
    path = d.write("errors.pdf", error_dense(draws=15))
    ls = bounded("4 pages of 15 draws of 1 MB of unknown operators", path)
    t.check(all("bad-content-stream" in page(ls, n)["parseWarnings"] and "syntax-error" in page(ls, n)["parseWarnings"] for n in range(1, 5)), "error-dense pages: bad-content-stream and syntax-error", repr(page(ls, 1)["parseWarnings"]))
    # pdftotext prints poppler's messages exactly as without facts
    small = d.write("errors-small.pdf", t.simple_page_pdf(b"l\nl\n/Q0 Do\nBT /F1 12 Tf 72 700 Td (x) Tj ET\n\x80\x80 foo\n"))
    plain = subprocess.run([os.path.join(BIN, "pdftotext"), "-bbox-layout", small, os.devnull], capture_output=True).stderr
    r, w = os.pipe()
    withf = subprocess.run([os.path.join(BIN, "pdftotext"), "-bbox-layout", "-page-facts-fd", str(w), small, os.devnull], capture_output=True, pass_fds=(w,)).stderr
    os.close(w)
    os.close(r)
    t.check(plain and plain == withf, "pdftotext with facts: stderr unchanged", repr((plain[:200], withf[:200])))
    quiet = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", "-bbox-layout", small, os.devnull], capture_output=True).stderr
    t.check(quiet == b"", "pdftotext -q: no messages")

    # mathtables font classes come from names only (council #51 final-6): programs and glyph
    # procedures are never read, so none of these costs anything or leaves a class unknown
    for label, name, pdf in (
        ("6,000 font dictionaries sharing one 200 KB empty-deflate program", "shared-program.pdf", shared_program),
        ("1,200 pages, each embedding 4 programs of its own (67 MB)", "compilation.pdf", font_compilation),
        ("2,000 Type 3 fonts whose 8 procedures each inflate to 64 KB", "t3inflate.pdf", type3_inflate),
    ):
        ls = bounded(label, d.write(name, pdf()))
        pgs = [l for l in ls if l["type"] == "page"]
        t.check(not any(p["mathBits"] >> 12 & 1 for p in pgs), "%s: classed by name, nothing truncated" % label, repr(sum(p["mathBits"] >> 12 & 1 for p in pgs)))

    # mathtables never reads the structure tree (council #51 final-4): documents whose parent
    # trees reach deep chains, many large object streams or decoy nodes cost the full level what
    # they cost the basic level (a structure walk held 1 GB at 20,000 pages, or ran out of
    # address space on honest tagged documents of 5,000 pages)
    for label, name, pdf in (
        ("4,000 pages whose entries in object streams list 1,024 leaves of 64-deep chains", "chain-objstm.pdf", lambda: struct_tree(4000, entry_leaves=1024, depth=64, objstm=200)),
        ("2,000 pages behind 60,000 decoy parent-tree nodes", "decoys.pdf", lambda: struct_tree(2000, decoys=60000)),
        ("2,000 pages reading 2,000 leaves round-robin over 9 object streams of 4 MB", "rr9p.pdf", lambda: objstm_rounds(pages=2000)),
        ("page 1 reading 18,000 leaves of 9 object streams of 2,000 members, then page 2", "drain.pdf", lambda: objstm_rounds(members=2000, leaves=18000, pad=False, drain=True)),
    ):
        path = d.write(name, pdf())
        ls = bounded(label, path)
        pgs = [l for l in ls if l["type"] == "page"]
        t.check(all(set(p["structure"]) == {"actualText", "actualTextTexLike", "truncated"} and not p["mathBits"] >> 12 & 1 for p in pgs), "%s: no structure read, nothing truncated" % label, repr(pgs[-1]["structure"]))
        rc_b, pg_b, rss_b = max_rss("-level", "basic", path)
        rc_f, pg_f, rss_f = max_rss("-level", "full", path)
        t.check(rc_b == rc_f == 0 and len(pg_f) == len(pg_b) == len(pgs), "%s: every page's line written" % label, repr((rc_b, rc_f, len(pg_b), len(pg_f))))
        t.check(rss_f <= 1.2 * rss_b + 16, "%s: peak RSS at most 1.2x the basic level + 16 MB" % label, "basic %.0f MB, full %.0f MB" % (rss_b, rss_f))
        print("  %s: basic %.0f MB, full %.0f MB" % (label, rss_b, rss_f))
    p2 = page(ls, 2)
    t.check("error" not in p2 and p2["text"]["wordCount"] == 4, "a page whose objects sit in their own object stream is drawn", repr(p2.get("error") or p2["text"]))

    # a list cap that drops input a mathtables bit reads makes the page analysis-truncated
    # (council #51 final-7): fail closed, never a silent "no stacked math" or "no strips"
    for case, small, big in (("words", 100, 4500), ("imgs", 10, 2000)):
        ok = [l for l in json.loads("[" + ",".join(cpu_run([os.path.join(BIN, "pdfpagefacts"), "-include", "mathtables", d.write("fo-%s-%d.pdf" % (case, small), fail_open(case, small))])[1].decode().splitlines()) + "]") if l["type"] == "page"][0]
        cut = [l for l in json.loads("[" + ",".join(cpu_run([os.path.join(BIN, "pdfpagefacts"), "-include", "mathtables", d.write("fo-%s-%d.pdf" % (case, big), fail_open(case, big))])[1].decode().splitlines()) + "]") if l["type"] == "page"][0]
        bit = 1 if case == "words" else 5  # stacked-math, raster-strips
        t.check(ok["mathBits"] >> bit & 1 and not ok["mathBits"] >> 12 & 1, "%s below the cap: the signal is seen, nothing truncated" % case, repr(ok["mathBits"]))
        t.check(cut["mathBits"] >> 12 & 1 and cut["tableBits"] >> 9 & 1, "%s past the cap: analysis-truncated" % case, repr(cut["mathBits"]))

    # font classes fetch nothing (council #51 final-5/6): a procedure, program or /XObject
    # dictionary in an object stream (or a procedure whose /Length is) is never reached by
    # mathtables, so full costs what basic costs, and pdftotext with full facts still writes its
    # XHTML under a 4 GiB address-space limit
    def limited_as():
        resource.setrlimit(resource.RLIMIT_AS, (4 << 30, 4 << 30))
    # (a TrueType program is fetched by drawing's font loading too, which parses each of these
    # streams as master does: 6 pages of 1 MB arrays keep that within the address space)
    for kind, size, pages in (("charproc", 4000000, 30), ("xobj", 4000000, 30), ("ttf", 1000000, 6), ("length", 4000000, 30)):
        path = d.write("fontobj-%s.pdf" % kind, font_objects(kind, size, pages))
        rc_b, pg_b, rss_b = max_rss("-level", "basic", path)
        rc_f, pg_f, rss_f = max_rss("-level", "full", path)
        t.check(rc_b == rc_f == 0 and len(pg_f) == len(pg_b) == pages, "font objects in object streams (%s): every page's line written" % kind, repr((rc_b, rc_f, len(pg_b), len(pg_f))))
        t.check(rss_f <= 1.2 * rss_b + 16, "font objects in object streams (%s): peak RSS at most 1.2x the basic level + 16 MB" % kind, "basic %.0f MB, full %.0f MB" % (rss_b, rss_f))
        t.check(not any(p["mathBits"] >> 12 & 1 for p in pg_f), "font objects in object streams (%s): classed without a read, nothing truncated" % kind, repr(pg_f[0]["mathFlags"]))
        print("  font objects in object streams (%s): basic %.0f MB, full %.0f MB" % (kind, rss_b, rss_f))
        out = os.path.join(os.path.dirname(path), "fontobj.jsonl")
        fd = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            r = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", "-bbox-layout", "-page-facts-fd", str(fd), "-page-facts-level", "full", path, "-"], capture_output=True, pass_fds=(fd,), preexec_fn=limited_as, timeout=300)
        finally:
            os.close(fd)
        plain = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", "-bbox-layout", path, "-"], capture_output=True, timeout=300)
        t.check(r.returncode == 0 and r.stdout == plain.stdout, "font objects in object streams (%s): pdftotext with full facts under 4 GiB writes the XHTML it writes without them" % kind, repr(r.returncode))

    # 4. the figure-cluster merge is near-linear per page (was 10x the pass on 10,000 slim pages)
    ls = bounded("2000 pages of 256 drawing cells", d.write("slim.pdf", slim_graphics()))
    v = page(ls, 1)["vectors"]
    t.check(v["figureClusters"] == 129 and not v["limitHit"], "chained cells merge into one figure, isolated dots stay apart", repr((v["figureClusters"], v["limitHit"])))

    # 5. the rule-grid score is a sweep, not every row against every column (was 13x the pass)
    ls = ls_grid = bounded("500 pages of a 512 x 512 rule grid", d.write("grid.pdf", rule_grid()))
    v = page(ls, 1)["vectors"]
    t.check(v["ruleGridScore"] == 1 and v["hRules"] == 512 and v["vRules"] == 512, "a full rule grid scores 1", repr((v["ruleGridScore"], v["hRules"], v["vRules"])))
    ls = [json.loads(l) for l in cpu_run([os.path.join(BIN, "pdfpagefacts"), "-include", "vectors", d.write("grid-small.pdf", rule_grid(pages=1, n=3))])[1].decode().splitlines()]
    t.check(page(ls, 1)["vectors"]["ruleGridScore"] == 1, "3 x 3 crossing rules score 1", repr(page(ls, 1)["vectors"]))


    # 9. optional content: an OCMD named by many BDC /OC (or XObject /OC) entries is evaluated
    #    once, not once per section (4000 BDCs over a 9,990-operand /VE took 19 s, 20,000 over a
    #    9,990-entry /OCGs 51 s); a direct OCMD, which is not cached, is charged to a per-page
    #    operand budget, past which sections count as visible with limit-hit. Plain pdftotext too.
    for kind, sections in (("ve", 8000), ("ocgs", 5000), ("direct", 60000), ("xobject", 5000)):
        path = d.write("oc-%s.pdf" % kind, oc_marked(kind, sections))
        _, text, secs = plain_cpu(path, "-")
        text = text.decode()
        t.check(secs < 3, "%d sections over one %s OCMD: plain pdftotext within 3 CPU-s" % (sections, kind), "%.2f CPU-s" % secs)
        print("  oc %s x %d: pdftotext %.2f CPU-s" % (kind, sections, secs))
        if secs >= 3:
            continue
        ls = bounded("%d sections over one %s OCMD" % (sections, kind), path)
        warn = page(ls, 1)["parseWarnings"]
        if kind == "direct":
            t.check("shown" in text and "hidden" in text and "limit-hit" in warn, "direct OCMD past the page budget: visible, limit-hit", repr((text[:80], warn)))
        else:
            t.check("shown" in text and "hidden" not in text and "limit-hit" not in warn, "%s OCMD over an OFF group: hidden, no limit-hit" % kind, repr((text[:80], warn)))

    # 11. optional content: a page's visibility answers and limit-hit do not depend on what ran
    #     before it in the process. A cached OCMD is charged to the page's budget as if evaluated
    #     (22 sections over 9,991-operand OCMDs showed page 2's hidden layer cold but not after
    #     page 1), and /VE sub-expressions are not kept across evaluations.
    for kind, spent in (("spent", True), ("under", False), ("shared", True)):
        path = d.write("oc-history-%s.pdf" % kind, oc_history(kind))
        whole = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", path, "-"], capture_output=True, timeout=60).stdout.decode().split("\f")
        alone = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", "-f", "2", "-l", "2", path, "-"], capture_output=True, timeout=60).stdout.decode().split("\f")
        t.check(len(whole) > 2 and whole[1] == alone[0], "%s: pdftotext page 2 alone equals page 2 of the whole document" % kind, repr((whole[1:2], alone[:1])))
        facts = [[json.loads(l) for l in cpu_run([os.path.join(BIN, "pdfpagefacts"), "-level", "full", "-timeout", "0"] + extra + [path])[1].decode("ascii").splitlines()] for extra in ([], ["-f", "2", "-l", "2"])]
        p2 = [page(ls, 2) for ls in facts]
        t.check(p2[0] == p2[1], "%s: pdfpagefacts page 2 alone equals page 2 of the whole document" % kind, repr(p2)[:600])
        shown = "hidden" in alone[0] and "limit-hit" in p2[1]["parseWarnings"]
        hidden = "hidden" not in alone[0] and "limit-hit" not in p2[1]["parseWarnings"]
        t.check(shown if spent else hidden, "%s: page 2's last section %s" % (kind, "visible, limit-hit" if spent else "hidden, no limit-hit"), repr((alone[0][:80], p2[1]["parseWarnings"])))

    # 10. marked content: visibility is O(1) per BMC/BDC/EMC, not a walk of the stack (200,000
    #     nested BMC in 2.8 KB took 91 s), and nesting past 4096 is not tracked, with limit-hit
    path = d.write("nested-mc.pdf", nested_marked(100000))
    _, text, secs = plain_cpu(path, "-")
    text = text.decode()
    t.check(secs < 3 and text.split() == ["before", "inside", "after"], "100,000 nested BMC: plain pdftotext within 3 CPU-s, all text", "%.2f CPU-s %r" % (secs, text[:80]))
    print("  100,000 nested BMC: pdftotext %.2f CPU-s" % secs)
    if secs < 3:
        ls = bounded("100,000 nested BMC", path)
        t.check("limit-hit" in page(ls, 1)["parseWarnings"], "nesting past the cap: limit-hit", repr(page(ls, 1)["parseWarnings"]))
    ls = bounded("4,000 nested BMC", d.write("nested-mc-ok.pdf", nested_marked(4000)))
    t.check("limit-hit" not in page(ls, 1)["parseWarnings"], "nesting within the cap: no limit-hit", repr(page(ls, 1)["parseWarnings"]))


    # 11. stream filters: a /Filter array (or /DecodeParms) given by reference is fetched once
    #     per document, not per stream, and a chain of more than 16 filters is refused (an
    #     image whose /Filter names a 50,000-entry array, drawn 20,000 times a page, ran past
    #     120 s in plain pdftotext -bbox-layout)
    path = d.write("filter-names.pdf", filter_names())
    rc, _, secs = plain_cpu("-bbox-layout", path, os.devnull)
    t.check(rc == 0 and secs < 3, "40,000 Do of an image with a 50,000-name /Filter by reference: plain pdftotext within 3 CPU-s", "%.2f CPU-s, rc %r" % (secs, rc))
    print("  50,000-name /Filter x 40,000 Do: pdftotext %.2f CPU-s" % secs)
    if secs < 3:
        ls = bounded("50,000-name /Filter x 40,000 Do", path)
        t.check("limit-hit" in page(ls, 1)["parseWarnings"], "a refused filter chain: limit-hit", repr(page(ls, 1)["parseWarnings"]))
    for n, shown in ((16, True), (17, False)):
        text = subprocess.run([os.path.join(BIN, "pdftotext"), "-q", d.write("hex%d.pdf" % n, hex_chain(n)), "-"], capture_output=True, timeout=60).stdout.decode()
        t.check(("chained" in text) == shown, "%d ASCIIHex filters: %s" % (n, "decoded" if shown else "refused"), repr(text[:60]))

    # 9. ruled grids (issue 40): the grid search takes at most 4,096 rules a direction and a
    #    fixed number of group visits a page, however the rules are laid out
    v = page(ls_grid, 1)["vectors"]
    t.check(len(v["grids"]) == 1 and v["grids"][0]["rows"] == 255 and v["grids"][0]["columns"] == 256, "a 512 x 512 rule grid: one grid", repr(v["grids"])[:300])
    ls = bounded("50 pages of 3,960 short rules that never share a group", d.write("spread.pdf", rule_spread()))
    v = page(ls, 1)["vectors"]
    t.check(v["gridsTruncated"] and v["grids"] == [], "rules spread past the page: the grid search stops at its cap", repr((v["hRules"], v["gridsTruncated"], v["grids"][:2])))

    t.check(all("hRules" in g for g in page(ls_grid, 1)["vectors"]["grids"]), "a 512 x 512 rule grid: thin-rule counts within the visit cap", repr(page(ls_grid, 1)["vectors"]["grids"])[:300])
    # issue 43: the thin-rule union-find visits at most 2^20 rule pairs a page
    ls = bounded("20 pages of 2,400 x 2,400 crossing thin rules", d.write("mesh.pdf", thin_rule_mesh()))
    v = page(ls, 1)["vectors"]
    t.check(v["gridsTruncated"] and v["grids"] and not any("hRules" in g for g in v["grids"]) and "unlistedRuledGrids" not in v, "a 2,400 x 2,400 thin-rule mesh: the visit cap, no rule counts, gridsTruncated", repr((v["gridsTruncated"], v["grids"][:1])))
    # the run's rule budget (200,000): the XHTML leaves later rules out, so a reader of it sees
    # none of a later page's table; the facts must not count it either
    budget = d.write("budget.pdf", rule_budget())
    ls = bounded("11 pages of 19,000 rules, then a ruled table", budget)
    v = page(ls, 12)["vectors"]
    t.check(v["gridsTruncated"] and v["grids"] and not any("hRules" in g for g in v["grids"]), "a table past the run's rule budget: no rule counts, gridsTruncated", repr((v["gridsTruncated"], v["grids"][:1])))

    # 10. words inside images (issue 40): words x listed images, both bounded per page
    ls = bounded("20 pages of 32 images under 60,000 words", d.write("words-images.pdf", words_over_images()))
    items = page(ls, 1)["images"]["items"]
    t.check(len(items) == 32 and sum(i["visibleWordsInside"] for i in items) > 0, "words over images: counted per listed image", repr([i["visibleWordsInside"] for i in items])[:200])
    t.check(sum(i["visibleWordsCentredInside"] for i in items) >= sum(i["visibleWordsInside"] for i in items), "words over images: centred counts at least the whole-box ones", repr([i["visibleWordsCentredInside"] for i in items])[:200])

    # 8. pdftotext -timeout: exit code 6, whole facts lines, no run line
    slow = d.write("slow.pdf", save_restore_dense())
    start = time.monotonic()
    rc, facts, _ = pdftotext_facts(slow, "-timeout", "1")
    secs = time.monotonic() - start
    fl = facts.decode("ascii").splitlines()
    t.check(rc == 6 and secs < 6, "-timeout 1: exit 6 within seconds", repr((rc, secs)))
    t.check(facts.endswith(b"\n") and all(json.loads(l)["type"] != "run" for l in fl) and json.loads(fl[0])["type"] == "doc", "-timeout: whole facts lines, no run line", repr(fl[-1:]))
    rc, _, _ = pdftotext_facts(slow, "-timeout", "0", "-timeout-per-page", "1", "-timeout-max", "1")
    t.check(rc == 6, "-timeout-max caps the per-page limit", repr(rc))
    rc, _, _ = pdftotext_facts(d.write("cs2.pdf", image_shared_space(draws=10)), "-timeout", "1", "-timeout-per-page", "1")
    t.check(rc == 0, "a fast run under -timeout: exit 0", repr(rc))
    for bad in (["-timeout", "-1"], ["-timeout", "1.5"], ["-timeout-per-page", "x"], ["-timeout", "86401"]):
        p = subprocess.run([os.path.join(BIN, "pdftotext"), "-q"] + bad + [slow, os.devnull], capture_output=True)
        t.check(p.returncode == 99, "pdftotext %s: usage error" % " ".join(bad), repr(p.returncode))

    # 6, 7. confinement: what confine() must deny (pdfpagefacts and pdfregions apply it)
    if args.probe:
        pd = os.path.join(d.path, "probe")
        os.mkdir(pd)
        with open(os.path.join(pd, "f"), "w") as f:
            f.write("data")
        out = subprocess.run([args.probe, pd], capture_output=True, timeout=60).stdout.decode()
        res = dict(l.split("=", 1) for l in out.splitlines() if "=" in l and not l.startswith("landlock="))
        head = out.splitlines()[0] if out else ""
        if "seccomp=1" in head:
            allowed = {"kill-self", "write-open-fd", "read", "prlimit-self", "setpriority-self", "ioctl-fionread", "ioctl-fioclex", "thread"}
            t.check(all(res.get(k) == "allowed" for k in allowed), "confined: this process, open descriptors, reads, threads and allow-listed ioctls still work", out)
            t.check(res.get("clone3", "errno-38") == "errno-38", "confined: clone3 is unavailable (ENOSYS)", repr(res.get("clone3")))
            bad = {k: v for k, v in res.items() if k not in allowed and k != "clone3" and v != "denied"}
            t.check(not bad and len(res) > 50, "confined: modes, owners, times, sizes, xattrs, names, signals and limits/priority/scheduling of others, other ioctls, locks, sessions, namespaces, keyrings, new processes, IPC and memfds denied", repr(bad))
            with open(os.path.join(pd, "f"), "rb") as f:
                t.check(f.read() == b"xata", "confined: the file kept its size (only the open descriptor wrote)")
            t.check(sorted(os.listdir(pd)) == ["f"], "confined: nothing created or renamed", repr(os.listdir(pd)))
        else:
            print("SKIP: kernel without seccomp; confinement probe not checked (%s)" % head)

t.finish()
