#!/bin/sh
# Builds and runs the libFuzzer harnesses of fuzz/ on Linux with clang (see fuzz/README.md).
#
#   fuzz/run-local.sh build                    configure and build the harnesses (ASan + UBSan)
#   fuzz/run-local.sh seeds [--from-tests]     seed corpora (from the regression tests' generators)
#   fuzz/run-local.sh run NAME [SECONDS]       fuzz one harness (default 1500 s)
#   fuzz/run-local.sh all [SECONDS] [JOBS]     every harness, JOBS at a time (default 1)
#   fuzz/run-local.sh repro NAME FILE...       run inputs once (a reproducer, a corpus dir)
#   fuzz/run-local.sh minimize NAME FILE       minimize a crashing input (writes FILE.min)
#
# BUILD (default ./build-fuzz) is the build tree, WORK (default $BUILD/fuzz-work) holds seeds/,
# corpus/<name>/, artifacts/<name>/ and logs/<name>.log. RSS_MB (default 2048) is libFuzzer's
# -rss_limit_mb and MALLOC_MB (default RSS_MB) its -malloc_limit_mb; TIMEOUT (default 60) its
# per-input -timeout in seconds. KEEP_GOING=1 (the default) runs libFuzzer in fork mode and keeps
# fuzzing after a crash, timeout or OOM (each is saved), so a time-capped run finds more than
# the first; KEEP_GOING=0 stops at the first. Extra libFuzzer options can follow "--" with run.
set -eu

SRC=$(cd "$(dirname "$0")/.." && pwd)
BUILD=${BUILD:-$PWD/build-fuzz}
WORK=${WORK:-$BUILD/fuzz-work}
RSS_MB=${RSS_MB:-2048}
MALLOC_MB=${MALLOC_MB:-$RSS_MB}
TIMEOUT=${TIMEOUT:-60}
KEEP_GOING=${KEEP_GOING:-1}
HARNESSES="pagecount_fuzzer pagefacts_basic_fuzzer pagefacts_full_fuzzer pdftotext_layout_fuzzer fontrecovery_fuzzer scancopy_fuzzer"
export ASAN_OPTIONS=${ASAN_OPTIONS:-detect_leaks=1:allocator_may_return_null=1:handle_abort=1}
export UBSAN_OPTIONS=${UBSAN_OPTIONS:-print_stacktrace=1:halt_on_error=1}

usage() {
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 99
}

harness() {
    case " $HARNESSES " in
        *" $1 "*) ;;
        *) echo "unknown harness $1 (one of: $HARNESSES)" >&2; exit 99 ;;
    esac
    [ -x "$BUILD/fuzz/$1" ] || { echo "$BUILD/fuzz/$1 is not built (fuzz/run-local.sh build)" >&2; exit 1; }
}

cmd=${1:-}
[ -n "$cmd" ] || usage
shift

case "$cmd" in
build)
    # -O1 with line tables, as OSS-Fuzz builds: quicker to build, and stacks still have lines
    cmake -S "$SRC" -B "$BUILD" -G Ninja -DCMAKE_BUILD_TYPE= \
        -DCMAKE_C_FLAGS="${CFLAGS:--O1 -gline-tables-only}" -DCMAKE_CXX_FLAGS="${CXXFLAGS:--O1 -gline-tables-only}" \
        -DCMAKE_C_COMPILER="${CC:-clang}" -DCMAKE_CXX_COMPILER="${CXX:-clang++}" \
        ${CCACHE_DIR:+-DCMAKE_C_COMPILER_LAUNCHER=ccache -DCMAKE_CXX_COMPILER_LAUNCHER=ccache} \
        -DDOPPLER_FUZZ=ON -DBUILD_SHARED_LIBS=OFF \
        -DENABLE_QT5=OFF -DENABLE_QT6=OFF -DENABLE_GLIB=OFF -DENABLE_GOBJECT_INTROSPECTION=OFF \
        -DENABLE_CPP=OFF -DENABLE_BOOST=OFF -DENABLE_NSS3=OFF -DENABLE_GPGME=OFF \
        -DENABLE_LIBCURL=OFF -DENABLE_LIBTIFF=OFF -DENABLE_BROTLI=OFF -DENABLE_HARFBUZZ=OFF \
        -DENABLE_UNSTABLE_API_ABI_HEADERS=OFF -DRUN_GPERF_IF_PRESENT=OFF -DBUILD_GTK_TESTS=OFF \
        -DBUILD_QT5_TESTS=OFF -DBUILD_QT6_TESTS=OFF -DBUILD_CPP_TESTS=OFF -DBUILD_MANUAL_TESTS=OFF "$@"
    # the utils too: the seeds from the regression tests are the PDFs they run them on
    cmake --build "$BUILD" -j "${JOBS:-2}" --target $HARNESSES pdftotext pdfpagefacts pdfpagecount pdfregions pdfinfo
    ;;
