//========================================================================
//
// fontrecovery_fuzzer.cc
//
// DocSlurp: libFuzzer harness for pdftotext -recover-fonts (utils/FontRecovery.cc and
// utils/Type3FontRecovery.cc): plain text extraction of the first four pages through
// RecoveringTextOutputDev, which reads embedded font programs (CFF, TrueType, Type 3 glyph
// procedures) and compares outlines with locally installed fonts. The input's last byte
// picks -layout and -raw. Text goes nowhere.
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#include "FontRecovery.h"

#include "fuzz_common.h"

static void discardText(void * /*stream*/, const char * /*text*/, int /*len*/) { }

extern "C" int LLVMFuzzerInitialize(int * /*argc*/, char ***argv)
{
    doppler_fuzz::initOnce((*argv)[0]);
    return 0;
}

extern "C" int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
    const unsigned bits = doppler_fuzz::optionBits(data, size);
    doppler_fuzz::Input in;
    if (!doppler_fuzz::openInput(data, size, &in)) {
        return 0;
    }
    PDFDoc *doc = in.doc.get();
    doc->getXRef()->setFontCache(std::make_shared<GfxFontCache>());
    const bool physLayout = (bits & 1) != 0;
    const bool rawOrder = !physLayout && (bits & 2) != 0;
    RecoveringTextOutputDev textOut(discardText, nullptr, physLayout, 0, rawOrder, false);
    if (!textOut.isOk()) {
        return 0;
    }
    textOut.enableFontRecovery(doc->getXRef());
    textOut.enableContentReadBudget();
    doppler_fuzz::Deadline deadline;
    const int last = std::min(doc->getNumPages(), doppler_fuzz::maxPages);
    for (int page = 1; page <= last && !deadline.passed(); ++page) {
        doc->displayPage(&textOut, page, 72, 72, 0, true, false, false, doppler_fuzz::Deadline::passed, &deadline);
    }
    return 0;
}
