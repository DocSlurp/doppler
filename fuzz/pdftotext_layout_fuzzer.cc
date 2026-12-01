//========================================================================
//
// pdftotext_layout_fuzzer.cc
//
// DocSlurp: libFuzzer harness for the fork's pdftotext XHTML output, the input of
// pdftomarkdown: -bbox-layout -wordmeta -rules (utils/pdftotext.cc printDocBBox and the
// TextOutputDev additions behind it). The input's last byte picks the other options
// pdftomarkdown can pass: -compact-layout, -glyphs, -images (and the scan-copy allow-list it
// runs), -tagged-span-evidence, -recover-fonts, -page-facts-fd at level full, -crop-sizes and
// -records (binary records instead of XHTML).
// The header (document info) is read as main reads it. At most the first four pages are
// written, to /dev/null.
//
// This file is licensed under the GPLv2 or later
//
// Copyright (C) 2026 DocSlurp
//
//========================================================================

#define main doppler_pdftotext_main
#include "pdftotext.cc"
#undef main

#include "fuzz_common.h"

static FILE *devNull = nullptr;
static int devNullFd = -1;

extern "C" int LLVMFuzzerInitialize(int * /*argc*/, char ***argv)
{
    doppler_fuzz::initOnce((*argv)[0]);
    devNull = fopen("/dev/null", "w");
    devNullFd = open("/dev/null", O_WRONLY | O_CLOEXEC);
    if (!devNull || devNullFd < 3) {
        abort();
    }
    return 0;
}

extern "C" int LLVMFuzzerTestOneInput(const uint8_t *data, size_t size)
{
    const unsigned bits = doppler_fuzz::optionBits(data, size);
    // the options pdftotext's main derives from -bbox-layout -wordmeta -rules
    bboxLayout = bbox = htmlMeta = true;
    wordMeta = true;
    collectRules = true;
    compactLayout = (bits & 1) == 0; // pdftomarkdown's default; --strict turns it off
    glyphRecords = (bits & 2) != 0;
    collectImages = (bits & 4) != 0;
    taggedSpanEvidence = (bits & 8) != 0;
    const bool withFacts = (bits & 16) != 0;
    recoverFonts = (bits & 32) != 0;
    cropSizes = (bits & 64) != 0; // pdftomarkdown --page-info
    // binary records instead of XHTML (pdftomarkdown's handoff); main refuses it with -glyphs or
    // -tagged-span-evidence
    recordsOutput = (bits & 128) != 0 && !glyphRecords && !taggedSpanEvidence;

    doppler_fuzz::Input in;
    if (!doppler_fuzz::openInput(data, size, &in)) {
        return 0;
    }
    PDFDoc *doc = in.doc.get();
    doc->getXRef()->setFontCache(std::make_shared<GfxFontCache>());

    std::optional<PageFacts> facts;
    if (withFacts) {
        unsigned families = 0;
        PageFacts::parseLevel("full", &families);
        facts.emplace(families);
        pageFactsFd = devNullFd;
        pageFacts = &*facts;
        setErrorFormatCallback(PageFacts::noteError);
        writeFactsLine(pageFacts->docLine(doc, false));
    } else {
        pageFacts = nullptr;
        setErrorFormatCallback(nullptr);
    }

    // the XHTML header, as main writes it (its reads must not rebuild the table)
    {
        const XRef::RepairGuard noRepair(doc->getXRef());
        Object info = doc->getDocInfo();
        if (info.isDict()) {
            const UnicodeMap *uMap = globalParams->getTextEncoding();
            for (const char *key : { "Title", "Subject", "Keywords", "Author", "Creator", "Producer" }) {
                printInfoString(devNull, info.getDict(), key, "<", ">\n", uMap);
            }
            printInfoDate(devNull, info.getDict(), "CreationDate", "<", ">\n");
            printInfoDate(devNull, info.getDict(), "ModDate", "<", ">\n");
        }
    }

    const int last = std::min(doc->getNumPages(), doppler_fuzz::maxPages);
    if (last >= 1) {
        doc->skipPageCacheBefore(1);
        RecoveringTextOutputDev textOut(nullptr, false, 0, false, true, false);
        if (recoverFonts) {
            textOut.enableFontRecovery(doc->getXRef());
        }
        textOut.enableContentReadBudget();
        if (textOut.isOk()) {
            if (taggedSpanEvidence) {
                textOut.enableTaggedTextEvidence();
            }
            textOut.setPageFacts(pageFacts);
            textOut.setCollectRules(collectRules);
            textOut.setCollectImages(collectImages);
            textOut.setCollectImageMaskRules(glyphRecords);
            textOut.setCollectDroppedGlyphs(glyphRecords);
            printDocBBox(devNull, doc, &textOut, 1, last);
        }
    }
    if (pageFacts) {
        writeFactsLine(pageFacts->runLine("fuzz", "fuzz", 0, nullptr));
    }
    pageFacts = nullptr;
    setErrorFormatCallback(nullptr);
    return 0;
}
