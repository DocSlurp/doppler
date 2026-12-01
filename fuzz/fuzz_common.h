//========================================================================
//
// fuzz_common.h
//
// DocSlurp: shared setup of the libFuzzer harnesses in fuzz/ (see fuzz/README.md).
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#ifndef DOPPLER_FUZZ_COMMON_H
#define DOPPLER_FUZZ_COMMON_H

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <functional>
#include <memory>
#include <string>
#include <vector>

#include <unistd.h>

#include "Error.h"
#include "GlobalParams.h"
#include "PDFDoc.h"
#include "Stream.h"

// LeakSanitizer (Linux): allocations made inside these system libraries are not reported, as
// they are not this tree's: fontconfig keeps what it loads with its configuration, and cairo
// loses a few small allocations of its own when a transparency group's pattern is destroyed
// (about 3 KiB a document, pdfregions too). A leak whose allocation is in this code still is.
// (defined here, not inline: one harness source includes this header per binary)
extern "C" __attribute__((used, visibility("default"))) const char *__lsan_default_suppressions()
{
    return "leak:libfontconfig.so\nleak:libcairo.so\n";
}

namespace doppler_fuzz {

// Work limits, so a slow input is cut short instead of showing up as a libFuzzer timeout
// (which is kept for real hangs: a loop no page deadline reaches).
//  - inputs over maxInputBytes are skipped (the .options files also cap -max_len);
//  - at most maxPages pages are drawn, from the first;
//  - each input has deadlineMs of drawing (where the harness passes Deadline) (Gfx checks between operators).
constexpr size_t maxInputBytes = 1 << 20;
constexpr int maxPages = 4;
constexpr int deadlineMs = 4000;

inline void quietErrors(ErrorCategory /*category*/, Goffset /*pos*/, const char * /*msg*/) { }

// Once per process: global parameters, no error printing. A fonts.conf beside the harness
// (ClusterFuzzLite ships its own fonts) is used when the environment names none.
inline void initOnce(const char *argv0)
{
    if (globalParams) {
        return;
    }
    if (argv0 && !getenv("FONTCONFIG_FILE")) {
        std::string dir(argv0);
        const size_t slash = dir.rfind('/');
        dir = slash == std::string::npos ? std::string(".") : dir.substr(0, slash);
        const std::string conf = dir + "/fonts/fonts.conf";
        if (access(conf.c_str(), R_OK) == 0) {
            setenv("FONTCONFIG_FILE", conf.c_str(), 0);
        }
    }
    globalParams = std::make_unique<GlobalParams>();
    globalParams->setErrQuiet(true);
    setErrorCallback(quietErrors);
}

// The document over a private copy of the input (a MemStream does not own its buffer, and
// libFuzzer's buffer is only valid during the call).
struct Input
{
    std::vector<char> bytes;
    std::unique_ptr<PDFDoc> doc;
};

inline bool openInput(const uint8_t *data, size_t size, Input *in, const std::function<void()> &onReconstructed = {})
{
    if (size == 0 || size > maxInputBytes) {
        return false;
    }
    in->bytes.assign(reinterpret_cast<const char *>(data), reinterpret_cast<const char *>(data) + size);
    in->doc = std::make_unique<PDFDoc>(std::make_unique<MemStream>(in->bytes.data(), 0, static_cast<Goffset>(size), Object::null()), std::nullopt, std::nullopt, onReconstructed);
    return in->doc->isOk();
}

// A wall-clock budget shared by every page of one input; pass &deadline as Gfx's abort data.
struct Deadline
{
    std::chrono::steady_clock::time_point end = std::chrono::steady_clock::now() + std::chrono::milliseconds(deadlineMs);
    static bool passed(void *data) { return std::chrono::steady_clock::now() > static_cast<Deadline *>(data)->end; }
    bool passed() const { return std::chrono::steady_clock::now() > end; }
};

// The last byte of the input, as option bits: mutations change it as easily as anything else,
// and seeds (which end with a newline or %%EOF) start from a fixed set of options.
inline unsigned optionBits(const uint8_t *data, size_t size)
{
    return size ? data[size - 1] : 0;
}

}

#endif
