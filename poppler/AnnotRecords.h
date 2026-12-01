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
#include <map>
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

// Reads the records of a page's annotations once the page is drawn: TextOutputDev notes each
// annotation as Page::displaySlice draws it (its ordinal on the page, from 1) and calls
// recordPage at the end of the page. Everything read is bounded: per page and per document
// record counts, the /Parent chain, the code points of a value written, and the field objects
// fetched over the document (each indirect object at most once, with at most maxDocBytes of
// strings kept; a longer string is kept cut). All reads of a page happen in one RepairGuard
// scope, so they cannot rebuild the cross-reference table. Past a limit nothing more is
// recorded (the page says so: truncated()). Values are document data: they are written as
// content only, never to stderr.
class POPPLER_PRIVATE_EXPORT AnnotRecorder
{
public:
    static constexpr size_t maxPageRecords = 1000;
    static constexpr size_t maxDocRecords = 50000;
    static constexpr size_t maxValueChars = 1000; // code points of a field value written
    static constexpr size_t maxValueBytes = 16384; // bytes of a string kept for a value
    static constexpr size_t maxUriBytes = 2048; // a longer URI is not a link
    static constexpr size_t maxDocObjects = 65536; // indirect field objects fetched, per document
    static constexpr size_t maxDocBytes = 64 * 1024 * 1024; // string bytes fetched, per document
    static constexpr int maxParentDepth = 32;

    explicit AnnotRecorder(XRef *xrefA) : xref(xrefA) { }

    // Reads the annotations of a page (in drawing order) under the default transform <ctm>
    // (user space to device space) of a page <pageW> by <pageH> in device space.
    void recordPage(const std::vector<Annot *> &annots, const std::array<double, 6> &ctm, double pageW, double pageH);
    const std::vector<AnnotRecord> &records() const { return page; }
    bool truncated() const { return pageTruncated; }
    // Whether the annotation drawn <ordinal>-th on the page (from 1) is a field widget whose
    // value was recorded: the words its appearance drew are not the page's own text.
    bool recordedWidget(int ordinal) const { return ordinal > 0 && static_cast<size_t>(ordinal) <= widgets.size() && widgets[ordinal - 1]; }

private:
    bool record(Annot *annot, const std::array<double, 6> &ctm, double pageW, double pageH);
    Object get(const Object &dict, const char *key);

    XRef *xref;
    std::vector<AnnotRecord> page;
    std::vector<bool> widgets;
    bool pageTruncated = false;
    size_t docRecords = 0;
    // indirect objects fetched for fields, each once per document (strings kept cut to
    // maxValueBytes); nothing more is fetched once a limit is reached
    std::map<Ref, Object> objects;
    size_t docBytes = 0;
    bool exhausted = false;
};

#endif
