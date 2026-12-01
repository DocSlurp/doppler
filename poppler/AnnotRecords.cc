//========================================================================
//
// AnnotRecords.cc
//
// DocSlurp: the link annotations and form field values of a page, for pdftotext -annots.
//
// This file is licensed under the GPLv2 or later
//
//========================================================================

#include <config.h>

#include "AnnotRecords.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <optional>
#include <set>

#include "Annot.h"
#include "Array.h"
#include "Link.h"
#include "UTF.h"
#include "XRef.h"

namespace {

// http, https and mailto, in any case; anything else (javascript:, file:, data:, a relative
// reference) is not a link
bool allowedScheme(const std::string &uri)
{
    const size_t colon = uri.find(':');
    if (colon == std::string::npos || colon == 0 || colon > 6 || colon + 1 >= uri.size()) {
        return false;
    }
    std::string scheme;
    for (size_t i = 0; i < colon; ++i) {
        const char c = uri[i];
        if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z'))) {
            return false;
        }
        scheme += static_cast<char>(c | 0x20);
    }
    return scheme == "http" || scheme == "https" || scheme == "mailto";
}

// The URI with surrounding whitespace trimmed and every byte outside printable ASCII, and the
// characters that cannot appear in a URI as is, percent-encoded.
std::string encodeUri(const std::string &raw)
{
    size_t b = 0, e = raw.size();
    const auto space = [](unsigned char c) { return c <= 0x20 || c == 0x7f; };
    while (b < e && space(raw[b])) {
        ++b;
    }
    while (e > b && space(raw[e - 1])) {
        --e;
    }
    static const char hex[] = "0123456789ABCDEF";
    std::string out;
    out.reserve(e - b);
    for (size_t i = b; i < e; ++i) {
        const auto c = static_cast<unsigned char>(raw[i]);
        if (c <= 0x20 || c >= 0x7f || c == '"' || c == '<' || c == '>' || c == '\\' || c == '^' || c == '`' || c == '{' || c == '|' || c == '}') {
            out += '%';
            out += hex[c >> 4];
            out += hex[c & 15];
        } else {
            out += static_cast<char>(c);
        }
    }
    return out;
}

void appendUtf8(std::string &out, Unicode c)
{
    if (c < 0x80) {
        out += static_cast<char>(c);
    } else if (c < 0x800) {
        out += static_cast<char>(0xc0 | (c >> 6));
        out += static_cast<char>(0x80 | (c & 0x3f));
    } else if (c < 0x10000) {
        out += static_cast<char>(0xe0 | (c >> 12));
        out += static_cast<char>(0x80 | ((c >> 6) & 0x3f));
        out += static_cast<char>(0x80 | (c & 0x3f));
    } else {
        out += static_cast<char>(0xf0 | (c >> 18));
        out += static_cast<char>(0x80 | ((c >> 12) & 0x3f));
        out += static_cast<char>(0x80 | ((c >> 6) & 0x3f));
        out += static_cast<char>(0x80 | (c & 0x3f));
    }
}

// A PDF text string (UTF-16BE or UTF-8 with a byte order mark, else PDFDocEncoding) as UTF-8:
// at most <maxChars> code points (counted in <chars>, shared by the parts of one value),
// control characters and line breaks as single spaces, surrogates, non-characters and U+FFFD
// dropped.
void appendText(std::string &out, const std::string &raw, size_t maxBytes, size_t maxChars, size_t *chars)
{
    std::string_view s(raw);
    if (s.size() > maxBytes) {
        s = s.substr(0, maxBytes);
        if (hasUnicodeByteOrderMark(s) && s.size() % 2 != 0) {
            s = s.substr(0, s.size() - 1);
        }
    }
    bool space = out.empty() || out.back() == ' ';
    for (Unicode c : TextStringToUCS4(s)) {
        if (*chars >= maxChars) {
            break;
        }
        if (c < 0x20 || c == 0x7f || (c >= 0x80 && c < 0xa0) || c == 0x2028 || c == 0x2029) {
            c = ' ';
        }
        if (!UnicodeIsValid(c) || c == 0xfffd || (c >= 0xd800 && c <= 0xdfff)) {
            continue;
        }
        if (c == ' ') {
            if (space) {
                continue;
            }
            space = true;
        } else {
            space = false;
        }
        appendUtf8(out, c);
        ++*chars;
    }
}

void trimSpaces(std::string &s)
{
    while (!s.empty() && s.back() == ' ') {
        s.pop_back();
    }
}

} // namespace

void AnnotRecorder::startPage()
{
    page.clear();
    pageTruncated = false;
}

Object AnnotRecorder::get(const Object &dict, const char *key)
{
    if (!dict.isDict()) {
        return Object::null();
    }
    const Object &nf = dict.dictLookupNF(key);
    if (!nf.isRef()) {
        return nf.copy();
    }
    if (!xref || docObjects >= maxDocObjects) {
        docObjects = maxDocObjects;
        return Object::null();
    }
    ++docObjects;
    return xref->fetch(nf.getRef());
}

