"""Reconstruct Markdown from a complete doppler-pages/1 stream on stdin."""
import json
import sys


def reconstruct(lines, output):
    records = (json.loads(line) for line in lines)
    header = next(records, {})
    if header.get("type") != "header" or header.get("format") != "doppler-pages/1":
        raise ValueError("missing or unsupported stream header")
    offset = page_start = pages = 0
    for record in records:
        kind = record["type"]
        if kind in ("md", "page") and record["v"] != 1:
            raise ValueError(f"unsupported {kind} version")
        if kind == "md":
            data = record["data"]
            chunk = data["text"].encode("utf-8")
            if data["at"] != offset or record["target"]["md"] != [offset, offset + len(chunk)]:
                raise ValueError("unexpected Markdown offset")
            output.write(chunk)
            offset += len(chunk)
        elif kind == "page":
            if record["target"]["md"] != [page_start, offset]:
                raise ValueError("unexpected page boundary")
            pages += 1
            page_start = offset
        elif kind == "end":
            if (record["status"] != "ok" or record["code"] != 0 or record["bytes"] != offset
                    or record["pages"] != pages or page_start != offset):
                raise ValueError("unsuccessful or inconsistent end record")
            if next(lines, None) is not None:
                raise ValueError("data after end record")
            return
        elif kind == "header":
            raise ValueError("unexpected second header")
    raise ValueError("missing end record")


if __name__ == "__main__":
    try:
        reconstruct(sys.stdin.buffer, sys.stdout.buffer)
    except (KeyError, ValueError, TypeError, AttributeError) as exc:
        sys.exit(f"invalid document stream: {exc}")
