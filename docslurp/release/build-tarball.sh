#!/usr/bin/env bash
# Builds Doppler's utilities and the Rust tools and packs the release tarball
# doppler-<version>-<target>.tar.gz (top folder doppler-<version>-<target>/).
#
#   build-tarball.sh VERSION TARGET OUT_DIR WORK_DIR
#
# TARGET is linux-x86_64, linux-aarch64 or macos-arm64 and must match the machine: nothing is
# cross-compiled.
#
# Linux: run inside the build image through build-linux.sh, with DEPS_PREFIX set to the static
# libraries from build-deps.sh. Poppler and every library except glibc are linked statically, so
# a distribution's libpoppler can never be loaded in place of the fork's.
#
# macOS: run on the machine, with the Homebrew packages release.yml installs. Poppler is linked
# statically; the Homebrew libraries are copied into lib/ and found through
# @loader_path/../lib.
set -euo pipefail

VERSION="$1"
TARGET="$2"
OUT_DIR="$3"
WORK="$4"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
REPO_URL="${DOPPLER_REPO_URL:-https://github.com/DocSlurp/doppler}"
NAME="doppler-$VERSION-$TARGET"
STAGE="$WORK/$NAME"
# Every tool a release must contain; the build fails if one is missing.
REQUIRED_TOOLS=(pdftotext pdfinfo pdftoppm pdfimages pdfregions pdfpagecount pdfpagefacts pdftohtml pdfseparate pdfunite
  doppler-md pdftomarkdown)

COMMIT="${DOPPLER_COMMIT:-$(git -C "$ROOT" rev-parse HEAD)}"
[[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || { echo "cannot tell the source commit (set DOPPLER_COMMIT)" >&2; exit 1; }

mkdir -p "$OUT_DIR" "$WORK"
rm -rf "$STAGE" "$WORK/install"
mkdir -p "$STAGE/bin"

CMAKE_ARGS=(
  -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF
  -DCMAKE_INSTALL_PREFIX=/usr/local -DPOPPLER_DATADIR=/usr/share/poppler
  -DENABLE_QT5=OFF -DENABLE_QT6=OFF -DENABLE_GLIB=OFF -DENABLE_GOBJECT_INTROSPECTION=OFF
  -DENABLE_CPP=OFF -DENABLE_NSS3=OFF -DENABLE_GPGME=OFF -DENABLE_LIBCURL=OFF
  -DENABLE_BROTLI=OFF -DENABLE_HARFBUZZ=OFF -DBUILD_GTK_TESTS=OFF -DBUILD_MANUAL_TESTS=OFF
  -DBUILD_CPP_TESTS=OFF -DENABLE_UNSTABLE_API_ABI_HEADERS=OFF -DRUN_GPERF_IF_PRESENT=OFF
)

case "$TARGET" in
  linux-*)
    : "${DEPS_PREFIX:?set DEPS_PREFIX to the prefix build-deps.sh installed}"
    export PKG_CONFIG_LIBDIR="$DEPS_PREFIX/lib/pkgconfig"
    # Static libraries carry no dependency information for the linker, and cairo and fontconfig
    # are found without the libraries they depend on in turn: name the whole set once more at the end of
    # every link line. Only the objects a program uses are linked in.
    STATIC_LIBS="-L$DEPS_PREFIX/lib -Wl,--start-group -lcairo -lpixman-1 -lfontconfig -lexpat -lfreetype -ltiff -ljpeg -lopenjp2 -llcms2 -lpng16 -lz -Wl,--end-group -lpthread -lm -ldl"
    # Current kernel headers before the build image's old ones (see build-deps.sh), and proof
    # that the confinement code (utils/Confine.cc) will see everything it tests with #ifdef:
    # a release must never be built with a quietly smaller sandbox.
    KERNEL_INCLUDE="$DEPS_PREFIX/kernel-headers/include"
    g++ -isystem "$KERNEL_INCLUDE" -fsyntax-only -x c++ - <<'CHECK'
#include <linux/landlock.h>
#include <linux/seccomp.h>
#include <sys/syscall.h>
#if !defined(SYS_landlock_create_ruleset) || !defined(SYS_landlock_add_rule) || !defined(SYS_landlock_restrict_self)
#    error "Landlock system calls are not defined"
#endif
#if !defined(LANDLOCK_ACCESS_FS_REFER) || !defined(LANDLOCK_ACCESS_FS_TRUNCATE) || !defined(LANDLOCK_ACCESS_FS_IOCTL_DEV) \
        || !defined(LANDLOCK_ACCESS_NET_BIND_TCP) || !defined(LANDLOCK_SCOPE_SIGNAL)
#    error "Landlock access rights are missing from the kernel headers"
#endif
#if !defined(SYS_openat2) || !defined(SYS_clone3) || !defined(SYS_close_range) || !defined(SYS_io_uring_setup) \
        || !defined(SYS_pidfd_open) || !defined(SYS_pidfd_send_signal) || !defined(SYS_pidfd_getfd) \
        || !defined(SYS_fchmodat2) || !defined(SYS_setxattrat) || !defined(SYS_removexattrat) || !defined(SYS_file_setattr)
#    error "newer system calls are not defined"
#endif
CHECK
    CMAKE_ARGS+=(
      -DCMAKE_PREFIX_PATH="$DEPS_PREFIX"
      -DCMAKE_C_FLAGS="-isystem $KERNEL_INCLUDE -ffunction-sections -fdata-sections"
      -DCMAKE_CXX_FLAGS="-isystem $KERNEL_INCLUDE -ffunction-sections -fdata-sections"
      -DCAIRO_INCLUDE_DIRS="$DEPS_PREFIX/include/cairo" -DCAIRO_LIBRARIES="$DEPS_PREFIX/lib/libcairo.a"
      -DCMAKE_EXE_LINKER_FLAGS="-static-libstdc++ -static-libgcc -Wl,--gc-sections"
      -DCMAKE_CXX_STANDARD_LIBRARIES="$STATIC_LIBS"
    )
    ;;
  macos-*)
    BREW_PREFIX="$(brew --prefix)"
    CMAKE_ARGS+=(-DCMAKE_PREFIX_PATH="$BREW_PREFIX")
    ;;
  *)
    echo "unknown target $TARGET" >&2
    exit 2
    ;;
