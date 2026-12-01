//========================================================================
//
// TextWorker.cc
//
// pdftotext -worker FD: a fork server for pdftomarkdown --batch. Starting pdftotext costs an
// exec, dynamic linking and Poppler's global initialisation (GlobalParams); for a one-page PDF
// that is about half of the conversion. The worker pays it once: it initialises, then for each
// job forks a child that runs pdftotext's main with the job's arguments, exactly as a fresh
// process would. Every job gets a child forked from the same initialised state, which has never
// opened a document, so nothing one document does (caches, globals, heap) can reach another's
// output, and a child that crashes, runs out of memory or past its time limit takes only its
// own job with it.
//
// Protocol on the control socket (a Unix stream socket, normally the worker's stdin): frames of
// a 4-byte tag, a little-endian u32 payload length, then the payload.
//   worker -> client, once: "DWK1", u32 protocol version (1)
//   client -> worker: "JOB1" with the job's descriptors attached (SCM_RIGHTS, at most 4):
//     u32 deadline seconds (0: none; past it the child is killed with SIGKILL), u32 descriptor
//     count (must be the number attached), i32 target number of each descriptor in the child
//     (1, or 3 to 2^20; the first is usually 1, stdout), u32 argument count (at most 1024), then
//     each argument NUL-terminated (argv[1] onwards). At most 1 MiB.
//   worker -> client, per job, after the child has exited: "RES1": i32 kind (0 exited, 1 killed
//     by a signal, 2 fork failed, 3 malformed job), i32 exit status, signal or errno, i32 1 when
//     the deadline killed it, i32 0, then u64 user CPU us, u64 system CPU us, u64 peak RSS KiB,
//     u64 wall-clock us of the child.
// The job's output is its descriptors: the client reads stdout to EOF, then the result. The
// worker closes its copies of the descriptors as soon as the child has them, and exits when the
// control socket is closed.
//
// This file is licensed under the GPLv2 or later
//
//========================================================================

#include "config.h"

#include "TextWorker.h"

#include <cstdio>

#ifndef _WIN32
#    include <algorithm>
#    include <cerrno>
#    include <chrono>
#    include <climits>
#    include <csignal>
#    include <cstdint>
#    include <cstdlib>
#    include <cstring>
#    include <string>
#    include <vector>
#    include <fcntl.h>
#    include <sys/resource.h>
#    include <sys/socket.h>
#    include <sys/types.h>
#    include <sys/uio.h>
#    include <sys/wait.h>
#    include <unistd.h>
#    ifdef __linux__
#        include <sys/prctl.h>
#    endif

namespace {

constexpr uint32_t protocolVersion = 1;
constexpr uint32_t maxPayload = 1u << 20;
constexpr uint32_t maxArgs = 1024;
constexpr size_t maxFds = 4;

enum ResultKind : int32_t
{
    kindExited = 0,
    kindSignaled = 1,
    kindForkFailed = 2,
    kindBadJob = 3,
};

struct Job
{
    uint32_t deadline = 0;
    std::vector<int> targets;
    std::vector<std::string> args;
};

struct Result
{
    int32_t kind = kindBadJob;
    int32_t value = 0;
    int32_t deadlineKilled = 0;
    uint64_t userUs = 0, sysUs = 0, maxRssKib = 0, wallUs = 0;
};

// the running child, killed by the deadline's SIGALRM (it is not reaped until the alarm is off,
// so the pid cannot have been reused when the handler kills it)
volatile sig_atomic_t jobPid = 0;
volatile sig_atomic_t deadlinePassed = 0;

void onDeadline(int /*sig*/)
{
    const pid_t pid = jobPid;
    if (pid > 0) {
        kill(pid, SIGKILL);
    }
    deadlinePassed = 1;
}

void putU32(std::string &s, uint32_t v)
{
    for (int i = 0; i < 4; ++i) {
        s.push_back(static_cast<char>((v >> (8 * i)) & 0xff));
    }
}

void putU64(std::string &s, uint64_t v)
{
    for (int i = 0; i < 8; ++i) {
        s.push_back(static_cast<char>((v >> (8 * i)) & 0xff));
    }
}

uint32_t getU32(const unsigned char *p)
{
    return static_cast<uint32_t>(p[0]) | (static_cast<uint32_t>(p[1]) << 8) | (static_cast<uint32_t>(p[2]) << 16) | (static_cast<uint32_t>(p[3]) << 24);
}

bool writeAll(int fd, const std::string &s)
{
    size_t done = 0;
    while (done < s.size()) {
        const ssize_t n = write(fd, s.data() + done, s.size() - done);
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n <= 0) {
            return false;
        }
        done += static_cast<size_t>(n);
    }
    return true;
}

