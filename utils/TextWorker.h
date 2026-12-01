//========================================================================
//
// TextWorker.h
//
// pdftotext -worker FD: a fork server for pdftomarkdown --batch (see TextWorker.cc).
//
// This file is licensed under the GPLv2 or later
//
//========================================================================

#ifndef TEXTWORKER_H
#define TEXTWORKER_H

// Runs jobs read from the control socket `ctlFd` until it is closed: each job is the arguments
// of one pdftotext run and the descriptors it writes to; it runs in a child forked from this
// process (initialised once, never given a document) through `convert` (pdftotext's main), and
// its exit status and resource use are written back. `warm` runs once before the first job.
// Returns the process exit status.
int runTextWorker(const char *ctlFdArg, int (*convert)(int argc, char *argv[]), void (*warm)());

#endif
