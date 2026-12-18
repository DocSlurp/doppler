#!/usr/bin/env bash
# Builds the libraries the Linux release binaries link statically, from pinned source tarballs
# (sha256-verified), into PREFIX. Runs inside the build image (Dockerfile.build); called by
# build-linux.sh.
#
#   build-deps.sh PREFIX DOWNLOADS WORK
#
# PREFIX     install prefix (lib/*.a, include/, licenses/<name>-<version>/, SOURCES.tsv)
# DOWNLOADS  where the source tarballs are kept (reused when present; they also go into the
#            third-party source archive published with a release)
# WORK       scratch build directory
#
# Static, position-independent, no optional codecs: only what the PDF utilities use.
set -euo pipefail

# curl to a file, tried up to six times: the build image's curl is too old for --retry-all-errors, and --retry alone
# does not retry a dropped TLS connection. Every download is checked against a pinned sha256 afterwards.
download() {
  local out="$1" url="$2" try
  for try in 1 2 3 4 5 6; do
    if curl -fsSL --retry 3 -o "$out" "$url"; then return 0; fi
    echo "download failed (try $try of 6): $url" >&2
    sleep $((try * 5))
  done
  return 1
}

PREFIX="$1"
DOWNLOADS="$2"
WORK="$3"
RELEASE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mkdir -p "$PREFIX/lib" "$PREFIX/include" "$PREFIX/licenses" "$DOWNLOADS" "$WORK"
JOBS="$(nproc)"

# name version file url sha256
SOURCES=(
  "zlib 1.4 zlib-1.4.tar.xz https://github.com/madler/zlib/releases/download/v1.4/zlib-1.4.tar.xz 4f11c512053d7bab8d9e9b89bde3575add3e4c50a383b42ef6cb837035fc5a7c"
  "libpng 1.6.59 libpng-1.6.59.tar.xz https://download.sourceforge.net/libpng/libpng-1.6.59.tar.xz d80dd2a38a37f803cb9b6ac7b14bd6e74ddc3b654780a8380bdf93523fdb4389"
  "libjpeg-turbo 3.2.1 libjpeg-turbo-3.2.1.tar.gz https://github.com/libjpeg-turbo/libjpeg-turbo/releases/download/3.2.1/libjpeg-turbo-3.2.1.tar.gz c27ad72a68da151177929aa969ae773a2da5ac2af9ce946079314fdac8cece7f"
  "openjpeg 2.5.4 openjpeg-2.5.4.tar.gz https://github.com/uclouvain/openjpeg/archive/refs/tags/v2.5.4.tar.gz a695fbe19c0165f295a8531b1e4e855cd94d0875d2f88ec4b61080677e27188a"
  "libtiff 4.7.2 tiff-4.7.2.tar.xz https://download.osgeo.org/libtiff/tiff-4.7.2.tar.xz 4996f0c4f93094719b1ca5c6279b20e588773ba8a247533e486416fb662ddb88"
  "lcms2 2.20 lcms2-2.20.tar.gz https://github.com/mm2/Little-CMS/releases/download/lcms2.20/lcms2-2.20.tar.gz 18ff5504fa9cc8a2b1f3591180d90ead16c8a2ea78e530523b46eab70e1ca6b9"
  "expat 2.11.0 expat-2.11.0.tar.xz https://github.com/libexpat/libexpat/releases/download/R_2_11_0/expat-2.11.0.tar.xz 61e7614b602201c28a189dafee78f5bceaee192bbde46a930752ff09cf5542fa"
  "freetype 2.15.0 freetype-2.15.0.tar.xz https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz 93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5"
  "fontconfig 2.16.0 fontconfig-2.16.0.tar.xz https://www.freedesktop.org/software/fontconfig/release/fontconfig-2.16.0.tar.xz 6a33dc555cc9ba8b10caf7695878ef134eeb36d0af366041f639b1da9b6ed220"
  "pixman 0.46.4 pixman-0.46.4.tar.xz https://cairographics.org/releases/pixman-0.46.4.tar.xz a098c33924754ad43f981b740f6d576c70f9ed1006e12221b1845431ebce1239"
  "cairo 1.18.6 cairo-1.18.6.tar.xz https://cairographics.org/releases/cairo-1.18.6.tar.xz 1c767308174337a74694da0f3ec069c271452163a1ef4540964c50c301f157d4"
  "boost 1.92.0 boost-1.92.0-b2-nodocs.tar.xz https://github.com/boostorg/boost/releases/download/boost-1.92.0/boost-1.92.0-b2-nodocs.tar.xz ea7b982002cc9dfbe59b0b217b206f470dc75f3de0bb2973d844118934d82411"
)

