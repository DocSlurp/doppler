#!/bin/bash -eu
# ClusterFuzzLite build of the DocSlurp harnesses: the C++ ones in fuzz/ (CMake, DOPPLER_FUZZ=ON,
# sanitizers and engine from $CFLAGS and $LIB_FUZZING_ENGINE) and the doppler-md cargo-fuzz
# targets (docslurp/doppler-md/fuzz), each with its seed corpus, options and dictionary.

BUILD=$WORK/build
HARNESSES="pagecount_fuzzer pagefacts_basic_fuzzer pagefacts_full_fuzzer pdftotext_layout_fuzzer fontrecovery_fuzzer scancopy_fuzzer"

cmake -S "$SRC/doppler" -B "$BUILD" -G Ninja -DCMAKE_BUILD_TYPE= \
  -DDOPPLER_FUZZ=ON -DDOPPLER_FUZZ_SANITIZERS= -DDOPPLER_FUZZ_ENGINE="$LIB_FUZZING_ENGINE" \
  -DBUILD_SHARED_LIBS=OFF \
  -DENABLE_QT5=OFF -DENABLE_QT6=OFF -DENABLE_GLIB=OFF -DENABLE_GOBJECT_INTROSPECTION=OFF \
  -DENABLE_CPP=OFF -DENABLE_BOOST=OFF -DENABLE_NSS3=OFF -DENABLE_GPGME=OFF \
  -DENABLE_LIBCURL=OFF -DENABLE_LIBTIFF=OFF -DENABLE_BROTLI=OFF -DENABLE_HARFBUZZ=OFF \
  -DENABLE_UNSTABLE_API_ABI_HEADERS=OFF -DRUN_GPERF_IF_PRESENT=OFF -DBUILD_GTK_TESTS=OFF \
  -DBUILD_QT5_TESTS=OFF -DBUILD_QT6_TESTS=OFF -DBUILD_CPP_TESTS=OFF -DBUILD_MANUAL_TESTS=OFF
# pdftotext too: its XHTML of the seed PDFs seeds the doppler-md targets
cmake --build "$BUILD" -j "$(nproc)" --target $HARNESSES pdftotext

# the shared libraries the fuzzers load that the runner image does not have, beside them
mkdir -p "$OUT/lib"
for h in $HARNESSES; do
  cp "$BUILD/fuzz/$h" "$OUT/"
  cp "$SRC/doppler/fuzz/$h.options" "$OUT/"
  ldd "$OUT/$h" | awk '$2 == "=>" && $3 ~ /^\// { print $3 }' \
    | grep -Ev '/(libc|libm|libpthread|libdl|librt|libstdc\+\+|libgcc_s|ld-linux[^/]*)\.so' \
    | while read -r lib; do
        if [ ! -e "$OUT/lib/$(basename "$lib")" ]; then cp -L "$lib" "$OUT/lib/"; fi
      done
  # DT_RPATH (not RUNPATH): it also applies to the libraries' own dependencies
  patchelf --force-rpath --set-rpath '$ORIGIN/lib' "$OUT/$h"
done
cp "$SRC/doppler/fuzz/pdf.dict" "$OUT/"

# fonts for font recovery and rendering (the harnesses use $OUT/fonts/fonts.conf)
mkdir -p "$OUT/fonts"
cp /usr/share/fonts/truetype/dejavu/*.ttf "$OUT/fonts/"
cat > "$OUT/fonts/fonts.conf" <<CONF
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig><dir prefix="relative">.</dir><cachedir>/tmp/doppler-fuzz-fontconfig</cachedir></fontconfig>
CONF

# seed corpora from the regression tests' generators
python3 "$SRC/doppler/fuzz/make_seeds.py" "$WORK/seeds"
for h in $HARNESSES; do
  (cd "$WORK/seeds/$h" && zip -q -r "$OUT/${h}_seed_corpus.zip" .)
done

# doppler-md: its targets take a control byte first (options), then the XHTML
cd "$SRC/doppler/docslurp/doppler-md"
cargo fuzz build -O
for t in xhtml_parse convert; do
  cp "fuzz/target/x86_64-unknown-linux-gnu/release/$t" "$OUT/doppler_md_$t"
  printf '[libfuzzer]\nmax_len = 262144\ntimeout = 60\n' > "$OUT/doppler_md_$t.options"
done
mkdir -p "$WORK/md-seeds"
python3 "$SRC/doppler/fuzz/make_md_seeds.py" "$WORK/md-seeds" --pdftotext "$BUILD/utils/pdftotext" --pdfs "$WORK/seeds/pdftotext_layout_fuzzer"
for t in xhtml_parse convert; do
  (cd "$WORK/md-seeds" && zip -q -r "$OUT/doppler_md_${t}_seed_corpus.zip" .)
done
