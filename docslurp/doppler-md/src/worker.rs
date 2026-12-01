//! How `pdftomarkdown` runs pdftotext: a process per conversion, or, for `--batch`, jobs of a
//! long-lived `pdftotext -worker` (a fork server: `utils/TextWorker.cc` has the protocol). A
//! worker initialises once and forks a fresh child from that state for every job, so a job
//! costs a fork instead of an exec, dynamic linking and Poppler's initialisation, and no job
//! can see another's state. A worker that stops is restarted for the next job; one that cannot
//! start (a pdftotext without `-worker`) leaves the batch to a process per file.

use std::ffi::OsString;
use std::io::{self, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

/// Resource use of one pdftotext job (from the worker's `wait4`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Usage {
    pub user_us: u64,
    pub sys_us: u64,
    pub max_rss_kib: u64,
    pub wall_us: u64,
}

/// How a pdftotext run ended.
#[derive(Clone, Copy, Debug)]
pub enum Ended {
    /// exit status
    Exited(i32),
    /// killed by this signal
    Signaled(i32),
    /// the worker could not fork (errno) or refused the job
    NotRun(i32),
    /// the worker stopped during the job: its outcome is unknown
    WorkerLost,
}

/// A finished pdftotext run.
#[derive(Clone, Debug)]
pub struct Status {
    pub ended: Ended,
    /// the worker's backstop deadline killed it
    pub deadline: bool,
    pub usage: Option<Usage>,
    /// how a process's own status reads (single runs print it as before)
    shown: Option<String>,
}

impl Status {
    pub fn success(&self) -> bool {
        matches!(self.ended, Ended::Exited(0))
    }

    pub fn code(&self) -> Option<i32> {
        match self.ended {
            Ended::Exited(c) => Some(c),
            _ => None,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(shown) = &self.shown {
            return f.write_str(shown);
        }
        match self.ended {
            Ended::Exited(c) => write!(f, "exited with status {c}"),
            Ended::Signaled(s) if self.deadline => write!(f, "was killed (signal {s}) past the worker's deadline"),
            Ended::Signaled(s) => write!(f, "was killed by signal {s}"),
            Ended::NotRun(e) => write!(f, "could not be started by the worker (error {e})"),
            Ended::WorkerLost => write!(f, "stopped with its worker (the worker is restarted)"),
        }
    }
}

/// Starts pdftotext runs.
pub trait Spawner {
    /// Runs `exe` with `args`; its stdout comes back through [`Text::take_stdout`]. `facts`: a
    /// descriptor the run writes to, and its number there. `deadline`: seconds after which a
    /// worker's job is killed whatever pdftotext's own limit (0: none).
    fn spawn(
        &mut self,
        exe: &Path,
        args: &[OsString],
        facts: Option<(BorrowedFd<'_>, i32)>,
        deadline: u32,
    ) -> io::Result<Text<'_>>;
}

/// A process per run, with stdin inherited (pdftotext may read the PDF from it).
pub struct Processes {
    pub stdin: bool,
}

impl Spawner for Processes {
    fn spawn(
        &mut self,
        exe: &Path,
        args: &[OsString],
        _facts: Option<(BorrowedFd<'_>, i32)>,
        _deadline: u32,
    ) -> io::Result<Text<'_>> {
        Ok(Text::Process(process(exe, args, self.stdin)?))
    }
}

/// pdftotext as a process; the facts descriptor is inherited (the caller made it inheritable
/// at its number).
fn process(exe: &Path, args: &[OsString], stdin: bool) -> io::Result<Child> {
    Command::new(exe)
        .args(args)
        .stdin(if stdin { Stdio::inherit() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}

/// A running pdftotext.
pub enum Text<'a> {
    Process(Child),
    Job { pool: &'a mut Pool, stdout: Option<io::PipeReader>, status: Option<Status> },
}

impl Text<'_> {
    pub fn take_stdout(&mut self) -> Option<Box<dyn Read + '_>> {
        match self {
            Text::Process(c) => c.stdout.take().map(|s| Box::new(s) as Box<dyn Read>),
            Text::Job { stdout, .. } => stdout.take().map(|s| Box::new(s) as Box<dyn Read>),
        }
    }

    /// Stops the run early. A process is killed; a job loses its stdout, so it ends with
    /// EPIPE (or SIGPIPE) at its next write, within its time limit.
    pub fn kill(&mut self) {
        match self {
            Text::Process(c) => {
                let _ = c.kill();
            }
            Text::Job { stdout, .. } => *stdout = None,
        }
    }

    pub fn wait(&mut self) -> io::Result<Status> {
        match self {
            Text::Process(c) => {
                let s = c.wait()?;
                #[cfg(unix)]
                let signal = std::os::unix::process::ExitStatusExt::signal(&s);
                #[cfg(not(unix))]
                let signal = None;
                let ended = match (s.code(), signal) {
                    (Some(c), _) => Ended::Exited(c),
                    (None, Some(sig)) => Ended::Signaled(sig),
                    (None, None) => Ended::Signaled(0),
                };
                Ok(Status { ended, deadline: false, usage: None, shown: Some(s.to_string()) })
            }
            Text::Job { pool, stdout, status } => {
                if let Some(s) = status {
                    return Ok(s.clone());
                }
                // the reader is done with stdout (or gives up on it)
                *stdout = None;
                let s = pool.result();
                *status = Some(s.clone());
                Ok(s)
            }
        }
    }
}

impl Drop for Text<'_> {
    /// A run given up without [`Text::wait`] (an early return) is still ended and collected: a
    /// process is killed and reaped, a job's result is read, so the next job's is not taken
    /// for it.
    fn drop(&mut self) {
        match self {
            Text::Process(c) => {
                let _ = c.kill();
                let _ = c.wait();
            }
            Text::Job { status: None, .. } => {
                let _ = self.wait();
            }
            Text::Job { .. } => {}
        }
    }
}

/// The batch's worker, restarted when it stops; a process per run when none can start.
#[derive(Default)]
pub struct Pool {
    worker: Option<Worker>,
    /// no worker could start: a process per run
    fallback: bool,
    pub started: usize,
    pub lost: usize,
}

impl Pool {
    /// Whether runs go to a worker (false after a worker failed to start).
    pub fn using_worker(&self) -> bool {
        !self.fallback
    }

