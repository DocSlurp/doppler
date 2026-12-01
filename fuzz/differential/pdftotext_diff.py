#!/usr/bin/env python3
"""Differential check: this fork's pdftotext (plain mode) against stock upstream Poppler's
pdftotext of the same base version, over a directory of PDFs. Local only (no CI job).

    pdftotext_diff.py --build-upstream DIR                build upstream pdftotext in DIR
    pdftotext_diff.py --fork BIN --upstream BIN CORPUS [--out DIR] [--pages N] [--timeout S]

--build-upstream exports the upstream commit this fork is based on (UPSTREAM_REF, default the
parent of the commit that added DOCSLURP.md; `git describe` it to check) with `git archive`
into DIR/src and builds its pdftotext into DIR/build/utils/pdftotext, with the same options as
the fork's CI build (cmake, ninja and the libraries of DOCSLURP.md; run it where the fork
builds, e.g. the container of fuzz/README.md).

The comparison runs `pdftotext -q [-l N] FILE -` with both, each under a timeout, and sorts
every PDF into one of:
  same          the same exit status and the same bytes on stdout
  differs       both exit 0 with different text (a diff is written under --out)
  status        different exit statuses (one failed or timed out, the other did not)
  both-failed   both exit non-zero, or both time out
A summary goes to stdout and a TSV (file, class, statuses, sizes) to --out/report.tsv.
A side that dies by a signal or prints a sanitizer report (an ASan/UBSan build) has the status
"crash" and is listed at the end; a fork crash makes the exit status 1.
Differences are not failures in themselves: the fork changes text extraction on purpose (see
DOCSLURP.md); the report is for reviewing them.
"""

import argparse
import difflib
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
CMAKE_OPTIONS = [
    "-DCMAKE_BUILD_TYPE=Release", "-DBUILD_SHARED_LIBS=OFF",
    "-DENABLE_QT5=OFF", "-DENABLE_QT6=OFF", "-DENABLE_GLIB=OFF", "-DENABLE_GOBJECT_INTROSPECTION=OFF",
    "-DENABLE_CPP=OFF", "-DENABLE_BOOST=OFF", "-DENABLE_NSS3=OFF", "-DENABLE_GPGME=OFF",
    "-DENABLE_LIBCURL=OFF", "-DENABLE_LIBTIFF=OFF", "-DENABLE_BROTLI=OFF", "-DENABLE_HARFBUZZ=OFF",
    "-DENABLE_UNSTABLE_API_ABI_HEADERS=OFF", "-DRUN_GPERF_IF_PRESENT=OFF", "-DBUILD_GTK_TESTS=OFF",
    "-DBUILD_QT5_TESTS=OFF", "-DBUILD_QT6_TESTS=OFF", "-DBUILD_CPP_TESTS=OFF", "-DBUILD_MANUAL_TESTS=OFF",
]


def git(*args):
    return subprocess.check_output(["git", "-C", ROOT, *args], text=True).strip()


def upstream_ref():
    if os.environ.get("UPSTREAM_REF"):
        return os.environ["UPSTREAM_REF"]
    first = git("log", "--diff-filter=A", "--format=%H", "--", "DOCSLURP.md").splitlines()[-1]
    return git("rev-parse", first + "^")


def build_upstream(dest, jobs):
    ref = upstream_ref()
    src = os.path.join(dest, "src")
    build = os.path.join(dest, "build")
    os.makedirs(src, exist_ok=True)
    print("upstream base %s (%s)" % (ref, git("log", "-1", "--format=%cs %s", ref)), file=sys.stderr)
    archive = subprocess.Popen(["git", "-C", ROOT, "archive", ref], stdout=subprocess.PIPE)
    subprocess.check_call(["tar", "-x", "-C", src], stdin=archive.stdout)
    if archive.wait() != 0:
        sys.exit("git archive failed")
    launcher = ["-DCMAKE_C_COMPILER_LAUNCHER=ccache", "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache"] if os.environ.get("CCACHE_DIR") else []
    subprocess.check_call(["cmake", "-S", src, "-B", build, "-G", "Ninja", *CMAKE_OPTIONS, *launcher])
    subprocess.check_call(["cmake", "--build", build, "-j", str(jobs), "--target", "pdftotext"])
    with open(os.path.join(dest, "UPSTREAM_REF"), "w") as f:
        f.write(ref + "\n")
    print(os.path.join(build, "utils", "pdftotext"))


