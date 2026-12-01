//========================================================================
//
// AnnotRecords.h
//
// DocSlurp: the link annotations and form field values of a page, for pdftotext -annots.
//
// This file is licensed under the GPLv2 or later
//
//========================================================================

#ifndef ANNOTRECORDS_H
#define ANNOTRECORDS_H

#include <array>
#include <cstddef>
#include <string>
#include <vector>

#include "Object.h"
#include "poppler_private_export.h"

class Annot;
class XRef;

// One record of a page, in device space (the words' coordinates).
struct AnnotRecord
{
    enum class Kind
    {
        Link, // a link whose action is a URI with an http, https or mailto scheme
        Text, // a text field's value
        Choice, // a choice field's value (several selected: joined with ", ")
        Checkbox,
        Radio
    };
    Kind kind = Kind::Link;
    double xMin = 0, yMin = 0, xMax = 0, yMax = 0;
    // Link: the URI, printable ASCII only (anything else percent-encoded); Text, Choice: the
    // value as UTF-8 without control characters (line breaks become spaces)
    std::string value;
    // Checkbox, Radio: the widget is on
    bool checked = false;
};

// Reads the records of a page's annotations as Page::displaySlice draws them (TextOutputDev
// calls record() from beginAnnot). Everything read is bounded: per page and per document
// record counts, the /Parent chain, the bytes of a value read and decoded, and the distinct
// field objects fetched over the document. Past a limit nothing more is recorded (the page
// says so: truncated()). Values are document data: they are written as content only, never
// to stderr.
class POPPLER_PRIVATE_EXPORT AnnotRecorder
{
public:
    static constexpr size_t maxPageRecords = 1000;
    static constexpr size_t maxDocRecords = 50000;
    static constexpr size_t maxValueChars = 1000; // code points of a field value written
    static constexpr size_t maxValueBytes = 16384; // bytes of a string read for a value
    static constexpr size_t maxUriBytes = 2048; // a longer URI is not a link
    static constexpr size_t maxDocObjects = 65536; // indirect field objects fetched, per document
    static constexpr int maxParentDepth = 32;

    explicit AnnotRecorder(XRef *xrefA) : xref(xrefA) { }

    void startPage();
    // Records <annot> under the default transform <ctm> (user space to device space). True when
    // it is a field widget whose value was recorded: the words its appearance draws are then
    // not the page's text.
    bool record(Annot *annot, const std::array<double, 6> &ctm);
    const std::vector<AnnotRecord> &records() const { return page; }
    bool truncated() const { return pageTruncated; }

private:
    Object get(const Object &dict, const char *key);

    XRef *xref;
    std::vector<AnnotRecord> page;
    bool pageTruncated = false;
    size_t docRecords = 0;
    size_t docObjects = 0;
};

#endif
