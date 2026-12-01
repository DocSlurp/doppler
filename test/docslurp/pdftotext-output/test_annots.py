"""-annots writes a page's links (http, https and mailto URIs only) and filled form fields as
<link> and <field> records, marks the words a recorded field's appearance draws with
widget="1", and bounds everything it reads. Without -annots the output has none of it.
Page facts gain filledFields (basic level, absent when zero)."""

import json
import os
import re
import sys
import xml.etree.ElementTree as ET

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pto_common import t  # noqa: E402

utils = t.Utils.from_args()

CONTENT = (
    b"BT /F1 12 Tf 72 695 Td (Full name:) Tj ET "
    b"BT /F1 12 Tf 95 643 Td (I agree to the terms) Tj ET "
    b"BT /F1 12 Tf 95 613 Td (Subscribe to newsletter) Tj ET "
    b"BT /F1 12 Tf 95 583 Td (Monthly mail digest) Tj ET "
    b"BT /F1 12 Tf 72 563 Td (See example.org for details) Tj ET "
)


def widget(body):
    return "<< /Type /Annot /Subtype /Widget /F 4 /P 3 0 R " + body + " >>"


def link(rect, action):
    return "<< /Type /Annot /Subtype /Link /Rect [%s] /Border [0 0 0] %s >>" % (rect, action)


# objects 6.. (1 Catalog, 2 Pages, 3 Page, 4 Helvetica, 5 contents)
ANNOTS = [
    widget("/FT /Tx /T (name) /V (Ada Lovelace) /Rect [150 690 400 710] /DA (/Helv 12 Tf 0 g)"),  # 6
    widget("/FT /Btn /T (agree) /V /Yes /AS /Yes /Rect [72 638 86 652]"),  # 7
    widget("/FT /Btn /T (news) /V /Off /AS /Off /Rect [72 608 86 622]"),  # 8
    widget("/FT /Btn /T (digest) /AS /On /Rect [72 578 86 592] /AP << /N << /On 18 0 R /Off 18 0 R >> >>"),  # 9
    link("72 558 230 573", "/A << /S /URI /URI (https://example.org/a b\"q) >>"),  # 10
    link("72 540 230 555", "/A << /S /URI /URI (javascript:alert\\(1\\)) >>"),  # 11
    link("72 520 230 535", "/A << /S /URI /URI (file:///etc/passwd) >>"),  # 12
    link("72 500 230 515", "/A << /S /URI /URI (MAILTO:someone@example.org) >>"),  # 13
    link("72 480 230 495", "/Dest [3 0 R /XYZ 0 792 0]"),  # 14
    widget("/FT /Tx /Ff 8192 /T (pw) /V (hunter2) /Rect [150 440 400 460] /DA (/Helv 12 Tf 0 g)"),  # 15 password
    widget("/FT /Tx /F 6 /T (hidden) /V (invisible value) /Rect [150 420 400 438] /DA (/Helv 12 Tf 0 g)"),  # 16 hidden
    widget("/Parent 19 0 R /Rect [150 400 400 418] /DA (/Helv 12 Tf 0 g)"),  # 17 inherits /FT /V
    "<< /Type /XObject /Subtype /Form /BBox [0 0 14 14] /Length 0 >>\nstream\n\nendstream",  # 18
    "<< /FT /Ch /T (colours) /V [(Red) (Blue)] /Kids [17 0 R] >>",  # 19
    widget("/FT /Tx /T (lines) /V (one\\ntwo\\r\\nthree \\(x\\) <b>&amp;) /Rect [150 380 400 398] /DA (/Helv 12 Tf 0 g)"),  # 20
]
REFS = " ".join("%d 0 R" % n for n in [6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 20])
FIELDS = "[6 0 R 7 0 R 8 0 R 9 0 R 15 0 R 16 0 R 19 0 R 20 0 R]"
PDF = t.simple_page_pdf(
    CONTENT,
    resources="<< /Font << /F1 4 0 R /Helv 4 0 R >> >>",
    extra_objects=ANNOTS,
    page_extra="/Annots [%s]" % REFS,
    catalog_extra="/AcroForm << /Fields %s /DR << /Font << /Helv 4 0 R >> >> /DA (/Helv 0 Tf 0 g) >>" % FIELDS,
)