SANITIZER_REPORTS = (b"ERROR: AddressSanitizer", b"ERROR: LeakSanitizer", b"runtime error:")


def run(binary, pdf, pages, timeout):
    """(status, stdout); status is "crash" for a signal or a sanitizer report."""
    cmd = [binary, "-q"] + (["-l", str(pages)] if pages else []) + [pdf, "-"]
    try:
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
    except subprocess.TimeoutExpired:
        return "timeout", b""
    if p.returncode < 0 or any(r in p.stderr for r in SANITIZER_REPORTS):
        return "crash", p.stdout
    return p.returncode, p.stdout


def compare(args):
    files = []
    for root, _, names in os.walk(args.corpus):
        files += [os.path.join(root, n) for n in names]
    files.sort()
    os.makedirs(args.out, exist_ok=True)
    counts = {}
    crashes = []
    with open(os.path.join(args.out, "report.tsv"), "w") as report:
        report.write("file\tclass\tfork_status\tupstream_status\tfork_bytes\tupstream_bytes\n")
        for path in files:
            fs, fo = run(args.fork, path, args.pages, args.timeout)
            us, uo = run(args.upstream, path, args.pages, args.timeout)
            if fs != 0 and us != 0 and (fs == "timeout") == (us == "timeout"):
                cls = "both-failed"
            elif fs == us and fo == uo:
                cls = "same"
            elif fs == 0 and us == 0:
                cls = "differs"
            else:
                cls = "status"
            for who, st in (("fork", fs), ("upstream", us)):
                if st == "crash":
                    crashes.append((who, path))
            counts[cls] = counts.get(cls, 0) + 1
            rel = os.path.relpath(path, args.corpus)
            report.write("%s\t%s\t%s\t%s\t%d\t%d\n" % (rel, cls, fs, us, len(fo), len(uo)))
            if cls == "differs":
                diff = difflib.unified_diff(uo.decode("utf-8", "replace").splitlines(True), fo.decode("utf-8", "replace").splitlines(True), "upstream/" + rel, "fork/" + rel, n=2)
                with open(os.path.join(args.out, rel.replace(os.sep, "__") + ".diff"), "w") as f:
                    f.writelines(diff)
    print("%d PDFs: %s" % (len(files), ", ".join("%s %d" % kv for kv in sorted(counts.items()))))
    for who, path in crashes:
        print("CRASH: %s pdftotext died by a signal or a sanitizer report on %s" % (who, path))
    print("report: %s" % os.path.join(args.out, "report.tsv"))
    return 1 if any(who == "fork" for who, _ in crashes) else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("corpus", nargs="?", help="directory of PDFs (searched recursively)")
    ap.add_argument("--build-upstream", metavar="DIR", help="build upstream pdftotext in DIR and exit")
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--fork", default=os.path.join(ROOT, "build", "utils", "pdftotext"))
    ap.add_argument("--upstream", help="upstream pdftotext (from --build-upstream)")
    ap.add_argument("--out", default="pdftotext-diff")
    ap.add_argument("--pages", type=int, default=0, help="only the first N pages (-l N)")
    ap.add_argument("--timeout", type=float, default=60)
    args = ap.parse_args()
    if args.build_upstream:
        build_upstream(os.path.abspath(args.build_upstream), args.jobs)
        return 0
    if not args.corpus or not args.upstream:
        ap.error("CORPUS and --upstream are required (or --build-upstream DIR)")
    return compare(args)


if __name__ == "__main__":
    sys.exit(main())
