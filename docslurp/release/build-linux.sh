#!/usr/bin/env bash
# Builds the portable Linux release tarball for this machine's architecture, in the old-glibc
# build image (Dockerfile.build). Used by .github/workflows/release.yml and runnable locally:
#
#   docslurp/release/build-linux.sh VERSION [OUT_DIR]
#
# Writes OUT_DIR/doppler-VERSION-linux-<arch>.tar.gz (OUT_DIR defaults to dist/ in the checkout)
# and, with THIRD_PARTY_SRC=1, OUT_DIR/doppler-VERSION-third-party-src.tar.gz: the library source
# tarballs and the vendored Rust crates that are linked into the binaries.
#
# DOPPLER_RELEASE_WORK is the scratch directory (default: ${TMPDIR:-/tmp}/doppler-release-<arch>).
# The static libraries built there are reused until build-deps.sh or the build image changes.
# Needs docker; the container runs as the calling user, unprivileged.
set -euo pipefail

VERSION="${1:?usage: build-linux.sh VERSION [OUT_DIR]}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="$(mkdir -p "${2:-$ROOT/dist}" && cd "${2:-$ROOT/dist}" && pwd)"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64)
    BASE="quay.io/pypa/manylinux_2_28_x86_64:2026.11.27-1@sha256:138aa47510791068def4919c447e639cbcf5b40ccd70950015782bfda3f0503f"
    RUSTUP_SHA256="20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c"
    ;;
  aarch64 | arm64)
    ARCH=aarch64
    BASE="quay.io/pypa/manylinux_2_28_aarch64:2026.11.27-1@sha256:e54f92a88be36c7a085264875afa7d21251f20dd9dccc9e2fbddaa554f45ba82"
    RUSTUP_SHA256="e3853c5a252fca15252d07cb23a1bdd9377a8c6f3efa01531109281ae47f841c"
    ;;
  *)
    echo "unsupported architecture $ARCH" >&2
    exit 2
    ;;
esac
WORK="${DOPPLER_RELEASE_WORK:-${TMPDIR:-/tmp}/doppler-release-$ARCH}"
mkdir -p "$WORK"
WORK="$(cd "$WORK" && pwd)"
IMAGE="doppler-release-build:$ARCH"
COMMIT="$(git -C "$ROOT" rev-parse HEAD)"

docker build -f "$ROOT/docslurp/release/Dockerfile.build" --build-arg BASE="$BASE" \
  --build-arg RUSTUP_SHA256="$RUSTUP_SHA256" -t "$IMAGE" "$ROOT/docslurp/release"

# The source is mounted read-only: everything is written under WORK and OUT_DIR.
run() {
  docker run --rm --user "$(id -u):$(id -g)" -e HOME=/work/home -e CARGO_HOME=/work/cargo-home \
    -e DEPS_PREFIX=/work/prefix -e DOPPLER_COMMIT="$COMMIT" -e DOPPLER_REPO_URL \
    -v "$ROOT":/src:ro -v "$WORK":/work -v "$OUT_DIR":/out "$IMAGE" "$@"
}
mkdir -p "$WORK/home" "$WORK/cargo-home"

STAMP="$(cat "$ROOT/docslurp/release/build-deps.sh" "$ROOT/docslurp/release/Dockerfile.build" | sha256sum | cut -d' ' -f1)-$BASE"
if [[ "$(cat "$WORK/prefix/.stamp" 2>/dev/null)" != "$STAMP" ]]; then
  rm -rf "$WORK/prefix" "$WORK/deps-build"
  run bash /src/docslurp/release/build-deps.sh /work/prefix /work/downloads /work/deps-build
  echo "$STAMP" > "$WORK/prefix/.stamp"
fi

run bash /src/docslurp/release/build-tarball.sh "$VERSION" "linux-$ARCH" /out /work/build

if [[ "${THIRD_PARTY_SRC:-}" == 1 ]]; then
  NAME="doppler-$VERSION-third-party-src"
  rm -rf "${WORK:?}/$NAME" && mkdir -p "$WORK/$NAME/libraries"
  # exactly the tarballs the pinned list names (the directory may hold older downloads)
  cut -f3 "$WORK/prefix/SOURCES.tsv" | while read -r file; do cp "$WORK/downloads/$file" "$WORK/$NAME/libraries/"; done
  cp "$WORK/prefix/SOURCES.tsv" "$WORK/$NAME/libraries/SOURCES.tsv"
  run bash -c "cd /src/docslurp/doppler-md && cargo vendor --locked --versioned-dirs /work/$NAME/rust-crates >/dev/null"
  cat > "$WORK/$NAME/README" <<EOF
Third-party sources for the Doppler $VERSION Linux binaries.

libraries/    the source tarballs and applied patches of the statically linked libraries, as
              downloaded for the build; SOURCES.tsv lists name, version, file, URL and sha256.
              docslurp/release/build-deps.sh in the Doppler source builds them.
rust-crates/  the crates.io packages doppler-md and pdftomarkdown are built from (cargo vendor
              of docslurp/doppler-md/Cargo.lock).

Doppler's own source is doppler-$VERSION-src.tar.gz on the same release.
EOF
  tar -C "$WORK" --owner=0 --group=0 --numeric-owner -czf "$OUT_DIR/$NAME.tar.gz" "$NAME"
  echo "$OUT_DIR/$NAME.tar.gz"
fi
