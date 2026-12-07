"""Compare JSONL with Markdown on a generated 10,000-page text PDF (Linux)."""

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


def make_pdf(path, pages):
    kids = " ".join(f"{5 + i} 0 R" for i in range(pages))
    lines = [
        f'(Inventory line {i}: "standard" fittings, inspections and adjustments.) Tj T*'
        for i in range(12)
    ]
    stream = ("BT /F1 11 Tf 60 700 Td 15 TL\n" + "\n".join(lines) + "\nET\n").encode()
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Kids [{kids}] /Count {pages} >>".encode(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        f"<< /Length {len(stream)} >>\nstream\n".encode() + stream + b"endstream",
    ]
    page = (b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] "
            b"/Resources << /Font << /F1 3 0 R >> >> /Contents 4 0 R >>")
    with path.open("wb") as pdf:
        pdf.write(b"%PDF-1.4\n")
        offsets = []
        for index, obj in enumerate(objects + [page] * pages, 1):
            offsets.append(pdf.tell())
            pdf.write(f"{index} 0 obj\n".encode() + obj + b"\nendobj\n")
        xref = pdf.tell()
        size = len(offsets) + 1
        pdf.write(f"xref\n0 {size}\n0000000000 65535 f \n".encode())
        for offset in offsets:
            pdf.write(f"{offset:010d} 00000 n \n".encode())
        pdf.write(f"trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode())


def measure(binary, flags, pdf, output):
    start = time.monotonic()
    with output.open("wb") as out:
        proc = subprocess.Popen(["timeout", "-k", "2", "150", binary, *flags, pdf], stdout=out)
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = os.waitstatus_to_exitcode(status)
        if proc.returncode:
            raise subprocess.CalledProcessError(proc.returncode, proc.args)
    return dict(wall_s=time.monotonic() - start, cpu_s=usage.ru_utime + usage.ru_stime,
                peak_rss_kib=usage.ru_maxrss, output_bytes=output.stat().st_size)


def check(markdown, records, pages):
    count = offset = 0
    end = None
    with markdown.open("rb") as plain, records.open("rb") as lines:
        for line in lines:
            if end is not None:
                raise ValueError("data follows end")
            row = json.loads(line)
            if row["type"] == "md":
                chunk = row["data"]["text"].encode()
                if row["data"]["at"] != offset or plain.read(len(chunk)) != chunk:
                    raise ValueError(f"Markdown differs at offset {offset}")
                offset += len(chunk)
            elif row["type"] == "page":
                count += 1
            elif row["type"] == "end":
                end = row
        if (not end or end["status"] != "ok" or end["pages"] != count or count != pages
                or end["bytes"] != offset or plain.read(1)):
            raise ValueError("incomplete conversion")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pdftomarkdown", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        pdf = root / "inventory.pdf"
        make_pdf(pdf, 10000)
        for trial in range(3):
            for options in ([], ["--stream"]):
                formats = ["markdown", "jsonl"]
                for fmt in formats if trial % 2 == 0 else reversed(formats):
                    flags = options + (["--jsonl"] if fmt == "jsonl" else [])
                    metrics = measure(args.pdftomarkdown.resolve(), flags, pdf, root / fmt)
                    print(json.dumps(dict(trial=trial + 1, flags=flags, **metrics)), flush=True)
                check(root / "markdown", root / "jsonl", 10000)


if __name__ == "__main__":
    main()
