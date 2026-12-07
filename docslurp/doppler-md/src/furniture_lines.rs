//! The lines a conversion removed as running headers, footers and page numbers
//! (`pdftomarkdown --furniture-out FILE`), for a caller that wants them as context: a field
//! printed only in a running header (a form number, a period, a party's name) is otherwise
//! gone from the Markdown. The Markdown does not change.
//!
//! JSON Lines, schema [`SCHEMA`], ASCII only (escaped as the page facts are):
//!
//! ```text
//! {"type":"header","schema":"doppler-furniture/1"}
//! {"type":"line","page":3,"edge":"top","text":"ACME Corp. Form 10-K 2025"}
//! {"type":"end","lines":1,"truncated":false}
//! ```
//!
//! The text is the document's and untrusted.

use crate::model::Page;

/// The file's schema (its header line).
pub const SCHEMA: &str = "doppler-furniture/1";
/// The most lines kept from one page.
pub const MAX_PAGE_LINES: usize = 8;
/// The most characters kept of one line (cut on a character boundary).
pub const MAX_LINE_CHARS: usize = 512;
/// The most lines kept from one document.
pub const MAX_DOC_LINES: usize = 20_000;

/// Which margin a removed line was in: the upper or the lower half of its page, by baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
}

impl Edge {
    pub fn as_str(self) -> &'static str {
        match self {
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        }
    }
}

/// One removed line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FurnitureLine {
    /// the PDF page number, as `--page-markers` prints it
    pub page: u32,
    pub edge: Edge,
    /// the line's text, at most [`MAX_LINE_CHARS`] characters
    pub text: String,
}

/// The removed lines of the pages written, in the order they were written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FurnitureLines {
    pub lines: Vec<FurnitureLine>,
    /// a cap ([`MAX_PAGE_LINES`], [`MAX_LINE_CHARS`] or [`MAX_DOC_LINES`]) left something out
    pub truncated: bool,
}

impl FurnitureLines {
    /// Adds the lines of `page` that `drop` marks, for the page numbered `number`.
    pub(crate) fn add_page(&mut self, page: &Page, drop: &[bool], number: u32) {
        let mut on_page = 0;
        for (line, _) in page.lines.iter().zip(drop).filter(|(_, d)| **d) {
            let text = line.text();
            if text.trim().is_empty() {
                continue;
            }
            if on_page >= MAX_PAGE_LINES || self.lines.len() >= MAX_DOC_LINES {
                self.truncated = true;
                break;
            }
            on_page += 1;
            let text = match text.char_indices().nth(MAX_LINE_CHARS) {
                Some((cut, _)) => {
                    self.truncated = true;
                    &text[..cut]
                }
                None => text,
            };
            let edge = if line.base() < page.height / 2.0 { Edge::Top } else { Edge::Bottom };
            self.lines.push(FurnitureLine { page: number, edge, text: text.to_string() });
        }
    }

    /// The file's contents: a header line, a line per removed line, an end line.
    pub fn to_jsonl(&self) -> String {
        let mut s = format!("{{\"type\":\"header\",\"schema\":\"{SCHEMA}\"}}\n");
        for l in &self.lines {
            s.push_str(&format!("{{\"type\":\"line\",\"page\":{},\"edge\":\"{}\",\"text\":", l.page, l.edge.as_str()));
            json_ascii(&l.text, &mut s);
            s.push_str("}\n");
        }
        s.push_str(&format!("{{\"type\":\"end\",\"lines\":{},\"truncated\":{}}}\n", self.lines.len(), self.truncated));
        s
    }
}

/// `t` as a JSON string of ASCII only, as the page facts write strings: printable ASCII but
/// `"`, `\`, `<`, `>` and `&` as itself, everything else as `\uXXXX` (lower-case hex; a
/// surrogate pair above U+FFFF).
pub fn json_ascii(t: &str, out: &mut String) {
    out.push('"');
    for c in t.chars() {
        let u = c as u32;
        if (0x20..0x7f).contains(&u) && !matches!(c, '"' | '\\' | '<' | '>' | '&') {
            out.push(c);
        } else if u >= 0x10000 {
            let v = u - 0x10000;
            out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xd800 + (v >> 10), 0xdc00 + (v & 0x3ff)));
        } else {
            out.push_str(&format!("\\u{u:04x}"));
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(t: &str) -> String {
        let mut s = String::new();
        json_ascii(t, &mut s);
        s
    }

    #[test]
    fn escapes_to_ascii() {
        assert_eq!(esc("Plain text 1/2"), "\"Plain text 1/2\"");
        assert_eq!(esc("a\"b\\c<d>&e"), "\"a\\u0022b\\u005cc\\u003cd\\u003e\\u0026e\"");
        assert_eq!(esc("tab\there\n\u{7f}"), "\"tab\\u0009here\\u000a\\u007f\"");
        assert_eq!(esc("Société — 日本"), "\"Soci\\u00e9t\\u00e9 \\u2014 \\u65e5\\u672c\"");
        assert_eq!(esc("𝔸"), "\"\\ud835\\udd38\"");
        assert!(esc("Société\u{1F600}\u{0}").is_ascii());
    }

    #[test]
    fn empty_file() {
        assert_eq!(
            FurnitureLines::default().to_jsonl(),
            "{\"type\":\"header\",\"schema\":\"doppler-furniture/1\"}\n{\"type\":\"end\",\"lines\":0,\"truncated\":false}\n"
        );
    }
}
