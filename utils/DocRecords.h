//========================================================================
//
// DocRecords.h
//
// pdftotext -records: the layout pdftomarkdown reads, as length-prefixed binary records
// instead of -bbox-layout XHTML. The reader is docslurp/doppler-md/src/records.rs; the format
// is described there and in docslurp/doppler-md/README.md ("Record handoff").
//
// Every number is sent as the value the XHTML path's reader parses from the text pdftotext
// would have printed: a decimal fixed-point integer m and a scale k (value = +-m / 10^k, which
// the reader divides exactly as it parses "%.kf" text), or, when that cannot be exact (not
// finite, or |m| >= 2^52), the printed text itself.
//
// This file is licensed under the GPLv2 or later
//
//========================================================================

#ifndef DOCRECORDS_H
#define DOCRECORDS_H

#include <algorithm>
#include <charconv>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <string_view>

namespace DocRecords {

// "\x89DPLREC" then the protocol version and the word coordinate scale (3 with
// -compact-layout, 6 without)
inline constexpr char magic[8] = { '\x89', 'D', 'P', 'L', 'R', 'E', 'C', '\n' };
inline constexpr uint8_t version = 1;
// the most payload bytes one record may hold (the reader refuses longer ones)
inline constexpr size_t maxRecord = 64u << 20;

enum Type : uint8_t
{
    Page = 0x10,
    PageEnd = 0x11,
    Flow = 0x12,
    Block = 0x13,
    Line = 0x14,
    LineEnd = 0x15,
    Font = 0x16,
    Word = 0x17,
    RawWord = 0x18,
    Rule = 0x19,
    Image = 0x1a,
    Graphic = 0x1b,
    XrefRebuilt = 0x1c,
    Link = 0x1d,
    Field = 0x1e,
    End = 0x1f,
};

// Page flags
inline constexpr unsigned pageRulesTruncated = 1u << 0;
inline constexpr unsigned pageContentTruncated = 1u << 1;
inline constexpr unsigned pageImagesTruncated = 1u << 2;
inline constexpr unsigned pageXrefRebuilt = 1u << 3;
inline constexpr unsigned pageNumber = 1u << 4;
inline constexpr unsigned pageScan = 1u << 5;
inline constexpr unsigned pageCrop = 1u << 6;
inline constexpr unsigned pageAnnotsTruncated = 1u << 7;

// Word flags
inline constexpr unsigned wordSpaceAfter = 1u << 0;
inline constexpr unsigned wordInvisible = 1u << 1;
// bits 2-3: rotation 1, 2 or 3 (anything else is 0)
inline constexpr unsigned wordWidget = 1u << 4;

// Field kinds
enum FieldKind : uint8_t
{
    FieldText = 1,
    FieldChoice = 2,
    FieldCheckbox = 3,
    FieldRadio = 4,
};

// Image flags
inline constexpr unsigned imageMask = 1u << 0;
inline constexpr unsigned imageRef = 1u << 1;
inline constexpr unsigned imageSmask = 1u << 2;
inline constexpr unsigned imageOrient0 = 1u << 3;
inline constexpr unsigned imageOverlaid0 = 1u << 4;
inline constexpr unsigned imageCopyable = 1u << 5;

// The decimal digits printf("%.<k>f", x) prints for |x|, as an integer: |x| * 10^k rounded to
// nearest, ties to even (glibc printf and std::to_chars round the exact binary value so). False
// when that is not certain to be exact: x not finite, or |x| * 10^k at or above 2^52.
inline bool fixedDigits(double x, int k, uint64_t *m, bool *negative)
{
    static constexpr double pow10[] = { 1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6 };
    if (!std::isfinite(x) || k < 0 || k > 6) {
        return false;
    }
    *negative = std::signbit(x);
    const double a = std::fabs(x);
    const double s = pow10[k];
    const double p = a * s;
    if (!(p < 4503599627370496.0)) { // 2^52: ulp(p) <= 0.5 below it
        return false;
    }
    // a * s == p + e exactly, |e| <= ulp(p) / 2
    const double e = std::fma(a, s, -p);
    const double f = std::floor(p);
    // p - f is exact (a multiple of ulp(p) below 1); so is r - 0.5 when r >= 0.25, and below
    // that its sign is all that is used
    const double d = (p - f) - 0.5;
    bool up;
    if (d > 0) {
        up = true; // d >= ulp(p) > |e|
    } else if (d < 0) {
        up = false; // likewise
    } else if (e != 0) {
        up = e > 0;
    } else {
        up = std::fmod(f, 2.0) != 0; // an exact tie: to even
    }
    *m = static_cast<uint64_t>(f) + (up ? 1 : 0);
    return true;
}

// Builds records into a buffer that the caller writes out (at least once per page).
class Writer
{
public:
    std::string out;

    void start(int wordScale)
    {
        out.append(magic, sizeof(magic));
        out += static_cast<char>(version);
        out += static_cast<char>(wordScale);
    }

    // a record: begin(), fields, end()
    void begin(Type type)
    {
        pending = type;
        rec.clear();
    }
    // false when the payload is too long for a record (nothing is added)
    bool end()
    {
        if (rec.size() > maxRecord) {
            return false;
        }
        out += static_cast<char>(pending);
        varint(out, rec.size());
        out += rec;
        return true;
    }
    void empty(Type type)
    {
        out += static_cast<char>(type);
        out += '\0';
    }

    void u(uint64_t v) { varint(rec, v); }
    void i(int64_t v) { varint(rec, (static_cast<uint64_t>(v) << 1) ^ static_cast<uint64_t>(v >> 63)); }
    void byte(uint8_t v) { rec += static_cast<char>(v); }
    void bytes(std::string_view s)
    {
        varint(rec, s.size());
        rec.append(s.data(), s.size());
    }
    // A number as printf("%.<k>f") prints it: (m << 2) | (negative << 1) when exact, else 1 and
    // the text.
    void num(double x, int k)
    {
        uint64_t m;
        bool negative;
        if (fixedDigits(x, k, &m, &negative)) {
            varint(rec, (m << 2) | (negative ? 2 : 0));
        } else {
            char text[400];
            const int n = snprintf(text, sizeof(text), "%.*f", k, x);
            varint(rec, 1);
            bytes(std::string_view(text, n < 0 ? 0 : std::min<size_t>(static_cast<size_t>(n), sizeof(text) - 1)));
        }
    }
    // a number known to have an exact fixed-point form (see fixedDigits)
    void fixed(uint64_t m, bool negative) { varint(rec, (m << 2) | (negative ? 2 : 0)); }

    bool flush(FILE *f)
    {
        const bool ok = out.empty() || fwrite(out.data(), 1, out.size(), f) == out.size();
        out.clear();
        return ok;
    }

private:
    std::string rec;
    Type pending = End;

    static void varint(std::string &s, uint64_t v)
    {
        while (v >= 0x80) {
            s += static_cast<char>((v & 0x7f) | 0x80);
            v >>= 7;
        }
        s += static_cast<char>(v);
    }
};

} // namespace DocRecords

#endif
