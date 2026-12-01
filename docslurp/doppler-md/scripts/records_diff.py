#!/usr/bin/env python3
"""Differential check of the two pdftotext handoffs: every PDF given is converted by
pdftomarkdown with --handoff xhtml and with --handoff records under several option sets, and
everything a caller sees must be the same bytes: the exit status, stdout (the Markdown or the
body estimate), stderr (messages and the --report line), the --images-dir folder (every file
and manifest.json) and the --page-facts file.

    scripts/records_diff.py [--pdftomarkdown BIN] [--jobs N] [--timeout S] [--images-max-pages N] PDF|DIR...

pdftomarkdown runs the pdftotext beside it (or $PDFTOTEXT), and pdfregions for --images-dir.
Prints one line per difference and a summary; exit status 1 when anything differs. Local and
cheap (no CI job): run it on a corpus after changing either side of the handoff.
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile

# (name, options); "{dir}" and "{facts}" are replaced by scratch paths
OPTION_SETS = [
    ("default", []),
    ("html", ["--html"]),
    ("markers", ["--markers", "--report"]),
    ("strict", ["--strict", "--report"]),
    ("stream", ["--stream", "--page-info", "--page-markers", "--report"]),
    ("range", ["-f", "2", "-l", "3", "--context", "1", "--stream", "--report"]),
    ("join", ["--join-page-tables", "--report"]),
    ("estimate", ["--stream", "--estimate-body"]),
    ("facts", ["--stream", "--page-facts", "{facts}", "--page-facts-level", "full", "--report"]),
    ("images", ["--markers", "--images-dir", "{dir}", "--report"]),
]


def snapshot(path):
    """{relative path: sha256} of a file or folder (empty when missing)."""
    out = {}
    if os.path.isfile(path):
        with open(path, "rb") as f:
            out["."] = hashlib.sha256(f.read()).hexdigest()
    elif os.path.isdir(path):
        for root, _, files in os.walk(path):
            for name in files:
                p = os.path.join(root, name)
                with open(p, "rb") as f:
                    out[os.path.relpath(p, path)] = hashlib.sha256(f.read()).hexdigest()
    return out


def run(bin_, pdf, opts, handoff, scratch, timeout):
    d = os.path.join(scratch, "images")
    facts = os.path.join(scratch, "facts.jsonl")
    for p in (d, facts):
        if os.path.isdir(p):
            shutil.rmtree(p)
        elif os.path.exists(p):
            os.remove(p)
    args = [bin_, "--handoff", handoff] + [o.replace("{dir}", d).replace("{facts}", facts) for o in opts] + ["--", pdf]
    try:
        p = subprocess.run(args, capture_output=True, timeout=timeout)
        result = (p.returncode, p.stdout, p.stderr)
    except subprocess.TimeoutExpired:
        result = ("timeout", b"", b"")
    return result + (snapshot(d), snapshot(facts))


def check(job):
    bin_, pdf, (name, opts), timeout = job
    with tempfile.TemporaryDirectory(prefix="records-diff-") as scratch:
        a = run(bin_, pdf, opts, "xhtml", scratch, timeout)
        b = run(bin_, pdf, opts, "records", scratch, timeout)
    if a[0] == "timeout" or b[0] == "timeout":
        return (pdf, name, "timeout", a[0], b[0])
    what = [k for k, x, y in zip(["status", "stdout", "stderr", "images", "facts"], a, b) if x != y]
    return (pdf, name, what, a[0], len(a[1]))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pdftomarkdown", default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "pdftomarkdown"))
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--timeout", type=float, default=300)
    ap.add_argument("--images-max-pages", type=int, default=40, help="run the images set only on PDFs up to this size (by bytes/100k as a proxy when unknown)")
    ap.add_argument("--sets", default=",".join(n for n, _ in OPTION_SETS))
    ap.add_argument("paths", nargs="+")
    a = ap.parse_args()
    pdfs = []
    for p in a.paths:
        if os.path.isdir(p):
            pdfs += sorted(os.path.join(p, n) for n in os.listdir(p) if n.lower().endswith(".pdf"))
        else:
            pdfs.append(p)
    wanted = set(a.sets.split(","))
    jobs = []
    for pdf in pdfs:
        for name, opts in OPTION_SETS:
            if name not in wanted:
                continue
            if name == "images" and os.path.getsize(pdf) > a.images_max_pages * 100_000:
                continue
            jobs.append((a.pdftomarkdown, pdf, (name, opts), a.timeout))
    differ = timeouts = 0
    statuses = {}
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as ex:
        for pdf, name, what, status, size in ex.map(check, jobs):
            statuses[status] = statuses.get(status, 0) + 1
            if what == "timeout":
                timeouts += 1
                print(f"TIMEOUT {name} {pdf}")
            elif what:
                differ += 1
                print(f"DIFFER {name} {pdf}: {', '.join(what)} (status {status})")
    print(json.dumps({"pdfs": len(pdfs), "runs": len(jobs), "differ": differ, "timeouts": timeouts, "statuses": {str(k): v for k, v in statuses.items()}}))
    return 1 if differ else 0


if __name__ == "__main__":
    sys.exit(main())
