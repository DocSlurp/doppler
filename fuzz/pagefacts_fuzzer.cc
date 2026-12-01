//========================================================================
//
// pagefacts_fuzzer.cc
//
// DocSlurp: libFuzzer harness for page facts (poppler/PageFacts.cc and its TextOutputDev
// hooks), run as pdfpagefacts runs them: a doc line, then a page line per page drawn by a
// words-only TextOutputDev. Built twice: pagefacts_basic_fuzzer (-level basic) and
// pagefacts_full_fuzzer (-level full: every family, scan regions and math tables included).
// Every line must be one ASCII line of a JSON object (the schema is checked by the Python
// mutation test in test/docslurp/page-facts/, not here).
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#include <cstdlib>
#include <algorithm>
#include <string>

#include "PageFacts.h"
#include "TextOutputDev.h"

#include "fuzz_common.h"

#ifndef DOPPLER_FUZZ_FACTS_LEVEL
#    define DOPPLER_FUZZ_FACTS_LEVEL "full"
#endif

static void checkLine(const std::string &line)
{
    if (line.size() < 3 || line.front() != '{' || line[line.size() - 2] != '}' || line.back() != '\n') {
        abort();
    }
    for (size_t i = 0; i + 1 < line.size(); ++i) {
        const unsigned char c = static_cast<unsigned char>(line[i]);
        if (c < 0x20 || c > 0x7e) {
            abort(); // facts are printable ASCII, one line each
        }
    }
}

extern "C" int LLVMFuzzerInitialize(int * /*argc*/, char ***argv)
{
    doppler_fuzz::initOnce((*argv)[0]);
    // as pdfpagefacts: errors are counted from their category and format string
    setErrorFormatCallback(PageFacts::noteError);
    return 0;
}

extern "C" int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
    unsigned families = 0;
    if (!PageFacts::parseLevel(DOPPLER_FUZZ_FACTS_LEVEL, &families)) {
        abort();
    }
    PageFacts facts(families);
    doppler_fuzz::Input in;
    if (!doppler_fuzz::openInput(data, size, &in)) {
        if (in.doc) {
            checkLine(facts.failedDocLine(in.doc->getErrorCode()));
        }
        return 0;
    }
    PDFDoc *doc = in.doc.get();
    doc->getXRef()->setFontCache(std::make_shared<GfxFontCache>());
    checkLine(facts.docLine(doc, false));

    TextOutputDev textOut(nullptr, false, 0, false, false, false);
    textOut.enableContentReadBudget();
    if (!textOut.isOk()) {
        return 0;
    }
    textOut.setWordsOnly(true);
    textOut.setPageFacts(&facts);

    doppler_fuzz::Deadline deadline;
    const int last = std::min(doc->getNumPages(), doppler_fuzz::maxPages);
    for (int page = 1; page <= last && !deadline.passed(); ++page) {
        facts.beginPage(page);
        doc->displayPage(&textOut, page, 72, 72, 0, true, false, false, doppler_fuzz::Deadline::passed, &deadline);
        checkLine(facts.finishPage(page, 0));
        if (textOut.getContentTruncated()) {
            return 0;
        }
    }
    checkLine(facts.runLine("fuzz", "fuzz", 0, nullptr));
    return 0;
}
