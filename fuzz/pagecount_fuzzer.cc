//========================================================================
//
// pagecount_fuzzer.cc
//
// DocSlurp: libFuzzer harness for pdfpagecount's page-tree walk (utils/pdfpagecount.cc): the
// object prefetch (XRef::prefetchForPageCount, object stream budgets and replay) and
// countPages, run as pdfpagecount's main runs them, with the walk repeated once after a
// mid-walk xref rebuild. A successful walk must count at least one page and give the same
// answer when repeated on the same table.
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#define main doppler_pdfpagecount_main
#include "pdfpagecount.cc"
#undef main

#include "fuzz_common.h"

extern "C" int LLVMFuzzerInitialize(int * /*argc*/, char ***argv)
{
    doppler_fuzz::initOnce((*argv)[0]);
    return 0;
}

extern "C" int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
    // pdfpagecount's defaults are 100000 pages and depth 256; fewer pages keep a unit fast
    // while still reaching every limit branch.
    constexpr uint64_t fuzzMaxPages = 5000;
    constexpr int fuzzMaxDepth = 256;

    bool reconstructed = false;
    doppler_fuzz::Input in;
    if (!doppler_fuzz::openInput(data, size, &in, [&reconstructed] { reconstructed = true; })) {
        return 0;
    }
    XRef *xref = in.doc->getXRef();
    xref->prefetchForPageCount();
    if (xref->objectStreamMemberBudgetExceeded() || xref->pageCountObjectStreamReplayFailed()) {
        return 0;
    }
    reconstructed = false;
    Result result = countPages(xref, fuzzMaxPages, fuzzMaxDepth);
    if (reconstructed) {
        reconstructed = false;
        result = countPages(xref, fuzzMaxPages, fuzzMaxDepth);
        if (reconstructed) {
            return 0;
        }
    }
    // as pdfpagecount: a walk that spent the object stream budget or failed a replay is a limit
    // or malformed exit, whatever it counted
    if (xref->objectStreamMemberBudgetExceeded() || xref->pageCountObjectStreamReplayFailed()) {
        return 0;
    }
    if (result.walk == Walk::Ok) {
        if (result.count == 0) {
            abort(); // a count is never zero (pdfpagecount reports that as malformed)
        }
        const Result again = countPages(xref, fuzzMaxPages, fuzzMaxDepth);
        if (!reconstructed && !xref->objectStreamMemberBudgetExceeded() && !xref->pageCountObjectStreamReplayFailed() && (again.walk != result.walk || again.count != result.count)) {
            abort(); // the walk is a function of the table
        }
    }
    return 0;
}
