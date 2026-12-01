// DocSlurp: the -max-memory address-space limit of pdftotext, pdfpagecount, pdfpagefacts and
// pdfregions. GPLv2 or later.
#ifndef ADDRESSSPACELIMIT_H
#define ADDRESSSPACELIMIT_H

#include <cstdint>
#include <limits>
#ifndef _WIN32
#    include <sys/resource.h>
#endif

// a sanitizer reserves terabytes of address space: a limit would fail every run
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#    define DOPPLER_SANITIZED 1
#elif defined(__has_feature)
#    if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer) || __has_feature(memory_sanitizer)
#        define DOPPLER_SANITIZED 1
#    endif
#endif

// Lowers the soft RLIMIT_AS to <mebibytes> MiB (0: no limit): a small compressed file can make
// Poppler allocate gigabytes. It never raises a soft limit the caller set lower, keeps the hard
// limit, and does nothing on Windows, under a sanitizer, or when the value does not fit rlim_t.
inline void limitAddressSpace(long long mebibytes)
{
#if !defined(_WIN32) && !defined(DOPPLER_SANITIZED)
    if (mebibytes <= 0 || static_cast<uint64_t>(mebibytes) > std::numeric_limits<rlim_t>::max() / (uint64_t(1) << 20)) {
        return;
    }
    const rlim_t bytes = static_cast<rlim_t>(mebibytes) << 20;
    struct rlimit current;
    if (getrlimit(RLIMIT_AS, &current) == 0 && (current.rlim_cur == RLIM_INFINITY || bytes < current.rlim_cur)) {
        const struct rlimit wanted = { bytes, current.rlim_max };
        setrlimit(RLIMIT_AS, &wanted);
    }
#else
    (void)mebibytes;
#endif
}

#endif
