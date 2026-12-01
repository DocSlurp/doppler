"""pdftotext -worker (pdftomarkdown --batch's fork server, utils/TextWorker.cc): jobs give the
same bytes and exit status as separate runs, in any order; a malformed job is refused and the
worker goes on; a job past its deadline is killed; a child that crashes takes only its job;
-max-memory caps a run's address space; EOF on the control socket ends the worker."""

import os
import socket
import struct
import subprocess
import sys
import time

sys.path.insert(0, os.environ.get("DOCSLURP_TESTLIB_DIR", os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
import docslurp_testlib as t  # noqa: E402

utils = t.Utils.from_args()
PDFTOTEXT = os.path.join(utils.bindir, "pdftotext")
ARGS = ["-q", "-bbox-layout", "-wordmeta", "-rules", "-compact-layout"]


def page(text, size=12):
    return t.simple_page_pdf(("BT /F1 %d Tf 72 700 Td (%s) Tj ET" % (size, text)).encode())


class Worker:
    def __init__(self):
        self.ours, theirs = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        self.proc = subprocess.Popen([PDFTOTEXT, "-worker", "0"], stdin=theirs, stdout=subprocess.DEVNULL)
        theirs.close()
        tag, payload = self.frame()
        assert tag == b"DWK1" and struct.unpack("<I", payload) == (1,), (tag, payload)

    def recv_exact(self, n):
        buf = b""
        while len(buf) < n:
            chunk = self.ours.recv(n - len(buf))
            if not chunk:
                raise EOFError
            buf += chunk
        return buf

    def frame(self):
        header = self.recv_exact(8)
        (length,) = struct.unpack("<I", header[4:])
        return header[:4], self.recv_exact(length)

    def send_job(self, args, fds_targets, deadline=0, raw=None):
        if raw is None:
            payload = struct.pack("<II", deadline, len(fds_targets))
            payload += b"".join(struct.pack("<i", target) for _, target in fds_targets)
            payload += struct.pack("<I", len(args)) + b"".join(a.encode() + b"\0" for a in args)
        else:
            payload = raw
        frame = b"JOB1" + struct.pack("<I", len(payload)) + payload
        socket.send_fds(self.ours, [frame], [fd for fd, _ in fds_targets])

    def run(self, args, deadline=0):
        """(stdout bytes, result dict)"""
        r, w = os.pipe()
        self.send_job(args, [(w, 1)], deadline)
        os.close(w)
        out = b""
        while True:
            chunk = os.read(r, 1 << 16)
            if not chunk:
                break
            out += chunk
        os.close(r)
        return out, self.result()

    def result(self):
        tag, p = self.frame()
        assert tag == b"RES1" and len(p) == 48, (tag, len(p))
        kind, value, deadline, _, user, sys_, rss, wall = struct.unpack("<iiiiQQQQ", p)
        return {"kind": kind, "value": value, "deadline": deadline, "user": user, "sys": sys_, "rss": rss, "wall": wall}

    def close(self):
        self.ours.close()
        return self.proc.wait(timeout=30)


def direct(args):
    p = subprocess.run([PDFTOTEXT] + args, capture_output=True, timeout=60)
    return p.stdout, p.returncode


with t.TempDir() as d:
    files = [d.write("a.pdf", page("Alpha beta gamma")), d.write("b.pdf", page("Delta epsilon", 20)), d.write("bad.pdf", b"%PDF-1.4\nnot a pdf at all\n"), d.write("c.pdf", page("Zeta eta theta", 9))]
    missing = os.path.join(d.path, "missing.pdf")
    jobs = [ARGS + [f, "-"] for f in files] + [ARGS + [missing, "-"], ARGS + ["-f", "1", "-l", "1", files[0], "-"], ["-bogus-option", files[0], "-"]]
    want = [direct(j) for j in jobs]

    w = Worker()
    for order in (list(range(len(jobs))), list(reversed(range(len(jobs)))), [0, 3, 0, 1, 0]):
        for i in order:
            out, res = w.run(jobs[i])
            t.check(res["kind"] == 0 and res["value"] == want[i][1], "job %d exit status %s matches a direct run (%d)" % (i, res, want[i][1]))
            t.check(out == want[i][0], "job %d output is the direct run's bytes" % i, out[:300])
    t.check(w.run(jobs[0])[1]["wall"] > 0, "a result has the child's wall-clock time")

    # a facts descriptor goes to the number the job names
    facts_r, facts_w = os.pipe()
    r, out_w = os.pipe()
    w.send_job(ARGS + ["-page-facts-fd", "7", files[0], "-"], [(out_w, 1), (facts_w, 7)])
    os.close(out_w)
    os.close(facts_w)
    xhtml = b"".join(iter(lambda: os.read(r, 65536), b""))
    facts = b"".join(iter(lambda: os.read(facts_r, 65536), b""))
    os.close(r)
    os.close(facts_r)
    res = w.result()
    t.check(res["kind"] == 0 and res["value"] == 0 and b"<page" in xhtml and b'"doppler-page-facts/1"' in facts, "page facts go to the job's descriptor", facts[:200])

    # malformed jobs are refused (kind 3) and the worker goes on
    r, out_w = os.pipe()
    w.send_job(None, [(out_w, 1)], raw=struct.pack("<II", 0, 2) + struct.pack("<ii", 1, 9) + struct.pack("<I", 0))
    os.close(out_w)
    t.check(os.read(r, 10) == b"", "a refused job's stdout is closed")
    os.close(r)
    t.check(w.result()["kind"] == 3, "descriptor count mismatch refused")
    r, out_w = os.pipe()
    w.send_job(None, [(out_w, 1)], raw=struct.pack("<II", 0, 1) + struct.pack("<i", 2) + struct.pack("<I", 0))
    os.close(out_w)
    os.close(r)
    t.check(w.result()["kind"] == 3, "a job may not replace stderr")
    r, out_w = os.pipe()
    w.send_job(None, [(out_w, 1)], raw=struct.pack("<II", 0, 1) + struct.pack("<i", 1) + struct.pack("<I", 2) + b"unterminated")
    os.close(out_w)
    os.close(r)
    t.check(w.result()["kind"] == 3, "unterminated arguments refused")
    out, res = w.run(jobs[0])
    t.check(res["kind"] == 0 and out == want[0][0], "the worker still converts after refused jobs")

    # a child that dies by a signal: only its job (pdftotext reading a FIFO nobody writes, past
    # the worker's 1 s deadline)
    fifo = os.path.join(d.path, "never.pdf")
    os.mkfifo(fifo)
    start = time.monotonic()
    out, res = w.run(ARGS + [fifo, "-"], deadline=1)
    t.check(res["kind"] == 1 and res["value"] == 9 and res["deadline"] == 1, "a job past its deadline is killed (SIGKILL)", res)
    t.check(time.monotonic() - start < 20, "the deadline is kept")
    out, res = w.run(jobs[3])
    t.check(res["kind"] == 0 and out == want[3][0], "the next job runs normally")

    # pdftotext's own -max-memory: a 1 MiB address space cannot even start the conversion
    out, res = w.run(["-max-memory", "1"] + jobs[0])
    t.check(not (res["kind"] == 0 and res["value"] == 0), "-max-memory 1 fails the run", res)
    out, res = w.run(["-max-memory", "x"] + jobs[0])
    t.check(res["kind"] == 0 and res["value"] == 99, "a bad -max-memory is a usage error", res)
    out, res = w.run(["-max-memory", "4096"] + jobs[0])
    t.check(res["kind"] == 0 and out == want[0][0], "-max-memory 4096 converts")

    t.check(w.close() == 0, "EOF on the control socket ends the worker")

# a descriptor that is not a socket
p = subprocess.run([PDFTOTEXT, "-worker", "0"], stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
t.check(p.returncode == 99, "-worker on a non-socket is a usage error", p.stderr)
t.finish()