esac

cmake -S "$ROOT" -B "$WORK/build" "${CMAKE_ARGS[@]}"
cmake --build "$WORK/build" -j"$(getconf _NPROCESSORS_ONLN)"
DESTDIR="$WORK/install" cmake --install "$WORK/build" >/dev/null
cp "$WORK/install/usr/local/bin/"* "$STAGE/bin/"

# From the crate's directory, so cargo reads its .cargo/config.toml.
# The crate links glibc statically (.cargo/config.toml). On aarch64 the release's glibc 2.28 cannot: its libc.a and
# libpthread.a define the same symbols and the link fails. There the two programs link glibc dynamically, like the
# C++ utilities beside them, and load libgcc_s; RUSTFLAGS replaces the crate's setting.
RUST_LINK=()
if [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = aarch64 ]; then RUST_LINK=(env "RUSTFLAGS=-C target-feature=-crt-static"); fi
(cd "$ROOT/docslurp/doppler-md" && CARGO_TARGET_DIR="$WORK/cargo-target" "${RUST_LINK[@]}" cargo build --release --locked)
cp "$WORK/cargo-target/release/doppler-md" "$WORK/cargo-target/release/pdftomarkdown" "$STAGE/bin/"

for tool in "${REQUIRED_TOOLS[@]}"; do
  [[ -x "$STAGE/bin/$tool" ]] || { echo "missing from the build: $tool" >&2; exit 1; }
done

