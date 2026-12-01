// DocRecords::fixedDigits must give exactly the digits printf("%.<k>f") and
// std::to_chars(fixed, k) print, for every value it accepts, and accept every finite value
// below its bound. Random doubles of every magnitude, random decimals, exact ties (odd
// multiples of 2^-n), the neighbours of rounding boundaries, zeros and the edges of the range.

#include "DocRecords.h"

#include <cfloat>
#include <cinttypes>
#include <cstdio>
#include <cstring>
#include <limits>
#include <random>
#include <string>

static long failures = 0;
static long checked = 0;

static std::string expected(double x, int k)
{
    char a[400], b[400];
    snprintf(a, sizeof(a), "%.*f", k, x);
    const auto r = std::to_chars(b, b + sizeof(b), x, std::chars_format::fixed, k);
    *r.ptr = '\0';
    if (strcmp(a, b) != 0) {
        fprintf(stderr, "printf and to_chars differ for %a at %d: %s %s\n", x, k, a, b);
        ++failures;
    }
    return a;
}

static void check(double x, int k)
{
    ++checked;
    uint64_t m;
    bool negative;
    const bool ok = DocRecords::fixedDigits(x, k, &m, &negative);
    const double bound = 4503599627370496.0;
    const bool should = std::isfinite(x) && std::fabs(x) * [k] {
        double s = 1;
        for (int i = 0; i < k; ++i) {
            s *= 10;
        }
        return s;
    }() < bound;
    if (ok != should) {
        fprintf(stderr, "fixedDigits(%a, %d) accepted %d, expected %d\n", x, k, ok, should);
        ++failures;
        return;
    }
    if (!ok) {
        return;
    }
    // the text these digits make
    char digits[32];
    snprintf(digits, sizeof(digits), "%0*" PRIu64, k + 1, m);
    std::string text = negative ? "-" : "";
    const size_t point = strlen(digits) - k;
    text.append(digits, point);
    if (k > 0) {
        text += '.';
        text += digits + point;
    }
    const std::string want = expected(x, k);
    if (text != want) {
        fprintf(stderr, "fixedDigits(%a, %d) = %s, printf says %s\n", x, k, text.c_str(), want.c_str());
        ++failures;
    }
}

int main()
{
    std::mt19937_64 rng(20261201);
    const int scales[] = { 0, 1, 2, 3, 6 };
    for (int k : scales) {
        // specials and edges
        for (double x : { 0.0, -0.0, 1.0, -1.0, 0.5, 1.5, 2.5, -2.5, 0.125, 0.375, 0.0625, 100.0625, 1e-300, -1e-300, DBL_MIN, -DBL_MIN, 4.9e-324, 1e15, 4.5e15, 4503599627370495.5, 1e300, DBL_MAX,
                          std::numeric_limits<double>::infinity(), -std::numeric_limits<double>::infinity(), std::numeric_limits<double>::quiet_NaN(), -std::numeric_limits<double>::quiet_NaN() }) {
            check(x, k);
            check(std::nextafter(x, 0.0), k);
            check(std::nextafter(x, INFINITY), k);
        }
        // the largest accepted values and their neighbours
        double s = 1;
        for (int i = 0; i < k; ++i) {
            s *= 10;
        }
        const double top = 4503599627370496.0 / s;
        for (int i = -3; i <= 3; ++i) {
            double x = top;
            for (int j = 0; j < (i < 0 ? -i : i); ++j) {
                x = std::nextafter(x, i < 0 ? 0.0 : INFINITY);
            }
            check(x, k);
            check(-x, k);
        }
        // random bit patterns (all magnitudes)
        for (int i = 0; i < 300000; ++i) {
            uint64_t bits = rng();
            double x;
            memcpy(&x, &bits, sizeof(x));
            check(x, k);
        }
        // random values of page-coordinate size, and their neighbours
        std::uniform_real_distribution<double> page(-20000.0, 20000.0);
        for (int i = 0; i < 300000; ++i) {
            const double x = page(rng);
            check(x, k);
            check(std::nextafter(x, 0.0), k);
        }
        // decimals with up to 9 places (what PDF coordinates usually are) and halfway points
        std::uniform_int_distribution<int64_t> whole(-5000000000LL, 5000000000LL);
        for (int i = 0; i < 300000; ++i) {
            const int places = static_cast<int>(rng() % 10);
            double p = 1;
            for (int j = 0; j < places; ++j) {
                p *= 10;
            }
            const double x = static_cast<double>(whole(rng)) / p;
            check(x, k);
            const double half = (std::floor(x * s) + 0.5) / s;
            check(half, k);
            check(std::nextafter(half, 0.0), k);
            check(std::nextafter(half, INFINITY), k);
        }
        // exact ties: odd multiples of 2^-n, n up to 12
        for (int n = 1; n <= 12; ++n) {
            for (int64_t odd = -4001; odd <= 4001; odd += 2) {
                check(std::ldexp(static_cast<double>(odd), -n), k);
                check(std::ldexp(static_cast<double>(odd), -n) + 1000.0, k);
            }
        }
    }
    printf("%ld values checked, %ld failures\n", checked, failures);
    return failures == 0 ? 0 : 1;
}