    /// Starts the worker now, so the batch's header can say whether there is one.
    pub fn start(&mut self, exe: &Path) {
        if self.worker.is_none() && !self.fallback {
            match Worker::start(exe) {
                Ok(w) => {
                    self.worker = Some(w);
                    self.started += 1;
                }
                Err(_) => self.fallback = true,
            }
        }
    }

    fn result(&mut self) -> Status {
        let lost = Status { ended: Ended::WorkerLost, deadline: false, usage: None, shown: None };
        let Some(w) = self.worker.as_mut() else { return lost };
        match w.result() {
            Ok(s) => s,
            Err(_) => {
                self.drop_worker();
                lost
            }
        }
    }

    /// Ends a worker that stopped answering (its process is killed and reaped).
    fn drop_worker(&mut self) {
        if let Some(mut w) = self.worker.take() {
            self.lost += 1;
            let _ = w.child.kill();
            let _ = w.child.wait();
        }
    }
}

impl Pool {
    /// [`Pool::start`] while `facts` (inheritable for a process per run) is kept from the
    /// worker: a worker lives for the batch, and must not hold one file's descriptor open.
    fn start_without(&mut self, exe: &Path, facts: Option<BorrowedFd<'_>>) {
        if self.worker.is_some() || self.fallback {
            return;
        }
        let saved = facts.and_then(|fd| rustix::io::fcntl_getfd(fd).ok().map(|flags| (fd, flags)));
        if let Some((fd, flags)) = saved {
            let _ = rustix::io::fcntl_setfd(fd, flags | rustix::io::FdFlags::CLOEXEC);
        }
        self.start(exe);
        if let Some((fd, flags)) = saved {
            let _ = rustix::io::fcntl_setfd(fd, flags);
        }
    }
}

impl Spawner for Pool {
    fn spawn(
        &mut self,
        exe: &Path,
        args: &[OsString],
        facts: Option<(BorrowedFd<'_>, i32)>,
        deadline: u32,
    ) -> io::Result<Text<'_>> {
        self.start_without(exe, facts.map(|(fd, _)| fd));
        if self.fallback {
            return Ok(Text::Process(process(exe, args, false)?));
        }
        // a job the worker would refuse is refused here, without taking the worker down
        let job = job_frame(args, facts.is_some(), deadline)?;
        // a worker that stopped between jobs fails the submit: one restart, then the job goes on
        let mut attempt = 0;
        let stdout = loop {
            let Some(w) = self.worker.as_mut() else {
                return Ok(Text::Process(process(exe, args, false)?));
            };
            match w.submit(&job, facts) {
                Ok(r) => break r,
                Err(e) => {
                    self.drop_worker();
                    attempt += 1;
                    if attempt > 1 {
                        return Err(e);
                    }
                    self.start_without(exe, facts.map(|(fd, _)| fd));
                }
            }
        };
        Ok(Text::Job { pool: self, stdout: Some(stdout), status: None })
    }
}

/// The JOB1 frame of a job (descriptors attached when it is sent): stdout, then the facts
/// descriptor at its own number when there is one (`facts`).
fn job_frame(args: &[OsString], facts: bool, deadline: u32) -> io::Result<Vec<u8>> {
    if args.len() > MAX_ARGS {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "too many pdftotext arguments"));
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(&deadline.to_le_bytes());
    payload.extend_from_slice(&(1 + u32::from(facts)).to_le_bytes());
    payload.extend_from_slice(&1i32.to_le_bytes());
    // the facts target is filled in by submit (its descriptor number)
    if facts {
        payload.extend_from_slice(&0i32.to_le_bytes());
    }
    payload.extend_from_slice(&(args.len() as u32).to_le_bytes());
    for a in args {
        let bytes = a.as_encoded_bytes();
        if bytes.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a pdftotext argument contains a NUL byte"));
        }
        payload.extend_from_slice(bytes);
        payload.push(0);
    }
    if payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "pdftotext arguments too long"));
    }
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(JOB);
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

