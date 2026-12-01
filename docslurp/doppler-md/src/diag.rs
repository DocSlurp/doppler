//! Diagnostics of the `doppler-md` and `pdftomarkdown` binaries: messages and the `--report`
//! line go to stderr, or, while a `pdftomarkdown --batch` file is converted, into that file's
//! result line. Included by both with `mod diag;` (not part of the library API).

use std::cell::RefCell;

/// What one conversion said, captured instead of printed.
#[derive(Default)]
pub struct Captured {
    pub messages: Vec<String>,
    pub report: Option<String>,
}

/// The most messages one capture keeps (and the longest each), so a result line stays bounded.
const MAX_MESSAGES: usize = 32;
const MAX_MESSAGE_BYTES: usize = 4096;

thread_local! {
    static CAPTURE: RefCell<Option<Captured>> = const { RefCell::new(None) };
}

/// Captures every message and report of this thread until [`end_capture`].
#[allow(dead_code)] // pdftomarkdown only
pub fn begin_capture() {
    CAPTURE.with(|c| *c.borrow_mut() = Some(Captured::default()));
}

/// Stops capturing and returns what was captured.
#[allow(dead_code)] // pdftomarkdown only
pub fn end_capture() -> Captured {
    CAPTURE.with(|c| c.borrow_mut().take()).unwrap_or_default()
}

/// A diagnostic line (no trailing newline).
pub fn message(msg: String) {
    let msg = CAPTURE.with(|c| match c.borrow_mut().as_mut() {
        Some(cap) => {
            if cap.messages.len() < MAX_MESSAGES {
                let mut m = msg;
                if m.len() > MAX_MESSAGE_BYTES {
                    let mut end = MAX_MESSAGE_BYTES;
                    while !m.is_char_boundary(end) {
                        end -= 1;
                    }
                    m.truncate(end);
                }
                cap.messages.push(m);
            }
            None
        }
        None => Some(msg),
    });
    if let Some(msg) = msg {
        std::eprintln!("{msg}");
    }
}

/// The `--report` JSON line.
pub fn report(json: String) {
    let json = CAPTURE.with(|c| match c.borrow_mut().as_mut() {
        Some(cap) => {
            cap.report = Some(json);
            None
        }
        None => Some(json),
    });
    if let Some(json) = json {
        std::eprintln!("{json}");
    }
}

/// Usage text after a usage error: on stderr, not into a batch file's result line.
#[allow(dead_code)] // pdftomarkdown only
pub fn usage(text: &str) {
    if CAPTURE.with(|c| c.borrow().is_none()) {
        std::eprint!("{text}");
    }
}
