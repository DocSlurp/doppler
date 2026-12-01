#!/usr/bin/env python3
"""Seed corpus for the doppler-md cargo-fuzz targets (docslurp/doppler-md/fuzz).

    make_md_seeds.py OUTDIR [--pdftotext BIN --pdfs DIR]

Each seed is one control byte (the options the targets read from it: tables as HTML, --math,
--markers, page markers, a furniture window; and for xhtml_parse where the input is split) and
then doppler XHTML:
- the XHTML fixtures of docslurp/doppler-md/tests, with a few control bytes each;
- with --pdftotext: the fork's pdftotext output (-bbox-layout -wordmeta -rules, with and
  without -compact-layout, with -glyphs -images) for every PDF in DIR (make_seeds.py's).
"""

import argparse
import hashlib
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
FIXTURES = os.path.join(HERE, "..", "docslurp", "doppler-md", "tests")
CONTROLS = (0x00, 0x01, 0x02 | 0x40, 0x04 | 0x08, 0x10 | 0x01 | 0x80)
PDFTOTEXT_RUNS = (
    ["-bbox-layout", "-wordmeta", "-rules", "-compact-layout"],
    ["-bbox-layout", "-wordmeta", "-rules"],
    ["-bbox-layout", "-wordmeta", "-rules", "-compact-layout", "-glyphs", "-images"],
)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("outdir")
    ap.add_argument("--pdftotext", help="the fork's pdftotext, to make XHTML of --pdfs")
    ap.add_argument("--pdfs", help="a directory of PDFs")
    ap.add_argument("--max-bytes", type=int, default=262144)
    args = ap.parse_args()
    os.makedirs(args.outdir, exist_ok=True)
    seeds = {}

    def add(xhtml, controls=CONTROLS):
        if not xhtml or len(xhtml) + 1 > args.max_bytes:
            return
        for c in controls:
            data = bytes([c]) + xhtml
            seeds[hashlib.sha1(data).hexdigest()[:20]] = data

    for root, _, files in os.walk(FIXTURES):
        for f in sorted(files):
            if f.endswith(".xhtml"):
                with open(os.path.join(root, f), "rb") as fh:
                    add(fh.read())
    n = len(seeds)
    print("%d seeds from fixtures" % n, file=sys.stderr)
    if args.pdftotext and args.pdfs:
        for f in sorted(os.listdir(args.pdfs)):
            for i, flags in enumerate(PDFTOTEXT_RUNS):
                try:
                    p = subprocess.run([args.pdftotext, "-q", *flags, "-l", "8", os.path.join(args.pdfs, f), "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=60)
                except subprocess.TimeoutExpired:
                    continue
                if b"<page" in p.stdout:
                    # math only with -glyphs; one control byte per run keeps the corpus small
                    add(p.stdout, (0x02 | 0x04 if i == 2 else (0x00, 0x01 | 0x10)[i % 2],))
        print("%d seeds from pdftotext" % (len(seeds) - n), file=sys.stderr)
    for key, data in seeds.items():
        with open(os.path.join(args.outdir, key), "wb") as fh:
            fh.write(data)


if __name__ == "__main__":
    main()