# Linux kernel headers (the UAPI headers only; no kernel code is linked). The build image's are
# from Linux 4.18 and its C library's syscall list is as old: with them the confinement code in
# utils/Confine.cc would compile without Landlock and without the seccomp rules for newer
# system calls. kernel_headers installs current ones in PREFIX/kernel-headers/include, together
# with a bits/syscall.h (the C library's SYS_* list) generated from them; build-tarball.sh puts
# that directory first on the include path and checks the result.
KERNEL_VERSION=6.18.65
KERNEL_URL="https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$KERNEL_VERSION.tar.xz"
KERNEL_SHA256=c92606f956f09dc50b5a0e2af9e86763fce27ada1647de97f8d1ac8cfc95801d

kernel_headers() {
  local file="linux-$KERNEL_VERSION.tar.xz" out="$PREFIX/kernel-headers" arch
  case "$(uname -m)" in
    x86_64) arch=x86 ;;
    aarch64) arch=arm64 ;;
    *)
      echo "unsupported architecture $(uname -m)" >&2
      exit 2
      ;;
  esac
  echo "== linux headers $KERNEL_VERSION" >&2
  if [[ ! -f "$DOWNLOADS/$file" ]]; then
    download "$DOWNLOADS/$file.part" "$KERNEL_URL"
    mv "$DOWNLOADS/$file.part" "$DOWNLOADS/$file"
  fi
  echo "$KERNEL_SHA256  $DOWNLOADS/$file" | sha256sum -c --quiet - >&2
  rm -rf "$WORK/linux" "$out" && mkdir -p "$WORK/linux"
  tar -xf "$DOWNLOADS/$file" -C "$WORK/linux" --strip-components=1
  # "make headers" and a copy, not headers_install, which needs rsync
  make -C "$WORK/linux" -s ARCH="$arch" headers >/dev/null
  find "$WORK/linux/usr/include" -type f ! -name '*.h' -delete
  mkdir -p "$out/include"
  cp -a "$WORK/linux/usr/include/." "$out/include/"
  rm -rf "$WORK/linux"
  # SYS_<name> for every __NR_<name> these headers define
  mkdir -p "$out/include/bits"
  {
    echo "/* Generated by docslurp/release/build-deps.sh from Linux $KERNEL_VERSION: SYS_* for every __NR_*. */"
    echo '#include <asm/unistd.h>' | gcc -E -dM -isystem "$out/include" - \
      | sed -n 's/^#define __NR_\([a-z0-9_]*\) .*/\1/p' | sort -u \
      | while read -r call; do printf '#ifdef __NR_%s\n# define SYS_%s __NR_%s\n#endif\n' "$call" "$call" "$call"; done
  } > "$out/include/bits/syscall.h"
  grep -q 'define SYS_landlock_restrict_self' "$out/include/bits/syscall.h"
  echo "$KERNEL_VERSION" > "$out/VERSION"
}
kernel_headers

export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"
export CFLAGS="-O2 -fPIC"
export CXXFLAGS="-O2 -fPIC"

: > "$PREFIX/SOURCES.tsv"

