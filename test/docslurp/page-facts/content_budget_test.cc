// Exercise the page and run limits against an ordinary PDF using lowered test allowances.
#include "GlobalParams.h"
#include "PDFDoc.h"
#include "TextOutputDev.h"

#include <cstdio>
#include <memory>

class BudgetedTextOutputDev final : public TextOutputDev
{
public:
    BudgetedTextOutputDev() : TextOutputDev(nullptr, false, 0, false, false, false) { enableContentReadBudget(); }

    void startPage(int page, GfxState *state, XRef *xref) override
    {
        TextOutputDev::startPage(page, state, xref);
        if (lowerPageLimit) {
            getContentReadBudget()->pageRemaining = 1;
        }
        if (lowerRunLimit) {
            getContentReadBudget()->runRemaining = 1;
        }
    }

    bool lowerPageLimit = true;
    bool lowerRunLimit = false;
};

#define CHECK(cond)                                                                                                                                                                                                                    \
    do {                                                                                                                                                                                                                               \
        if (!(cond)) {                                                                                                                                                                                                                 \
            fprintf(stderr, "content_budget_test: line %d: %s\n", __LINE__, #cond);                                                                                                                                                    \
            return 1;                                                                                                                                                                                                                  \
        }                                                                                                                                                                                                                              \
    } while (false)

static int checkLimits()
{
    using B = ContentReadBudget;
    CHECK(B::documentLimit(0) == B::documentBase);
    CHECK(B::documentLimit(1) == B::documentBase + B::documentPerPage);
    CHECK(B::documentLimit(1000000) == B::documentCap);
    // a run of one page may always read a whole page's limit
    CHECK(B::documentLimit(1) >= B::pageLimit);

    // credit for every page started, up to the cap; what was spent stays spent
    B b;
    b.startPage();
    CHECK(b.runLimit == B::documentLimit(1) && b.runRemaining == B::documentLimit(1));
    CHECK(b.spend(10));
    b.startPage();
    CHECK(b.runLimit == B::documentLimit(2) && b.runRemaining == B::documentLimit(2) - 10);
    for (int i = 0; i < 10000; ++i) {
        b.startPage();
    }
    CHECK(b.runLimit == B::documentCap && b.runRemaining == B::documentCap - 10);

    // the page's limit truncates that page only
    B page;
    page.startPage();
    page.pageRemaining = 2;
    CHECK(page.spend(2) && !page.spend());
    CHECK(page.truncated && page.hadTruncated && !page.documentExceeded);
    page.startPage();
    CHECK(!page.truncated && page.remaining() > 0);

    // the run's limit stops the run: every later page is refused at once
    B run;
    run.startPage();
    run.runRemaining = 3;
    CHECK(run.spend(3) && !run.spend());
    CHECK(run.truncated && run.documentExceeded);
    run.startPage();
    CHECK(run.truncated && run.remaining() == 0 && !run.spend());
    return 0;
}

int main(int argc, char **argv)
{
    if (argc != 2) {
        return 2;
    }
    if (checkLimits() != 0) {
        return 1;
    }
    globalParams = std::make_unique<GlobalParams>();
    globalParams->setErrQuiet(true);
    PDFDoc doc(std::make_unique<GooString>(argv[1]));
    if (!doc.isOk()) {
        return 2;
    }
    BudgetedTextOutputDev text;
    PageFacts facts(PageFacts::AllFamilies);
    text.setPageFacts(&facts);
    auto draw = [&] {
        facts.beginPage(1);
        doc.displayPage(&text, 1, 72, 72, 0, true, false, false);
        return facts.finishPage(1, 0);
    };
    auto *budget = text.getContentReadBudget();

    // the page's own limit: a failed page, and the run goes on
    const auto incomplete = draw();
    CHECK(incomplete.find("\"error\":\"failed\"") != std::string::npos && incomplete.find("\"geometry\"") == std::string::npos);
    CHECK(budget->truncated && budget->pageRemaining == 0 && budget->runRemaining == ContentReadBudget::documentLimit(1) - 1);
    CHECK(!text.contentDocumentBudgetExceeded());
    text.lowerPageLimit = false;
    draw();
    CHECK(!budget->truncated && text.contentWasTruncated());

    // the run's limit: the page fails, and so does every later one without reading anything
    text.lowerRunLimit = true;
    draw();
    CHECK(budget->truncated && budget->runRemaining == 0 && budget->pageRemaining == ContentReadBudget::pageLimit - 1);
    CHECK(text.contentDocumentBudgetExceeded());
    text.lowerRunLimit = false;
    const auto refused = draw();
    CHECK(budget->truncated && budget->runRemaining == 0 && budget->pageRemaining == 0);
    CHECK(refused.find("\"error\":\"failed\"") != std::string::npos);
    return 0;
}