bool readAll(int fd, unsigned char *buf, size_t size)
{
    size_t done = 0;
    while (done < size) {
        const ssize_t n = read(fd, buf + done, size - done);
        if (n < 0 && errno == EINTR) {
            continue;
        }
        if (n <= 0) {
            return false;
        }
        done += static_cast<size_t>(n);
    }
    return true;
}

bool sendFrame(int fd, const char *tag, const std::string &payload)
{
    std::string frame(tag, 4);
    putU32(frame, static_cast<uint32_t>(payload.size()));
    frame += payload;
    return writeAll(fd, frame);
}

void closeAll(std::vector<int> &fds)
{
    for (const int fd : fds) {
        close(fd);
    }
    fds.clear();
}

// Reads a frame header and the descriptors sent with it. False at EOF or on an error (then no
// descriptor is left open).
bool readHeader(int ctl, unsigned char header[8], std::vector<int> &fds)
{
    struct iovec iov;
    iov.iov_base = header;
    iov.iov_len = 8;
    union {
        struct cmsghdr align;
        char buf[CMSG_SPACE(sizeof(int) * maxFds)];
    } control;
    memset(&control, 0, sizeof(control));
    struct msghdr msg;
    memset(&msg, 0, sizeof(msg));
    msg.msg_iov = &iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.buf;
    msg.msg_controllen = sizeof(control.buf);
    ssize_t n;
    do {
#    ifdef MSG_CMSG_CLOEXEC
        n = recvmsg(ctl, &msg, MSG_CMSG_CLOEXEC);
#    else
        n = recvmsg(ctl, &msg, 0);
#    endif
    } while (n < 0 && errno == EINTR);
    if (n > 0) {
        for (struct cmsghdr *c = CMSG_FIRSTHDR(&msg); c; c = CMSG_NXTHDR(&msg, c)) {
            if (c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS || c->cmsg_len < CMSG_LEN(0)) {
                continue;
            }
            const size_t count = (c->cmsg_len - CMSG_LEN(0)) / sizeof(int);
            const unsigned char *data = CMSG_DATA(c);
            for (size_t i = 0; i < count; ++i) {
                int fd;
                memcpy(&fd, data + i * sizeof(int), sizeof(int));
                fcntl(fd, F_SETFD, FD_CLOEXEC);
                fds.push_back(fd);
            }
        }
    }
    if (n <= 0 || (msg.msg_flags & MSG_CTRUNC) || (n < 8 && !readAll(ctl, header + n, 8 - static_cast<size_t>(n)))) {
        closeAll(fds);
        return false;
    }
    return true;
}

