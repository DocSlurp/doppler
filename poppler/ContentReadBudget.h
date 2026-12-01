// DocSlurp: bound decoded bytes read by the content lexer. GPLv2 or later.
#ifndef CONTENTREADBUDGET_H
#define CONTENTREADBUDGET_H

#include <algorithm>
#include <cstdint>

// Decoded content bytes a page and a run may read: content streams, forms, patterns, Type 3
// glyphs, annotation appearances and inline image data, every time they are drawn (a stream
// that several pages share is read again on each of them, and charged again).
//
// A page reads at most pageLimit. A run (a document, or a -f/-l range of it) reads at most
// documentBase plus documentPerPage for every page it has started, never more than
// documentCap: the k-th page of a run may read what the pages before it left of
// documentLimit(k). A page that hits its own limit is truncated and the run goes on. A page
// that hits the run's limit is truncated and documentExceeded stays set: every later page is
// refused at once, so the caller stops (pdftotext exit code 8).
struct ContentReadBudget
{
    static constexpr uint64_t pageLimit = uint64_t(64) << 20;
    static constexpr uint64_t documentBase = uint64_t(64) << 20;
    static constexpr uint64_t documentPerPage = uint64_t(1) << 20;
    static constexpr uint64_t documentCap = uint64_t(4) << 30;

    // the run's limit once <pages> pages have started
    static constexpr uint64_t documentLimit(uint64_t pages) { return pages >= (documentCap - documentBase) / documentPerPage ? documentCap : documentBase + pages * documentPerPage; }

    void startPage()
    {
        warned = false;
        displayDepthExceeded = false;
        if (documentExceeded) {
            pageRemaining = 0;
            truncated = true;
            return;
        }
        pageRemaining = pageLimit;
        truncated = false;
        // a page's credit, up to the cap
        const uint64_t credit = runLimit < documentCap ? std::min(documentPerPage, documentCap - runLimit) : 0;
        runLimit += credit;
        runRemaining += credit;
    }

    uint64_t remaining() const { return std::min(pageRemaining, runRemaining); }

    void refuse()
    {
        truncated = true;
        hadTruncated = true;
        if (runRemaining <= pageRemaining) {
            documentExceeded = true;
        }
    }

    bool spend(uint64_t bytes = 1)
    {
        if (bytes > remaining()) {
            refuse();
            return false;
        }
        pageRemaining -= bytes;
        runRemaining -= bytes;
        return true;
    }

    uint64_t pageRemaining = pageLimit;
    // the run's limit so far (documentLimit of the pages started) and what is left of it
    uint64_t runLimit = documentBase;
    uint64_t runRemaining = documentBase;
    bool truncated = false; // this page was refused bytes
    bool warned = false;
    bool hadTruncated = false; // some page was
    bool documentExceeded = false; // the run's limit refused bytes: no later page reads any
    bool displayDepthExceeded = false;
};

#endif
