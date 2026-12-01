"""A pdftotext stand-in for tests/batch.rs: `-worker 0` speaks the worker protocol
(utils/TextWorker.cc) but runs each job as a separate $REAL_PDFTOTEXT process, and dies without
answering on a job whose arguments mention "kill-worker" (a worker that stops mid-job). Any other
invocation is the real pdftotext."""

import os
import socket
import struct
import subprocess
import sys

real = os.environ["REAL_PDFTOTEXT"]
if sys.argv[1:] != ["-worker", "0"]:
    os.execv(real, [real] + sys.argv[1:])

ctl = socket.socket(fileno=0)


def send(tag, payload):
    ctl.sendall(tag + struct.pack("<I", len(payload)) + payload)


def exact(n, have=b""):
    while len(have) < n:
        chunk = ctl.recv(n - len(have))
        if not chunk:
            sys.exit(0)
        have += chunk
    return have


send(b"DWK1", struct.pack("<I", 1))
while True:
    msg, fds, _, _ = socket.recv_fds(ctl, 8, 4)
    if not msg:
        sys.exit(0)
    header = exact(8, msg)
    payload = exact(struct.unpack("<I", header[4:])[0])
    deadline, count = struct.unpack_from("<II", payload, 0)
    off = 8 + 4 * count
    argc = struct.unpack_from("<I", payload, off)[0]
    args = [a.decode() for a in payload[off + 4:].split(b"\0")[:argc]]
    if any("kill-worker" in a for a in args):
        os._exit(3)
    p = subprocess.run([real] + args, stdin=subprocess.DEVNULL, stdout=fds[0])
    for fd in fds:
        os.close(fd)
    kind, value = (0, p.returncode) if p.returncode >= 0 else (1, -p.returncode)
    send(b"RES1", struct.pack("<iiiiQQQQ", kind, value, 0, 0, 0, 0, 0, 0))