bool parseJob(const std::vector<unsigned char> &p, size_t fdCount, Job &job)
{
    size_t at = 0;
    auto u32 = [&](uint32_t &v) {
        if (p.size() - at < 4) {
            return false;
        }
        v = getU32(p.data() + at);
        at += 4;
        return true;
    };
    uint32_t count = 0, argc = 0;
    if (!u32(job.deadline) || !u32(count) || count != fdCount || count > maxFds) {
        return false;
    }
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t t;
        if (!u32(t) || t > (1u << 20) || t == 0 || t == 2) {
            return false;
        }
        for (const int other : job.targets) {
            if (other == static_cast<int>(t)) {
                return false;
            }
        }
        job.targets.push_back(static_cast<int>(t));
    }
    if (!u32(argc) || argc > maxArgs) {
        return false;
    }
    for (uint32_t i = 0; i < argc; ++i) {
        const void *nul = memchr(p.data() + at, 0, p.size() - at);
        if (!nul) {
            return false;
        }
        const size_t len = static_cast<const unsigned char *>(nul) - (p.data() + at);
        job.args.emplace_back(reinterpret_cast<const char *>(p.data() + at), len);
        at += len + 1;
    }
    return at == p.size();
}

[[noreturn]] void runChild(int ctl, const Job &job, const std::vector<int> &fds, int (*convert)(int, char *[]))
{
#    ifdef __linux__
    // a worker that dies takes its job with it
    prctl(PR_SET_PDEATHSIG, SIGKILL);
#    endif
    // as a freshly started pdftotext: default dispositions, nothing blocked
    signal(SIGALRM, SIG_DFL);
    signal(SIGPIPE, SIG_DFL);
    sigset_t none;
    sigemptyset(&none);
    sigprocmask(SIG_SETMASK, &none, nullptr);
    close(ctl);
    // move the descriptors above every target first, so no dup2 closes one still to be placed
    // and no target is closed afterwards
    int above = 64;
    for (const int t : job.targets) {
        above = std::max(above, t + 1);
    }
    std::vector<int> moved;
    for (const int fd : fds) {
        const int m = fcntl(fd, F_DUPFD_CLOEXEC, above);
        if (m < 0) {
            _exit(127);
        }
        close(fd);
        moved.push_back(m);
    }
    for (size_t i = 0; i < moved.size(); ++i) {
        if (dup2(moved[i], job.targets[i]) < 0) {
            _exit(127);
        }
    }
    for (const int m : moved) {
        close(m);
    }
    const int devNull = open("/dev/null", O_RDONLY);
    if (devNull < 0 || (devNull != 0 && dup2(devNull, 0) < 0)) {
        _exit(127);
    }
    if (devNull != 0) {
        close(devNull);
    }
    std::vector<std::string> args = job.args;
    std::vector<char *> argv;
    static char name[] = "pdftotext";
    argv.push_back(name);
    for (std::string &a : args) {
        argv.push_back(a.data());
    }
    argv.push_back(nullptr);
    // exit, not _exit: stdout is flushed as when main returns
    std::exit(convert(static_cast<int>(argv.size() - 1), argv.data()));
}

Result runJob(int ctl, const Job &job, std::vector<int> &fds, int (*convert)(int, char *[]))
{
    Result r;
    const auto start = std::chrono::steady_clock::now();
    fflush(nullptr);
    const pid_t pid = fork();
    if (pid < 0) {
        r.kind = kindForkFailed;
        r.value = errno;
        return r;
    }
    if (pid == 0) {
        runChild(ctl, job, fds, convert);
    }
    // the child has its copies: the reader sees EOF when the child is done
    closeAll(fds);
    deadlinePassed = 0;
    jobPid = pid;
    if (job.deadline > 0) {
        alarm(job.deadline);
    }
    // wait without reaping, so the alarm can still kill this pid and no other
    siginfo_t info;
    for (;;) {
        memset(&info, 0, sizeof(info));
        if (waitid(P_PID, static_cast<id_t>(pid), &info, WEXITED | WNOWAIT) == 0) {
            break;
        }
        if (errno != EINTR) {
            break;
        }
    }
    alarm(0);
    jobPid = 0;
    int status = 0;
    struct rusage ru;
    memset(&ru, 0, sizeof(ru));
    pid_t w;
    do {
        w = wait4(pid, &status, 0, &ru);
    } while (w < 0 && errno == EINTR);
    const auto wall = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - start).count();
    if (w != pid) {
        r.kind = kindForkFailed;
        r.value = errno;
        return r;
    }
    if (WIFEXITED(status)) {
        r.kind = kindExited;
        r.value = WEXITSTATUS(status);
    } else {
        r.kind = kindSignaled;
        r.value = WIFSIGNALED(status) ? WTERMSIG(status) : 0;
    }
    // the alarm may fire just after a child exited by itself: only a killed one counts
    r.deadlineKilled = deadlinePassed && r.kind == kindSignaled ? 1 : 0;
    r.userUs = static_cast<uint64_t>(ru.ru_utime.tv_sec) * 1000000 + static_cast<uint64_t>(ru.ru_utime.tv_usec);
    r.sysUs = static_cast<uint64_t>(ru.ru_stime.tv_sec) * 1000000 + static_cast<uint64_t>(ru.ru_stime.tv_usec);
