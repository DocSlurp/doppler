#!/usr/bin/env python3
"""Writes THIRD-PARTY-NOTICES for a release tarball: every library linked into or bundled with
the binaries, with its version, where its source came from and its license text.

  third-party-notices.py --libs PREFIX --cargo-manifest Cargo.toml [--static-glibc] > THIRD-PARTY-NOTICES

PREFIX holds SOURCES.tsv (name, version, file, url, sha256 per line) and
licenses/<name>-<version>/<license files>, as written by build-deps.sh (Linux) or by
build-tarball.sh from the Homebrew kegs it bundles (macOS). The Rust crates are the normal
(not dev, not build) dependencies of the doppler-md package for the host platform.
"""

import argparse
import json
import pathlib
import subprocess
import sys

RULE = "=" * 78


def section(title: str, lines: list[str], texts: list[tuple[str, str]]) -> str:
    out = [RULE, title, *lines, RULE, ""]
    for name, text in texts:
        out += [f"--- {name} ---", "", text.rstrip("\n"), ""]
    return "\n".join(out) + "\n"


def library_sections(prefix: pathlib.Path) -> list[str]:
    sections = []
    for line in (prefix / "SOURCES.tsv").read_text().splitlines():
        name, version, _file, url, sha = line.split("\t")
        folder = prefix / "licenses" / f"{name}-{version}"
        texts = [(f.name, f.read_text(errors="replace")) for f in sorted(folder.iterdir())] if folder.is_dir() else []
        if not texts:
            sys.exit(f"no license text for {name} {version} in {folder}")
        lines = [f"Source: {url}"]
        if sha != "-":
            lines.append(f"sha256: {sha}")
        sections.append(section(f"{name} {version}", lines, texts))
    return sections


def crate_sections(manifest: str) -> list[str]:
    host = next(
        line.split(": ", 1)[1]
        for line in subprocess.run(["rustc", "-vV"], check=True, capture_output=True, text=True).stdout.splitlines()
        if line.startswith("host: ")
    )
    meta = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", host, "--manifest-path", manifest],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, stack = {root}, [root]
    while stack:
        for dep in nodes[stack.pop()]["deps"]:
            if any(kind["kind"] is None for kind in dep["dep_kinds"]) and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                stack.append(dep["pkg"])
    sections = []
    for pkg in sorted((packages[i] for i in seen if i != root), key=lambda p: (p["name"], p["version"])):
        folder = pathlib.Path(pkg["manifest_path"]).parent
        files = sorted(
            f
            for f in folder.iterdir()
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "UNLICENSE", "NOTICE", "PATENTS"))
        )
        # a crate that bundles C sources (libwebp) carries their license beside them
        files += sorted(f for f in folder.glob("*/COPYING") if f.is_file()) + sorted(f for f in folder.glob("*/PATENTS") if f.is_file())
        texts = [(str(f.relative_to(folder)), f.read_text(errors="replace")) for f in files]
        license_id = pkg.get("license") or "see the license file"
        if not texts:
            texts = [("license", f"License: {license_id} (the crate ships no license file; see its repository)")]
        lines = [f"License: {license_id}", f"Source: https://crates.io/crates/{pkg['name']}/{pkg['version']}"]
        if pkg.get("repository"):
            lines.append(f"Repository: {pkg['repository']}")
        sections.append(section(f"{pkg['name']} {pkg['version']} (Rust crate)", lines, texts))
    return sections


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--libs", type=pathlib.Path, required=True)
    ap.add_argument("--libs-how", default="linked statically into the utilities")
    ap.add_argument("--cargo-manifest", required=True)
    ap.add_argument("--static-glibc", action="store_true")
    args = ap.parse_args()

    out = [
        "Third-party software in this Doppler build\n\n"
        "Doppler itself is licensed under GPL-2.0-or-later (COPYING, COPYING3, AUTHORS); the file\n"
        "SOURCE names its exact source. The components below are distributed with it under their\n"
        "own licenses.\n\n"
        f"Libraries {args.libs_how}:\n\n"
    ]
    out += library_sections(args.libs)
    out.append("Rust crates linked statically into doppler-md and pdftomarkdown:\n\n")
    out += crate_sections(args.cargo_manifest)
    out.append(
        section(
            "GCC runtime libraries (libstdc++, libgcc) and the Rust standard library",
            [
                "Linked statically. libstdc++ and libgcc: GPL-3.0-or-later with the GCC Runtime Library",
                "Exception 3.1 (https://gcc.gnu.org/onlinedocs/libstdc++/manual/license.html).",
                "Rust standard library: MIT OR Apache-2.0 (https://github.com/rust-lang/rust).",
            ],
            [],
        )
    )
    if args.static_glibc:
        out.append(
            section(
                "GNU C Library (glibc)",
                [
                    "doppler-md and pdftomarkdown link glibc statically. License: LGPL-2.1-or-later",
                    "(https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html). It is the glibc of the build",
                    "image (AlmaLinux 8, package glibc-static; source: https://git.almalinux.org/rpms/glibc).",
                    "To relink these two programs against another glibc, build them from the Doppler",
                    "source named in SOURCE: cargo build --release --locked in docslurp/doppler-md.",
                ],
                [],
            )
        )
    sys.stdout.write("".join(out))


if __name__ == "__main__":
    main()