# Downloads (or reuses) and verifies a source, unpacks it and prints the source directory.
fetch() {
  local name="$1" version="$2" file="$3" url="$4" sha="$5"
  if [[ ! -f "$DOWNLOADS/$file" ]]; then
    download "$DOWNLOADS/$file.part" "$url"
    mv "$DOWNLOADS/$file.part" "$DOWNLOADS/$file"
  fi
  echo "$sha  $DOWNLOADS/$file" | sha256sum -c --quiet - >&2
  rm -rf "${WORK:?}/$name" && mkdir -p "$WORK/$name"
  tar -xf "$DOWNLOADS/$file" -C "$WORK/$name" --strip-components=1
  printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$version" "$file" "$url" "$sha" >> "$PREFIX/SOURCES.tsv"
  echo "$WORK/$name"
}

# Copies a library's license files (paths relative to its source directory).
licenses() {
  local name="$1" version="$2" src="$3"
  shift 3
  mkdir -p "$PREFIX/licenses/$name-$version"
  local f
  for f in "$@"; do
    cp "$src/$f" "$PREFIX/licenses/$name-$version/$(echo "$f" | tr / _)"
  done
}

cmake_build() {
  local src="$1"
  shift
  cmake -S "$src" -B "$src/_build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_INSTALL_PREFIX="$PREFIX" -DCMAKE_INSTALL_LIBDIR=lib \
    -DCMAKE_PREFIX_PATH="$PREFIX" "$@" >/dev/null
  cmake --build "$src/_build" -j"$JOBS" >/dev/null
  cmake --install "$src/_build" >/dev/null
}

meson_build() {
  local src="$1"
  shift
  meson setup "$src/_build" "$src" --buildtype=release --default-library=static --prefix="$PREFIX" --libdir=lib \
    -Db_staticpic=true "$@" >/dev/null
  meson compile -C "$src/_build" >/dev/null
}