#    ifdef __APPLE__
    r.maxRssKib = static_cast<uint64_t>(ru.ru_maxrss) / 1024;
#    else
    r.maxRssKib = static_cast<uint64_t>(ru.ru_maxrss);
#    endif
    r.wallUs = wall > 0 ? static_cast<uint64_t>(wall) : 0;
    return r;
}

bool sendResult(int ctl, const Result &r)
{
    std::string p;
    putU32(p, static_cast<uint32_t>(r.kind));
    putU32(p, static_cast<uint32_t>(r.value));
    putU32(p, static_cast<uint32_t>(r.deadlineKilled));
    putU32(p, 0);
    putU64(p, r.userUs);
    putU64(p, r.sysUs);
    putU64(p, r.maxRssKib);
    putU64(p, r.wallUs);
    return sendFrame(ctl, "RES1", p);
}

} // namespace

int runTextWorker(const char *ctlFdArg, int (*convert)(int argc, char *argv[]), void (*warm)())
{
    char *end = nullptr;
    errno = 0;
    const long v = strtol(ctlFdArg, &end, 10);
    int sockType = 0;
    socklen_t sockTypeLen = sizeof(sockType);
    if (errno != 0 || end == ctlFdArg || *end != '\0' || v < 0 || v > INT_MAX || getsockopt(static_cast<int>(v), SOL_SOCKET, SO_TYPE, &sockType, &sockTypeLen) != 0 || sockType != SOCK_STREAM) {
        fprintf(stderr, "pdftotext: -worker needs the descriptor of a Unix stream socket\n");
        return 99;
    }
    const int ctl = static_cast<int>(v);
    // a client that goes away is EOF or EPIPE, not a signal
    signal(SIGPIPE, SIG_IGN);
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = onDeadline;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = 0;
    sigaction(SIGALRM, &sa, nullptr);
    warm();
    std::string hello;
    putU32(hello, protocolVersion);
    if (!sendFrame(ctl, "DWK1", hello)) {
        return 1;
    }
    for (;;) {
        unsigned char header[8];
        std::vector<int> fds;
        if (!readHeader(ctl, header, fds)) {
            return 0;
        }
        const uint32_t len = getU32(header + 4);
        if (memcmp(header, "JOB1", 4) != 0 || len > maxPayload) {
            closeAll(fds);
            return 2;
        }
        std::vector<unsigned char> payload(len);
        if (len > 0 && !readAll(ctl, payload.data(), len)) {
            closeAll(fds);
            return 2;
        }
        Job job;
        Result r;
        if (parseJob(payload, fds.size(), job)) {
            r = runJob(ctl, job, fds, convert);
        }
        closeAll(fds);
        if (!sendResult(ctl, r)) {
            return 1;
        }
    }
}

#else

int runTextWorker(const char * /*ctlFdArg*/, int (*/*convert*/)(int argc, char *argv[]), void (*/*warm*/)())
{
    fprintf(stderr, "pdftotext: -worker is not supported on this platform\n");
    return 99;
}

#endif