impl Drop for Pool {
    fn drop(&mut self) {
        if let Some(mut w) = self.worker.take() {
            // EOF on its control socket ends the worker once its job (if any) is done
            drop(w.ctl);
            let _ = w.child.wait();
        }
    }
}

const HELLO: &[u8; 4] = b"DWK1";
const JOB: &[u8; 4] = b"JOB1";
const RESULT: &[u8; 4] = b"RES1";
const PROTOCOL: u32 = 1;
/// The worker's limits (TextWorker.cc).
const MAX_PAYLOAD: usize = 1 << 20;
const MAX_ARGS: usize = 1024;
const MAX_FDS: usize = 4;

struct Worker {
    child: Child,
    ctl: UnixStream,
}

impl Worker {
    fn start(exe: &Path) -> io::Result<Worker> {
        let (ours, theirs) = UnixStream::pair()?;
        let child = Command::new(exe)
            .args(["-worker", "0"])
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut w = Worker { child, ctl: ours };
        // a pdftotext without -worker exits at once (usage, status 99): EOF, no hello
        let hello = (|| {
            w.ctl.set_read_timeout(Some(Duration::from_secs(30)))?;
            let payload = read_frame(&mut w.ctl, HELLO)?;
            w.ctl.set_read_timeout(None)?;
            if payload.len() != 4 || u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) != PROTOCOL {
                return Err(io::Error::other("not a pdftotext worker of this protocol"));
            }
            Ok(())
        })();
        match hello {
            Ok(()) => Ok(w),
            Err(e) => {
                let _ = w.child.kill();
                let _ = w.child.wait();
                Err(e)
            }
        }
    }

    /// Sends one job (`frame` from [`job_frame`]); its stdout is the returned reader.
    fn submit(&mut self, frame: &[u8], facts: Option<(BorrowedFd<'_>, i32)>) -> io::Result<io::PipeReader> {
        let (reader, writer) = io::pipe()?;
        let mut frame = frame.to_vec();
        let mut fds: Vec<BorrowedFd<'_>> = vec![writer.as_fd()];
        if let Some((fd, n)) = facts {
            fds.push(fd);
            // the second target, after the tag, length, deadline, count and stdout's target
            frame[20..24].copy_from_slice(&n.to_le_bytes());
        }
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err(io::Error::other("cannot attach the descriptors"));
        }
        // the descriptors go with the first bytes; the rest of a short send follows plainly
        let sent = loop {
            match sendmsg(&self.ctl, &[IoSlice::new(&frame)], &mut control, SendFlags::empty()) {
                Ok(n) => break n,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        if sent == 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        self.ctl.write_all(&frame[sent..])?;
        // the worker and its child hold the write end now: EOF comes when the child is done
        drop(writer);
        Ok(reader)
    }

    fn result(&mut self) -> io::Result<Status> {
        let p = read_frame(&mut self.ctl, RESULT)?;
        if p.len() != 48 {
            return Err(io::Error::other("malformed worker result"));
        }
        let i32_at = |k: usize| i32::from_le_bytes([p[k], p[k + 1], p[k + 2], p[k + 3]]);
        let u64_at = |k: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&p[k..k + 8]);
            u64::from_le_bytes(b)
        };
        let ended = match i32_at(0) {
            0 => Ended::Exited(i32_at(4)),
            1 => Ended::Signaled(i32_at(4)),
            _ => Ended::NotRun(i32_at(4)),
        };
        let usage = Usage { user_us: u64_at(16), sys_us: u64_at(24), max_rss_kib: u64_at(32), wall_us: u64_at(40) };
        Ok(Status { ended, deadline: i32_at(8) != 0, usage: Some(usage), shown: None })
    }
}

/// Reads one frame with the tag `want`; its payload.
fn read_frame(r: &mut impl Read, want: &[u8; 4]) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 8];
    r.read_exact(&mut header)?;
    if &header[..4] != want {
        return Err(io::Error::other("unexpected worker frame"));
    }
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(io::Error::other("worker frame too long"));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok(payload)
}
