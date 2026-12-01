//========================================================================
//
// scancopy_fuzzer.cc
//
// DocSlurp: libFuzzer harness for pdfregions (utils/pdfregions.cc) and the scan-copy
// allow-list (poppler/ScanCopyAudit.cc). For each of the first four pages it sends one copy
// job per image XObject the page's resources name (at most four), which runs the page audit
// and, when the page passes, the copy itself (JPEG cleaning, JPX and JBIG2 headers, sample
// decoding). The input's last byte adds a 36 dpi raster job and two SVG jobs of the page (the
// shared SVG pass). Records go to /dev/null.
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#include <vector>

#include <cairo.h>
#include <ft2build.h>
#include FT_FREETYPE_H

// pdfregions makes one Renderer per process; the harness makes one per input. Cairo keeps
// scaled fonts (and their FreeType faces) cached past a Renderer, so the FreeType library a
// Renderer frees on destruction would be freed under faces cairo still holds. Its libraries are
// freed after the input instead, once cairo's caches are reset.
static std::vector<FT_Library> retiredLibraries;
static FT_Error retireLibrary(FT_Library library)
{
    retiredLibraries.push_back(library);
    return 0;
}
#define FT_Done_FreeType(library) retireLibrary(library)

#define main doppler_pdfregions_main
#include "pdfregions.cc"
#undef main
#undef FT_Done_FreeType

#include "fuzz_common.h"

extern "C" int LLVMFuzzerInitialize(int * /*argc*/, char ***argv)
{
    doppler_fuzz::initOnce((*argv)[0]);
    // pdfregions' own callback: it counts errors, and a page that met one has its SVG jobs
    // drawn one at a time
    setErrorCallback(quietErrorCallback);
    // records are written to fd 1
    const int fd = open("/dev/null", O_WRONLY | O_CLOEXEC);
    if (fd < 0 || dup2(fd, 1) < 0) {
        abort();
    }
    close(fd);
    // as pdfregions' main: SVG jobs of a page share one pass only when memory can be measured
    statmFd = open("/proc/self/statm", O_RDONLY | O_CLOEXEC);
    if (residentKiB() <= 0) {
        svgTogether = false;
    }
    return 0;
}

// The image XObjects a page's own resources name (not those of its forms).
static std::vector<Ref> pageImages(Page *page, size_t max)
{
    std::vector<Ref> refs;
    Dict *res = page ? page->getResourceDict() : nullptr;
    if (!res) {
        return refs;
    }
    Object xobjects = res->lookup("XObject");
    if (!xobjects.isDict()) {
        return refs;
    }
    Dict *dict = xobjects.getDict();
    for (int i = 0; i < dict->getLength() && refs.size() < max; ++i) {
        const Object &entry = dict->getValNF(i);
        // what pdfregions' parseRef accepts in a job line
        if (entry.isRef() && entry.getRefNum() >= 1 && entry.getRefNum() <= 999999999 && entry.getRefGen() >= 0 && entry.getRefGen() <= 65535) {
            refs.push_back(entry.getRef());
        }
    }
    return refs;
}

extern "C" int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
    const unsigned bits = doppler_fuzz::optionBits(data, size);
    doppler_fuzz::Input in;
    if (!doppler_fuzz::openInput(data, size, &in)) {
        return 0;
    }
    PDFDoc *doc = in.doc.get();
    outputBytes = 0;
    maxOutputBytes = 1ULL << 40;
    outputFailed = false;
    noImages = false;

    // smaller than pdfregions' defaults: a unit stays fast and the limit branches are reached
    constexpr long long maxPixels = 1 << 20;
    constexpr size_t maxSvgBytes = 4 << 20;
    constexpr size_t maxCopyBytes = 8 << 20;
    constexpr long long maxCopyPixels = 1 << 22;

    std::vector<Job> jobs;
    const int last = std::min(doc->getNumPages(), doppler_fuzz::maxPages);
    for (int page = 1; page <= last; ++page) {
        int n = 0;
        for (const Ref ref : pageImages(doc->getPage(page), 4)) {
            jobs.push_back(Job { "p" + std::to_string(page) + "." + std::to_string(++n), page, 0, 0, 1, 1, Mode::Copy, 0, ref });
        }
        // boxes as parseJob accepts them: finite, x1 > x0, y1 > y0
        const double w = std::min(doc->getPageMediaWidth(page), 2000.0), h = std::min(doc->getPageMediaHeight(page), 2000.0);
        if (!(std::isfinite(w) && std::isfinite(h) && w >= 1 && h >= 1)) {
            continue;
        }
        if (bits & 1) {
            jobs.push_back(Job { "p" + std::to_string(page) + ".g1", page, 0, 0, w, h, Mode::Raster, 36, Ref::INVALID() });
        }
        if (bits & 2) {
            jobs.push_back(Job { "p" + std::to_string(page) + ".g2", page, 0, 0, w / 2, h, Mode::Svg, 0, Ref::INVALID() });
            jobs.push_back(Job { "p" + std::to_string(page) + ".g3", page, w / 2, 0, w, h, Mode::Svg, 0, Ref::INVALID() });
        }
    }
    if (jobs.empty()) {
        return 0;
    }
    {
        Renderer renderer(doc, maxPixels, maxSvgBytes, maxCopyBytes, maxCopyPixels);
        for (size_t first = 0; first < jobs.size() && !outputFailed;) {
            size_t end = first + 1;
            while (end < jobs.size() && jobs[end].page == jobs[first].page) {
                ++end;
            }
            renderer.renderPage(jobs, first, end);
            first = end;
        }
    }
    cairo_debug_reset_static_data();
    for (FT_Library library : retiredLibraries) {
        FT_Done_FreeType(library);
    }
    retiredLibraries.clear();
    return 0;
}