def parse(out):
    root = ET.fromstring(out.encode("utf-8"))
    tag = lambda e: e.tag.rsplit("}", 1)[-1]  # noqa: E731
    links = [e.attrib for e in root.iter() if tag(e) == "link"]
    fields = [e.attrib for e in root.iter() if tag(e) == "field"]
    words = [("".join(e.itertext()), e.attrib) for e in root.iter() if tag(e) == "word"]
    pages = [e.attrib for e in root.iter() if tag(e) == "page"]
    return links, fields, words, pages


with t.TempDir() as d:
    path = d.write("form.pdf", PDF)

    plain = utils.run("pdftotext", "-bbox-layout", "-wordmeta", path, "-")
    t.check("<link" not in plain and "<field" not in plain and "widget=" not in plain, "no records or widget marks without -annots", plain)

    for compact in ([], ["-compact-layout"]):
        out = utils.run("pdftotext", "-bbox-layout", "-wordmeta", "-annots", *compact, path, "-")
        links, fields, words, pages = parse(out)
        label = "-annots" + (" -compact-layout" if compact else "")
        uris = [l["uri"] for l in links]
        t.check(uris == ["https://example.org/a%20b%22q", "MAILTO:someone@example.org"], label + ": only http(s) and mailto links, encoded", repr(uris))
        t.check(all(re.fullmatch(r"-?\d+\.\d\d", l[k]) for l in links for k in ("xMin", "yMin", "xMax", "yMax")), label + ": link boxes", repr(links))
        got = [(f["kind"], f.get("value", f.get("checked"))) for f in fields]
        want = [
            ("text", "Ada Lovelace"),
            ("checkbox", "1"),
            ("checkbox", "0"),
            ("checkbox", "1"),
            ("choice", "Red, Blue"),
            ("text", "one two three (x) <b>&amp;"),
        ]
        t.check(got == want, label + ": field records (no password, no hidden field)", repr(got))
        t.check("hunter2" not in out and "invisible value" not in out, label + ": password and hidden values never written", out)
        name = [f for f in fields if f.get("value") == "Ada Lovelace"]
        if name:
            box = [float(name[0][k]) for k in ("xMin", "yMin", "xMax", "yMax")]
            t.check(abs(box[0] - 150) < 0.01 and abs(box[1] - 82) < 0.01 and abs(box[2] - 400) < 0.01 and abs(box[3] - 102) < 0.01, label + ": field box in word coordinates (y down)", repr(box))
        marked = [w for w, a in words if a.get("widget") == "1"]
        t.check("Ada" in marked and "Lovelace" in marked, label + ": the text field's appearance words are marked", repr(marked))
        t.check(not any(w in marked for w in ("Full", "name:", "agree", "See")), label + ": page text is never marked", repr(marked))
        t.check(all("annotsTruncated" not in p for p in pages), label + ": not truncated", repr(pages))

    # many widgets: at most 1,000 records a page, and the page says it was cut
    many = ["<< /Type /Annot /Subtype /Widget /F 4 /P 3 0 R /FT /Btn /AS /Yes /Rect [%d %d %d %d] >>" % (10 + (i % 50) * 11, 10 + (i // 50) * 11, 20 + (i % 50) * 11, 20 + (i // 50) * 11) for i in range(1500)]
    refs = " ".join("%d 0 R" % (6 + i) for i in range(1500))
    big = t.simple_page_pdf(b"BT /F1 12 Tf 72 700 Td (Many boxes) Tj ET", extra_objects=many, page_extra="/Annots [%s]" % refs)
    bpath = d.write("many.pdf", big)
    out = utils.run("pdftotext", "-bbox-layout", "-annots", bpath, "-")
    _, fields, _, pages = parse(out)
    t.check(len(fields) == 1000, "records capped at 1,000 a page", str(len(fields)))
    t.check(pages and pages[0].get("annotsTruncated") == "1", "a capped page says so", repr(pages))

    # a cycle of /Parent and a very long value: bounded, no crash
    loop = [
        widget("/Parent 7 0 R /Rect [150 690 400 710] /DA (/Helv 12 Tf 0 g)"),  # 6
        "<< /Parent 8 0 R >>",  # 7
        "<< /Parent 7 0 R /FT /Tx /V (%s) >>" % ("w" * 100000),  # 8
    ]
    lpath = d.write("loop.pdf", t.simple_page_pdf(b"BT /F1 12 Tf 72 700 Td (Loop) Tj ET", extra_objects=loop, page_extra="/Annots [6 0 R]"))
    out = utils.run("pdftotext", "-bbox-layout", "-annots", lpath, "-")
    _, fields, _, _ = parse(out)
    t.check(len(fields) == 1 and len(fields[0]["value"]) == 1000, "a long value is cut to 1,000 characters through a /Parent cycle", repr([len(f.get("value", "")) for f in fields]))

    # widgets that are not shown are not written: an empty box, a box off the page, optional
    # content that is off
    unseen = [
        widget("/FT /Tx /T (a) /V (empty box) /Rect [0 0 0 0] /DA (/Helv 12 Tf 0 g)"),  # 6
        widget("/FT /Tx /T (b) /V (off page) /Rect [700 900 800 950] /DA (/Helv 12 Tf 0 g)"),  # 7
        widget("/FT /Tx /T (c) /V (layer off) /OC 9 0 R /Rect [150 600 400 620] /DA (/Helv 12 Tf 0 g)"),  # 8
        "<< /Type /OCG /Name (Off) >>",  # 9
        widget("/FT /Tx /T (d) /V (shown value) /Rect [150 560 400 580] /DA (/Helv 12 Tf 0 g)"),  # 10
    ]
    upath = d.write("unseen.pdf", t.simple_page_pdf(
        b"BT /F1 12 Tf 72 700 Td (Unseen) Tj ET", extra_objects=unseen, page_extra="/Annots [6 0 R 7 0 R 8 0 R 10 0 R]",
        catalog_extra="/OCProperties << /OCGs [9 0 R] /D << /OFF [9 0 R] >> >>"))
    _, fields, _, _ = parse(utils.run("pdftotext", "-bbox-layout", "-annots", upath, "-"))
    t.check([f.get("value") for f in fields] == ["shown value"], "fields that are not shown are not written", repr(fields))

    # one large value shared by the parent of many widgets: each object is read once, so -annots
    # costs little next to what poppler itself spends on such a form
    import time
    # (each widget has an empty appearance, so poppler draws nothing for it)
    shared = [
        "<< /FT /Tx /V (%s) >>" % ("s" * 100000),  # 6: the shared parent
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Length 0 >>\nstream\n\nendstream",  # 7
    ]
    kids = [widget("/Parent 6 0 R /AP << /N 7 0 R >> /Rect [%d %d %d %d]" % (10 + (i % 40) * 14, 10 + (i // 40) * 14, 20 + (i % 40) * 14, 20 + (i // 40) * 14)) for i in range(1000)]
    spath = d.write("shared.pdf", t.simple_page_pdf(b"BT /F1 12 Tf 72 700 Td (Shared) Tj ET", extra_objects=shared + kids, page_extra="/Annots [%s]" % " ".join("%d 0 R" % (8 + i) for i in range(1000))))
    start = time.monotonic()
    utils.run("pdftotext", "-bbox-layout", spath, "-", timeout=300)
    plain_took = time.monotonic() - start
    start = time.monotonic()
    _, fields, _, _ = parse(utils.run("pdftotext", "-bbox-layout", "-annots", spath, "-", timeout=300))
    took = time.monotonic() - start
    t.check(len(fields) == 1000 and all(len(f["value"]) == 1000 for f in fields), "a shared value is cut for every widget", str(len(fields)))
    t.check(took < 2 * plain_took + 5, "a shared value is not read again for every widget (%.1f s against %.1f s)" % (took, plain_took))

    # page facts: filledFields at the basic level, equal to forms.filled; absent when none
    basic = [json.loads(x) for x in utils.run("pdfpagefacts", path).splitlines()]
    full = [json.loads(x) for x in utils.run("pdfpagefacts", "-level", "full", path).splitlines()]
    page_b = [x for x in basic if x.get("type") == "page"]
    page_f = [x for x in full if x.get("type") == "page"]
    t.check(page_b and page_b[0].get("filledFields") == page_f[0]["forms"]["filled"] == 6, "filledFields at basic matches forms.filled (password and hidden fields count)", repr(page_b[:1]) + repr(page_f[0].get("forms")))
    plain_pdf = d.write("plain.pdf", t.simple_page_pdf(b"BT /F1 12 Tf 72 700 Td (Nothing) Tj ET"))
    nofields = [json.loads(x) for x in utils.run("pdfpagefacts", plain_pdf).splitlines() if '"page"' in x]
    t.check(all("filledFields" not in x for x in nofields), "no filledFields without filled fields", repr(nofields))

t.finish()