bool AnnotRecorder::record(Annot *annot, const std::array<double, 6> &ctm)
{
    if (!annot || (annot->getType() != Annot::typeLink && annot->getType() != Annot::typeWidget)) {
        return false;
    }
    if (page.size() >= maxPageRecords || docRecords >= maxDocRecords || docObjects >= maxDocObjects) {
        pageTruncated = true;
        return false;
    }
    AnnotRecord r;
    {
        double x1, y1, x2, y2;
        annot->getRect(&x1, &y1, &x2, &y2);
        const double xs[2] = { x1, x2 }, ys[2] = { y1, y2 };
        bool first = true;
        for (double ux : xs) {
            for (double uy : ys) {
                const double dx = ctm[0] * ux + ctm[2] * uy + ctm[4];
                const double dy = ctm[1] * ux + ctm[3] * uy + ctm[5];
                if (!std::isfinite(dx) || !std::isfinite(dy)) {
                    return false;
                }
                r.xMin = first ? dx : std::min(r.xMin, dx);
                r.xMax = first ? dx : std::max(r.xMax, dx);
                r.yMin = first ? dy : std::min(r.yMin, dy);
                r.yMax = first ? dy : std::max(r.yMax, dy);
                first = false;
            }
        }
    }
    if (annot->getType() == Annot::typeLink) {
        const LinkAction *action = static_cast<AnnotLink *>(annot)->getAction();
        if (!action || action->getKind() != actionURI || !action->isOk()) {
            return false; // internal destinations and other actions stay plain text
        }
        const std::string &uri = static_cast<const LinkURI *>(action)->getURI();
        if (uri.size() > 4 * maxUriBytes) {
            return false;
        }
        std::string encoded = encodeUri(uri);
        if (encoded.size() > maxUriBytes || !allowedScheme(encoded)) {
            return false;
        }
        r.kind = AnnotRecord::Kind::Link;
        r.value = std::move(encoded);
        page.push_back(std::move(r));
        ++docRecords;
        return false; // a link's words are the page's own text
    }

    // a widget: its field's type, flags and value, inherited through /Parent
    if (annot->getFlags() & (Annot::flagHidden | Annot::flagNoView)) {
        return false;
    }
    const Object &widget = annot->getAnnotObj();
    if (!widget.isDict()) {
        return false;
    }
    // reads that cannot rebuild the cross-reference table (nothing kept past this scope)
    std::optional<XRef::RepairGuard> guard;
    if (xref) {
        guard.emplace(xref);
    }
    Object ft = Object::null(), ff = Object::null(), v = Object::null();
    Object node = widget.copy();
    std::set<Ref> seen;
    for (int depth = 0; depth < maxParentDepth && node.isDict(); ++depth) {
        if (ft.isNull()) {
            ft = get(node, "FT");
        }
        if (ff.isNull()) {
            ff = get(node, "Ff");
        }
        if (v.isNull()) {
            v = get(node, "V");
        }
        if (!ft.isNull() && !ff.isNull() && !v.isNull()) {
            break;
        }
        const Object &parentRef = node.dictLookupNF("Parent");
        if (!parentRef.isRef() || !seen.insert(parentRef.getRef()).second) {
            break;
        }
        node = get(node, "Parent");
    }
    if (docObjects >= maxDocObjects) {
        pageTruncated = true;
        return false;
    }
    const int flags = ff.isInt() ? ff.getInt() : 0;
    size_t chars = 0;
    if (ft.isName("Tx")) {
        if (flags & (1 << 13)) {
            return false; // a password field: its value is not shown
        }
        if (!v.isString()) {
            return false;
        }
        r.kind = AnnotRecord::Kind::Text;
        appendText(r.value, v.getString(), maxValueBytes, maxValueChars, &chars);
    } else if (ft.isName("Ch")) {
        r.kind = AnnotRecord::Kind::Choice;
        if (v.isString()) {
            appendText(r.value, v.getString(), maxValueBytes, maxValueChars, &chars);
        } else if (v.isArray()) {
            size_t bytes = 0;
            for (int i = 0; i < std::min(v.arrayGetLength(), 64) && chars < maxValueChars && bytes < maxValueBytes; ++i) {
                const Object &item = v.getArray()->getNF(i);
                if (!item.isString()) {
                    continue;
                }
                trimSpaces(r.value);
                if (!r.value.empty()) {
                    r.value += ", ";
                }
                appendText(r.value, item.getString(), maxValueBytes - bytes, maxValueChars, &chars);
                bytes += item.getString().size();
            }
        } else {
            return false;
        }
    } else if (ft.isName("Btn")) {
        if (flags & (1 << 16)) {
            return false; // a push button has no value
        }
        r.kind = (flags & (1 << 15)) ? AnnotRecord::Kind::Radio : AnnotRecord::Kind::Checkbox;
        // the state shown (/AS, the widget's own), else the value naming this widget's on
        // state (a key of /AP /N other than Off), or any state but Off without appearances
        const Object as = get(widget, "AS");
        if (as.isName()) {
            r.checked = !as.isName("Off");
        } else {
            std::string onState;
            const Object ap = get(widget, "AP");
            const Object normal = get(ap, "N");
            if (normal.isDict()) {
                for (int i = 0; i < std::min(normal.dictGetLength(), 16) && onState.empty(); ++i) {
                    const char *key = normal.getDict()->getKey(i).c_str();
                    if (key && strcmp(key, "Off") != 0) {
                        onState = key;
                    }
                }
            }
            r.checked = v.isName() && !v.isName("Off") && (onState.empty() || v.getNameString() == onState);
        }
    } else {
        return false; // a signature or an untyped widget
    }
    trimSpaces(r.value);
    if ((r.kind == AnnotRecord::Kind::Text || r.kind == AnnotRecord::Kind::Choice) && r.value.empty()) {
        return false; // nothing to show
    }
    page.push_back(std::move(r));
    ++docRecords;
    return true;
}
