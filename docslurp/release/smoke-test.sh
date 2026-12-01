#!/bin/sh
# Smoke test of a release tarball (or of its unpacked top folder) on the machine or container it
# runs in. POSIX sh and coreutils only, so it runs in a bare distribution image.
#
#   smoke-test.sh doppler-<version>-<target>.tar.gz|DIR FILE.pdf
#
# Runs every program from an unrelated directory with an empty environment (no
# LD_LIBRARY_PATH, no PDFTOTEXT), converts FILE.pdf to Markdown and renders its first page.
set -eu

ARTIFACT="$1"
PDF="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT

if [ -d "$ARTIFACT" ]; then
  TOP="$(cd "$ARTIFACT" && pwd)"
else
  mkdir "$SCRATCH/unpacked"
  tar -xzf "$ARTIFACT" -C "$SCRATCH/unpacked"
  TOP="$SCRATCH/unpacked/$(ls "$SCRATCH/unpacked")"
fi
BIN="$TOP/bin"
fail() {
  echo "smoke test failed: $*" >&2
  exit 1
}
# an empty environment; PATH without the release, so nothing is found by accident
clean() { env -i PATH=/usr/bin:/bin HOME="$SCRATCH" "$@"; }

for f in COPYING COPYING3 AUTHORS SOURCE THIRD-PARTY-NOTICES; do
  [ -s "$TOP/$f" ] || fail "$f is missing"
done
for tool in pdftotext pdfinfo pdftoppm pdfimages pdfregions pdfpagecount doppler-md pdftomarkdown; do
  [ -x "$BIN/$tool" ] || fail "bin/$tool is missing"
done

cd /
clean "$BIN/pdftotext" -v 2> "$SCRATCH/version" || fail "pdftotext -v exited $?"
grep -q '^pdftotext version' "$SCRATCH/version" || fail "pdftotext -v printed no version"
cat "$SCRATCH/version"
for tool in pdfinfo pdftoppm pdfimages pdfregions pdfpagecount; do
  clean "$BIN/$tool" -v > /dev/null 2>&1 || fail "$tool -v exited $?"
done

clean "$BIN/pdftomarkdown" "$PDF" > "$SCRATCH/out.md" || fail "pdftomarkdown exited $?"
grep -q '[[:alnum:]]' "$SCRATCH/out.md" || fail "pdftomarkdown wrote no Markdown"
echo "pdftomarkdown: $(wc -c < "$SCRATCH/out.md") bytes of Markdown; first lines:"
head -n 5 "$SCRATCH/out.md"

# the filter on its own, fed by the pdftotext beside it
clean "$BIN/pdftotext" -q -bbox-layout -wordmeta -rules -annots "$PDF" - | clean "$BIN/doppler-md" > "$SCRATCH/pipe.md" \
  || fail "pdftotext | doppler-md failed"
grep -q '[[:alnum:]]' "$SCRATCH/pipe.md" || fail "doppler-md wrote no Markdown"

[ "$(clean "$BIN/pdfpagecount" "$PDF")" -ge 1 ] || fail "pdfpagecount counted no pages"
clean "$BIN/pdfinfo" "$PDF" > /dev/null || fail "pdfinfo exited $?"
clean "$BIN/pdftoppm" -f 1 -l 1 -r 40 -png "$PDF" "$SCRATCH/page" || fail "pdftoppm exited $?"
[ -n "$(find "$SCRATCH" -name 'page*.png' -size +0)" ] || fail "pdftoppm wrote no image"

# pdftomarkdown away from its pdftotext must refuse, and say where releases are, even with a
# pdftotext on PATH
mkdir "$SCRATCH/alone"
cp "$BIN/pdftomarkdown" "$SCRATCH/alone/"
if env -i PATH="$BIN:/usr/bin:/bin" "$SCRATCH/alone/pdftomarkdown" "$PDF" > "$SCRATCH/alone.md" 2> "$SCRATCH/alone.err"; then
  fail "pdftomarkdown ran without Doppler's pdftotext beside it"
fi
[ ! -s "$SCRATCH/alone.md" ] || fail "pdftomarkdown wrote Markdown without Doppler's pdftotext beside it"
grep -q 'github.com/DocSlurp/doppler/releases' "$SCRATCH/alone.err" || fail "the error does not name the release download"

echo "smoke test passed: $(basename "$TOP")"