seeds)
    rm -rf "$WORK/seeds"
    if [ "${1:-}" = "--from-tests" ]; then
        python3 "$SRC/fuzz/make_seeds.py" "$WORK/seeds" --from-tests "$BUILD/utils"
    else
        python3 "$SRC/fuzz/make_seeds.py" "$WORK/seeds"
    fi
    ;;
run)
    name=${1:-}
    [ -n "$name" ] || usage
    harness "$name"
    shift
    seconds=1500
    if [ $# -gt 0 ] && [ "$1" != "--" ]; then seconds=$1; shift; fi
    [ "${1:-}" = "--" ] && shift
    mkdir -p "$WORK/corpus/$name" "$WORK/artifacts/$name" "$WORK/logs"
    if [ -d "$WORK/seeds/$name" ] && [ -z "$(ls -A "$WORK/corpus/$name")" ]; then
        cp "$WORK/seeds/$name"/* "$WORK/corpus/$name"/
    fi
    echo "fuzzing $name for ${seconds}s: $WORK/logs/$name.log" >&2
    status=0
    keep=""
    [ "$KEEP_GOING" = 1 ] && keep="-fork=1 -ignore_crashes=1 -ignore_timeouts=1 -ignore_ooms=1"
    "$BUILD/fuzz/$name" $keep -max_total_time="$seconds" -timeout="$TIMEOUT" -rss_limit_mb="$RSS_MB" -malloc_limit_mb="$MALLOC_MB" \
        -max_len=262144 -dict="$SRC/fuzz/pdf.dict" -print_final_stats=1 \
        -artifact_prefix="$WORK/artifacts/$name/" "$@" "$WORK/corpus/$name" > "$WORK/logs/$name.log" 2>&1 || status=$?
    tail -n 20 "$WORK/logs/$name.log" >&2
    ls "$WORK/artifacts/$name" >&2
    exit $status
    ;;
all)
    seconds=${1:-1500}
    jobs=${2:-1}
    echo $HARNESSES | tr ' ' '\n' | xargs -P "$jobs" -I{} sh -c '"$0" run {} "$1" || echo "{}: exit $?" >&2' "$0" "$seconds"
    ;;
repro)
    name=${1:-}
    [ -n "$name" ] && [ $# -ge 2 ] || usage
    harness "$name"
    shift
    exec "$BUILD/fuzz/$name" -runs=0 -timeout="$TIMEOUT" -rss_limit_mb="$RSS_MB" -malloc_limit_mb="$MALLOC_MB" "$@"
    ;;
minimize)
    name=${1:-}
    [ -n "$name" ] && [ $# -eq 2 ] || usage
    harness "$name"
    exec "$BUILD/fuzz/$name" -minimize_crash=1 -max_total_time=300 -timeout="$TIMEOUT" -rss_limit_mb="$RSS_MB" -exact_artifact_path="$2.min" "$2"
    ;;
*)
    usage
    ;;
esac