for entry in "${SOURCES[@]}"; do
  read -r name version file url sha <<< "$entry"
  echo "== $name $version" >&2
  src="$(fetch "$name" "$version" "$file" "$url" "$sha")"
  case "$name" in
    zlib)
      cmake_build "$src" -DZLIB_BUILD_SHARED=OFF -DZLIB_BUILD_TESTING=OFF
      licenses "$name" "$version" "$src" LICENSE
      ;;
    libpng)
      cmake_build "$src" -DPNG_SHARED=OFF -DPNG_STATIC=ON -DPNG_TESTS=OFF -DPNG_TOOLS=OFF
      licenses "$name" "$version" "$src" LICENSE
      ;;
    libjpeg-turbo)
      cmake_build "$src" -DENABLE_SHARED=OFF -DENABLE_STATIC=ON -DWITH_TURBOJPEG=OFF -DWITH_TOOLS=OFF -DWITH_TESTS=OFF \
        -DREQUIRE_SIMD=ON
      licenses "$name" "$version" "$src" LICENSE.md
      ;;
    openjpeg)
      # Upstream PR1621 production bounds-check; public merge2026-02-10.
      openjpeg_patch="$RELEASE_DIR/patches/openjpeg-OSV-2025-219.patch"
      echo "f03c0da3e0ec681f1d2ea9158b1190aa3af076b856fe0088f268174e0f93a146  $openjpeg_patch" | sha256sum -c --quiet - >&2
      cp "$openjpeg_patch" "$DOWNLOADS/openjpeg-OSV-2025-219.patch"
      patch --batch --fuzz=0 --directory="$src" -p1 < "$openjpeg_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "openjpeg-patch" "OSV-2025-219" \
        "openjpeg-OSV-2025-219.patch" \
        "https://github.com/uclouvain/openjpeg/commit/91d08b11a72764f6d199f32fa0c1b1abd4edc2ad.diff" \
        "f03c0da3e0ec681f1d2ea9158b1190aa3af076b856fe0088f268174e0f93a146" >> "$PREFIX/SOURCES.tsv"
      cmake_build "$src" -DBUILD_CODEC=OFF -DBUILD_JPIP=OFF -DBUILD_JPIP_SERVER=OFF -DBUILD_TESTING=OFF -DBUILD_STATIC_LIBS=ON
      licenses "$name" "$version" "$src" LICENSE
      ;;
    libtiff)
      cmake_build "$src" -Dtiff-tools=OFF -Dtiff-tests=OFF -Dtiff-docs=OFF -Dtiff-contrib=OFF \
        -Dlzma=OFF -Dzstd=OFF -Dwebp=OFF -Djbig=OFF -Dlerc=OFF -Dlibdeflate=OFF -Dzlib=ON -Djpeg=ON
      licenses "$name" "$version" "$src" LICENSE.md
      ;;
    lcms2)
      (cd "$src" && ./configure --prefix="$PREFIX" --libdir="$PREFIX/lib" --disable-shared --enable-static --with-pic \
        --without-jpeg --without-tiff --without-zlib >/dev/null && make -j"$JOBS" >/dev/null && make install >/dev/null)
      licenses "$name" "$version" "$src" LICENSE
      ;;
    expat)
      # Backport upstream PR1537 (public merge2026-11-30): CVE-2026-137992.
      # Preserve the exact applied patch alongside the original source archive.
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-137992.patch"
      echo "9391b67e603ec4e67f082b7cc3ffac93c42ab583f8df7ba51c992f720012e4c3  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-137992.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-137992" \
        "expat-CVE-2026-137992.patch" \
        "https://github.com/libexpat/libexpat/commit/accaab524822d6191bc2ddbeeb7f01e0a56c37fc.diff" \
        "9391b67e603ec4e67f082b7cc3ffac93c42ab583f8df7ba51c992f720012e4c3" >> "$PREFIX/SOURCES.tsv"
      # PR1535/1545 public merge2026-12-02; 24-hour clearing period completed.
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-141595.patch"
      echo "8391da062d69f9ace0ea8925a676f1f02adff0933219d2b5c506a2ea16545873  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-141595.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-141595" \
        "expat-CVE-2026-141595.patch" \
        "https://github.com/libexpat/libexpat/commit/d6febd894fd9e1df62af203d16bd478f7e7e50b4.diff" \
        "8391da062d69f9ace0ea8925a676f1f02adff0933219d2b5c506a2ea16545873" >> "$PREFIX/SOURCES.tsv"
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-141596.patch"
      echo "e5d258e610416fa9dd8360e3903ded88e4b8c037d8ad14915407edaa8852c1ce  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-141596.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-141596" \
        "expat-CVE-2026-141596.patch" \
        "https://github.com/libexpat/libexpat/commit/c878885fe8fbee8b63ab2d7068be70c83cd7f1b4.diff" \
        "e5d258e610416fa9dd8360e3903ded88e4b8c037d8ad14915407edaa8852c1ce" >> "$PREFIX/SOURCES.tsv"
      # Production-only upstream Expat PR 1558.
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-154165-pr1558.patch"
      echo "3602ce57b7ec2801f783b8587099b8e4f930806c0e80b9552faab20640c87f18  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-154165-pr1558.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-154165" \
        "expat-CVE-2026-154165-pr1558.patch" "https://github.com/libexpat/libexpat/compare/d404b2f87c2e62c2185cc23f93db86deb5f888a0...c50efcc773af493b39721dd8c05c61b6e7810f60" "3602ce57b7ec2801f783b8587099b8e4f930806c0e80b9552faab20640c87f18" >> "$PREFIX/SOURCES.tsv"
      # Production-only upstream Expat PR 1582.
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-154165-pr1582.patch"
      echo "a1adf8a8bd85954cc9d992036aa6419ae4090b3964f7008d557d8ca1c6f63c12  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-154165-pr1582.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-154165" \
        "expat-CVE-2026-154165-pr1582.patch" "https://github.com/libexpat/libexpat/compare/28488cf1dfbf09362a2870a7ad1f1babe658e29a...91590ace724e796cb177e1c14051ff937bc1c2ae" "a1adf8a8bd85954cc9d992036aa6419ae4090b3964f7008d557d8ca1c6f63c12" >> "$PREFIX/SOURCES.tsv"
      # Production-only upstream Expat PR 1575.
      expat_patch="$RELEASE_DIR/patches/expat-CVE-2026-154165-pr1575-2.11.0.patch"
      echo "d9cf3617293d3e5fbd1d6314459e8451a6b184adbe30bdb84d6c2eb5cb39a067  $expat_patch" | sha256sum -c --quiet - >&2
      cp "$expat_patch" "$DOWNLOADS/expat-CVE-2026-154165-pr1575-2.11.0.patch"
      patch --batch --fuzz=0 --directory="$src" -p2 < "$expat_patch" >&2
      printf '%s\t%s\t%s\t%s\t%s\n' "expat-patch" "CVE-2026-154165" \
        "expat-CVE-2026-154165-pr1575-2.11.0.patch" "https://github.com/libexpat/libexpat/compare/73f12070d181152497ecd0678367113fe6e7c1d0...d2fde09e5503f8ff70750f92f37292be2748b15c" "d9cf3617293d3e5fbd1d6314459e8451a6b184adbe30bdb84d6c2eb5cb39a067" >> "$PREFIX/SOURCES.tsv"
      cmake_build "$src" -DEXPAT_SHARED_LIBS=OFF -DEXPAT_BUILD_TOOLS=OFF -DEXPAT_BUILD_EXAMPLES=OFF \
        -DEXPAT_BUILD_TESTS=OFF -DEXPAT_BUILD_DOCS=OFF
      licenses "$name" "$version" "$src" COPYING
      ;;
    freetype)
      cmake_build "$src" -DFT_REQUIRE_ZLIB=ON -DFT_REQUIRE_PNG=ON -DFT_DISABLE_HARFBUZZ=ON -DFT_DISABLE_BROTLI=ON \
        -DFT_DISABLE_BZIP2=ON
      # FreeType is used under the FreeType License (FTL); GPLv2.TXT is its alternative.
      licenses "$name" "$version" "$src" LICENSE.TXT docs/FTL.TXT
      ;;
    fontconfig)
      # Reads the system's configuration, fonts and caches. Installed through DESTDIR because
      # its configuration directory is outside PREFIX.
      meson_build "$src" --sysconfdir=/etc --localstatedir=/var -Ddoc=disabled -Dtests=disabled -Dtools=disabled \
        -Dnls=disabled -Dcache-build=disabled -Ddefault-fonts-dirs=/usr/share/fonts,/usr/local/share/fonts
      DESTDIR="$src/_stage" meson install -C "$src/_build" >/dev/null
      cp -a "$src/_stage$PREFIX/lib/." "$PREFIX/lib/"
      cp -a "$src/_stage$PREFIX/include/." "$PREFIX/include/"
      licenses "$name" "$version" "$src" COPYING
      ;;
    pixman)
      meson_build "$src" -Dtests=disabled -Ddemos=disabled -Dgtk=disabled -Dlibpng=disabled -Dopenmp=disabled
      meson install -C "$src/_build" >/dev/null
      licenses "$name" "$version" "$src" COPYING
      ;;
    cairo)
      meson_build "$src" -Dtests=disabled -Dxlib=disabled -Dxcb=disabled -Dglib=disabled -Dspectre=disabled \
        -Dsymbol-lookup=disabled -Dquartz=disabled -Ddwrite=disabled -Dlzo=disabled -Dgtk_doc=false \
        -Dzlib=enabled -Dpng=enabled -Dfreetype=enabled -Dfontconfig=enabled
      meson install -C "$src/_build" >/dev/null
      licenses "$name" "$version" "$src" COPYING COPYING-LGPL-2.1 COPYING-MPL-1.1
      ;;
    boost)
      # Headers only (Splash uses boost::container::small_vector).
      (cd "$src" && ./bootstrap.sh --prefix="$PREFIX" >/dev/null && ./b2 -d0 --prefix="$PREFIX" --libdir="$PREFIX/lib" \
        --with-headers install >/dev/null)
      licenses "$name" "$version" "$src" LICENSE_1_0.txt
      ;;
  esac
  rm -rf "$src"
done
echo "static libraries installed in $PREFIX" >&2