NOTICE_ARGS=()
case "$TARGET" in
  linux-*)
    strip "$STAGE/bin/"*
    LIBS_PREFIX="$DEPS_PREFIX"
    # glibc is linked statically into the two Rust programs, except on aarch64 (see the cargo build above)
    [ "$(uname -m)" = aarch64 ] || NOTICE_ARGS+=(--static-glibc)
    # Nothing but glibc may be needed at run time (and libgcc_s, which the dynamically linked Rust programs on
    # aarch64 load; it is part of every glibc system's base install).
    for exe in "$STAGE/bin/"*; do
      needed="$(readelf -d "$exe" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | grep -Ev '^(libc|libm|libdl|libpthread|librt|libgcc_s|ld-linux-[a-z0-9-]+)\.so\.[0-9]+$' || true)"
      [[ -z "$needed" ]] || { echo "$exe needs shared libraries that are not glibc: $needed" >&2; exit 1; }
    done
    ;;
  macos-*)
    strip -x "$STAGE/bin/"*
    mkdir -p "$STAGE/lib"
    FIX=()
    for exe in "$STAGE/bin/"*; do FIX+=(-x "$exe"); done
    # Copies every non-system library the programs load into lib/ and rewrites the load paths.
    dylibbundler -b -cd -of -d "$STAGE/lib" -p "@loader_path/../lib" "${FIX[@]}" >/dev/null
    # Which Homebrew keg each bundled library came from, with its license files.
    LIBS_PREFIX="$WORK/bundled"
    rm -rf "$LIBS_PREFIX" && mkdir -p "$LIBS_PREFIX/licenses"
    : > "$LIBS_PREFIX/SOURCES.tsv"
    for lib in "$STAGE/lib/"*.dylib; do
      original="$(find -L "$BREW_PREFIX/opt" -maxdepth 3 -path '*/lib/*' -name "$(basename "$lib")" -print -quit)"
      [[ -n "$original" ]] || { echo "cannot find the Homebrew keg of $(basename "$lib")" >&2; exit 1; }
      keg="$(cd "$(dirname "$(realpath "$original")")/.." && pwd)"
      formula="$(basename "$(dirname "$keg")")"
      formula_version="$(basename "$keg")"
      [[ -d "$LIBS_PREFIX/licenses/$formula-$formula_version" ]] && continue
      mkdir -p "$LIBS_PREFIX/licenses/$formula-$formula_version"
      find "$keg" -maxdepth 1 -type f \( -iname 'LICEN[SC]E*' -o -iname 'COPYING*' -o -iname 'COPYRIGHT*' -o -iname 'NOTICE*' \) \
        -exec cp {} "$LIBS_PREFIX/licenses/$formula-$formula_version/" \;
      printf '%s\t%s\t%s\t%s\t%s\n' "$formula" "$formula_version" "-" "https://formulae.brew.sh/formula/$formula (Homebrew bottle; the formula names the upstream source)" "-" >> "$LIBS_PREFIX/SOURCES.tsv"
    done
    NOTICE_ARGS+=(--libs-how "bundled in lib/ (shared libraries from Homebrew)")
    # Editing load paths invalidates signatures; Apple silicon runs only signed code.
    codesign --force --sign - "$STAGE/lib/"*.dylib "$STAGE/bin/"*
    # Nothing may still point into Homebrew: only system libraries and lib/ are loaded.
    for file in "$STAGE/bin/"* "$STAGE/lib/"*.dylib; do
      outside="$(otool -L "$file" | tail -n +2 | awk '{print $1}' | grep -Ev '^(/usr/lib/|/System/|@loader_path/|@rpath/)' || true)"
      [[ -z "$outside" ]] || { echo "$file loads libraries from outside the tarball: $outside" >&2; exit 1; }
    done
    ;;
esac

cp "$ROOT/COPYING" "$ROOT/COPYING3" "$ROOT/AUTHORS" "$STAGE/"
python3 "$ROOT/docslurp/release/third-party-notices.py" --libs "$LIBS_PREFIX" \
  --cargo-manifest "$ROOT/docslurp/doppler-md/Cargo.toml" "${NOTICE_ARGS[@]}" > "$STAGE/THIRD-PARTY-NOTICES"
cat > "$STAGE/SOURCE" <<EOF
Doppler $VERSION ($TARGET), licensed under GPL-2.0-or-later (see COPYING).

Built from commit $COMMIT
  $REPO_URL/tree/$COMMIT

Complete corresponding source, published with these binaries on the same release:
  $REPO_URL/releases/download/v$VERSION/doppler-$VERSION-src.tar.gz
Sources of the libraries linked statically into the Linux binaries, as downloaded for this
build (THIRD-PARTY-NOTICES lists them):
  $REPO_URL/releases/download/v$VERSION/doppler-$VERSION-third-party-src.tar.gz

The build is docslurp/release/ in the source: build-linux.sh (Linux) and build-tarball.sh.
EOF
cat > "$STAGE/README" <<EOF
Doppler $VERSION ($TARGET): PDF text, Markdown and page-image tools.

  bin/pdftomarkdown FILE.pdf > FILE.md

Run the programs from bin/ where they are, or put bin/ on PATH; keep the folder together
(pdftomarkdown runs the pdftotext beside it). Documentation, runtime requirements and the
source: $REPO_URL (DOCSLURP.md, "Releases and installing").
EOF

case "$TARGET" in
  linux-*) tar -C "$WORK" --owner=0 --group=0 --numeric-owner -czf "$OUT_DIR/$NAME.tar.gz" "$NAME" ;;
  macos-*) tar -C "$WORK" --uid 0 --gid 0 -czf "$OUT_DIR/$NAME.tar.gz" "$NAME" ;;
esac
echo "$OUT_DIR/$NAME.tar.gz"
