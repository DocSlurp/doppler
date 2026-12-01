"""Replays the fuzzers' minimized reproducers (fuzz/regressions/<harness>/) through the utils the
harness drives, with the options it can pick: no util may die by a signal or hang. The same
files run through the sanitizer-built harnesses with -DDOPPLER_FUZZ=ON (fuzz-regressions-*)."""

import os
import re
import subprocess
import sys

sys.path.insert(0, os.environ.get("DOCSLURP_TESTLIB_DIR", os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
import docslurp_testlib as t  # noqa: E402

utils = t.Utils.from_args()
REGRESSIONS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "fuzz", "regressions")
LAYOUT = ["-q", "-bbox-layout", "-wordmeta", "-rules", "-l", "4"]
RUNS = {
    "pagecount_fuzzer": [["pdfpagecount", "-max-memory", "2048"]],
    "pagefacts_basic_fuzzer": [["pdfpagefacts", "-confine", "off", "-level", "basic", "-l", "4"]],
    "pagefacts_full_fuzzer": [["pdfpagefacts", "-confine", "off", "-level", "full", "-l", "4"]],
    "pdftotext_layout_fuzzer": [
        ["pdftotext"] + LAYOUT + ["-compact-layout"],
        ["pdftotext"] + LAYOUT + ["-glyphs", "-images", "-tagged-span-evidence", "-recover-fonts"],
    ],
    "fontrecovery_fuzzer": [["pdftotext", "-q", "-recover-fonts", "-l", "4"], ["pdftotext", "-q", "-recover-fonts", "-layout", "-l", "4"]],
    "scancopy_fuzzer": [],  # pdfregions, with jobs made from pdftotext -images below
}


def run(argv, stdin=b""):
    path = os.path.join(utils.bindir, argv[0])
    try:
        p = subprocess.run([path] + argv[1:], input=stdin, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=120)
    except subprocess.TimeoutExpired:
        return "timeout", b""
    return p.returncode, p.stdout


def copy_jobs(pdf):
    """A copy job per image pdftotext -images places, as pdftomarkdown sends them."""
    _, out = run(["pdftotext", "-q", "-bbox-layout", "-images", "-l", "4", pdf, "-"])
    jobs, page = [], 0
    for line in out.decode("utf-8", "replace").splitlines():
        m = re.search(r'<page [^>]*number="(\d+)"', line)
        if m:
            page = int(m.group(1))
        m = re.search(r'<image [^>]*ref="(\d+) (\d+)"', line)
        if m and page and int(m.group(1)) > 0:
            jobs.append("p%d.%d\t%d\t0\t0\t1\t1\tcopy\t%s.%s\n" % (page, len(jobs) + 1, page, m.group(1), m.group(2)))
    return "".join(jobs[:16]).encode()


cases = 0
if os.path.isdir(REGRESSIONS):
    for harness in sorted(os.listdir(REGRESSIONS)):
        d = os.path.join(REGRESSIONS, harness)
        if not os.path.isdir(d):
            continue
        t.check(harness in RUNS, "fuzz/regressions/%s names a harness" % harness)
        for name in sorted(os.listdir(d)):
            pdf = os.path.join(d, name)
            cases += 1
            runs = [argv + ([pdf, "-"] if argv[0] == "pdftotext" else [pdf]) for argv in RUNS.get(harness, [])]
            for argv in runs:
                status, _ = run(argv)
                t.check(status == "timeout" or status >= 0, "%s %s exits without a signal" % (" ".join(argv[:2]), name), "status %s" % status)
                t.check(status != "timeout", "%s %s finishes" % (" ".join(argv[:2]), name))
            if harness in ("scancopy_fuzzer", "pdftotext_layout_fuzzer"):
                jobs = copy_jobs(pdf)
                status, _ = run(["pdfregions", "-confine", "off", "-timeout", "60", pdf], jobs)
                t.check(status != "timeout" and status >= 0, "pdfregions %s exits without a signal" % name, "status %s" % status)
if cases == 0:
    print("no reproducers in fuzz/regressions")
    sys.exit(77)
t.finish()
