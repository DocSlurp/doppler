//! The record handoff: `pdftotext -bbox-layout -wordmeta -records` writes the layout as binary
//! records (`utils/DocRecords.h`) instead of XHTML, and [`Reader`] builds the same pages and
//! [`ParseReport`] from them that [`model::Parser`] builds from the XHTML of the same run. It
//! goes through the parser's own handlers (`model::ParseState`), so only the values differ in
//! how they arrive, and those are sent so that they come out bit for bit as the XHTML text
//! parses:
//!
//! - A number is the fixed-point form of the text the XHTML prints (`%.2f`, `%.3f` or `%f`):
//!   the integer `m` of its digits with the sign, so that `m / 10^k` is the one division
//!   [`crate::pyc::py_float`] makes for that text. When that form is not exact (not finite, or
//!   too large), the record carries the text itself, and it is parsed as the XHTML would be.
//! - A word whose numbers or colour have no such form goes as the attribute text the XHTML
//!   would print (a raw word), parsed by the XHTML code.
//! - Word text is the bytes before the XHTML escaping; [`raw_word_text`] applies what the
//!   escaping and the XHTML reader do to them.
//!
//! Stream: an 8-byte magic, the protocol version (1) and the word coordinate scale (decimal
//! places), then records: a type byte, the payload length (LEB128) and the payload. Fields are
//! LEB128 integers (signed ones zigzag), single bytes, and byte strings (a length, then the
//! bytes). The stream ends with an end record; nothing may follow it. Every length is bounded
//! (a record by [`MAX_RECORD`], a field by its record), every flag and kind is checked, and
//! every record must be consumed exactly: anything else stops the reader with a
//! [`RecordError`], whose message never contains document data.

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use crate::model::{
    self, Annot, Attrs, CopyClass, ImageAttrs, MAX_PAGE_IMAGES, Page, PageOpen, ParseReport, ParseState, ScanInfo, ScanKind,
    WordAttrs,
};
use crate::pyc::py_float;

/// The first bytes of a record stream.
pub const MAGIC: [u8; 8] = *b"\x89DPLREC\n";
/// The protocol version this reader reads (and nothing else).
pub const VERSION: u8 = 1;
/// The most payload bytes one record may hold.
pub const MAX_RECORD: usize = 64 << 20;
/// The longest number text a record may carry (a `%f` of the largest double is 317 bytes).
const MAX_NUMBER_TEXT: usize = 400;

const PAGE: u8 = 0x10;
const PAGE_END: u8 = 0x11;
const FLOW: u8 = 0x12;
const BLOCK: u8 = 0x13;
const LINE: u8 = 0x14;
const LINE_END: u8 = 0x15;
const FONT: u8 = 0x16;
const WORD: u8 = 0x17;
const RAW_WORD: u8 = 0x18;
const RULE: u8 = 0x19;
const IMAGE: u8 = 0x1a;
const GRAPHIC: u8 = 0x1b;
const XREF_REBUILT: u8 = 0x1c;
const LINK: u8 = 0x1d;
const FIELD: u8 = 0x1e;
const END: u8 = 0x1f;

const PAGE_RULES_TRUNCATED: u64 = 1 << 0;
const PAGE_CONTENT_TRUNCATED: u64 = 1 << 1;
const PAGE_IMAGES_TRUNCATED: u64 = 1 << 2;
const PAGE_XREF_REBUILT: u64 = 1 << 3;
const PAGE_NUMBER: u64 = 1 << 4;
const PAGE_SCAN: u64 = 1 << 5;
const PAGE_CROP: u64 = 1 << 6;
const PAGE_ANNOTS_TRUNCATED: u64 = 1 << 7;
const PAGE_FLAGS: u64 = (1 << 8) - 1;

const WORD_SPACE_AFTER: u64 = 1 << 0;
const WORD_INVISIBLE: u64 = 1 << 1;
const WORD_WIDGET: u64 = 1 << 4;
const WORD_FLAGS: u64 = (1 << 5) - 1;

const IMAGE_MASK: u64 = 1 << 0;
const IMAGE_REF: u64 = 1 << 1;
const IMAGE_SMASK: u64 = 1 << 2;
const IMAGE_ORIENT0: u64 = 1 << 3;
const IMAGE_OVERLAID0: u64 = 1 << 4;
const IMAGE_COPYABLE: u64 = 1 << 5;
const IMAGE_FLAGS: u64 = (1 << 6) - 1;

/// Decimal places of the fixed-point numbers that are not word coordinates.
const RULE_SCALE: usize = 2;
const SIZE_SCALE: usize = 6;
const POW10: [f64; 16] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15];

/// Why a record stream was refused. The messages are fixed strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    /// the stream does not start with [`MAGIC`]
    Magic,
    /// another protocol version, or a word scale out of range
    Version,
    /// a record longer than [`MAX_RECORD`]
    TooLong,
    /// a record after the end record
    AfterEnd,
    /// an unknown record type, a field past its record, bytes left over, or a bad value
    Malformed,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RecordError::Magic => "not a doppler record stream",
            RecordError::Version => "unsupported doppler record stream version",
            RecordError::TooLong => "a record is too long",
            RecordError::AfterEnd => "data after the end record",
            RecordError::Malformed => "malformed record",
        })
    }
}

impl std::error::Error for RecordError {}

/// One record's payload, read field by field.
struct Fields<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Fields<'a> {
    fn u(&mut self) -> Result<u64, RecordError> {
        match varint(&self.b[self.at..])? {
            Some((v, n)) => {
                self.at += n;
                Ok(v)
            }
            None => Err(RecordError::Malformed),
        }
    }

    fn i(&mut self) -> Result<i64, RecordError> {
        let z = self.u()?;
        Ok((z >> 1) as i64 ^ -((z & 1) as i64))
    }

    fn byte(&mut self) -> Result<u8, RecordError> {
        let v = *self.b.get(self.at).ok_or(RecordError::Malformed)?;
        self.at += 1;
        Ok(v)
    }

    fn bytes(&mut self) -> Result<&'a [u8], RecordError> {
        let n = self.u()?;
        let left = (self.b.len() - self.at) as u64;
        if n > left {
            return Err(RecordError::Malformed);
        }
        let s = &self.b[self.at..self.at + n as usize];
        self.at += n as usize;
        Ok(s)
    }

    /// A number at `scale` decimal places: `None` where the XHTML text would not parse as a
    /// finite number.
    fn num(&mut self, scale: usize) -> Result<Option<f64>, RecordError> {
        let t = self.u()?;
        if t & 1 == 0 {
            return fixed(t, scale).map(Some);
        }
        if t != 1 {
            return Err(RecordError::Malformed);
        }
        let text = self.bytes()?;
        if text.len() > MAX_NUMBER_TEXT {
            return Err(RecordError::Malformed);
        }
        Ok(std::str::from_utf8(text).ok().and_then(py_float))
    }

    /// A number that must be in fixed-point form.
    fn fixed(&mut self, scale: usize) -> Result<f64, RecordError> {
        let t = self.u()?;
        if t & 1 != 0 {
            return Err(RecordError::Malformed);
        }
        fixed(t, scale)
    }

    fn done(&self) -> Result<(), RecordError> {
        if self.at == self.b.len() { Ok(()) } else { Err(RecordError::Malformed) }
    }
}

/// `(m << 2) | (negative << 1)` as `py_float` parses the `%.<scale>f` text with those digits.
fn fixed(t: u64, scale: usize) -> Result<f64, RecordError> {
    let m = t >> 2;
    // below 2^53 the integer is exact and one division rounds correctly, as py_float's own
    // fast path (and str::parse) does for the text
    if m >= 1 << 53 {
        return Err(RecordError::Malformed);
    }
    let v = m as f64 / POW10[scale];
    Ok(if t & 2 != 0 { -v } else { v })
}

/// A LEB128 integer at the start of `b` and its length; `None` when `b` ends inside it.
/// Overlong (a final zero byte after the first) and overflowing encodings are malformed.
fn varint(b: &[u8]) -> Result<Option<(u64, usize)>, RecordError> {
    let mut v: u64 = 0;
    for (i, &c) in b.iter().enumerate().take(10) {
        if i == 9 && c > 1 {
            return Err(RecordError::Malformed);
        }
        v |= u64::from(c & 0x7f) << (7 * i);
        if c & 0x80 == 0 {
            if c == 0 && i > 0 {
                return Err(RecordError::Malformed);
            }
            return Ok(Some((v, i + 1)));
        }
    }
    if b.len() >= 10 { Err(RecordError::Malformed) } else { Ok(None) }
}

/// A word's text as the XHTML path reads it: the producer's escaping turns control bytes and
/// U+FFFE/U+FFFF into spaces (entities are undone by the reader), the stream is decoded as
/// lossy UTF-8, and [`model::clean_text`] drops what cannot be in a Markdown word.
pub fn raw_word_text(raw: &[u8]) -> Rc<str> {
    // nothing below changes text without these bytes
    if !raw.iter().any(|&c| c < 0x20 || c == 0x7f || c == 0xc2 || c == 0xe2 || c == 0xef)
        && let Ok(s) = std::str::from_utf8(raw)
    {
        return Rc::from(s);
    }
    model::clean_text(&escaped_text(raw))
}

/// An attribute value or word text as the XHTML reader gets it back after the producer's
/// escaping (`myXmlTokenReplace`) and the reader's unescaping: control bytes and U+FFFE/U+FFFF
/// are spaces, and the bytes are decoded as lossy UTF-8.
fn escaped_text(raw: &[u8]) -> Cow<'_, str> {
    if !raw.iter().any(|&c| c < 0x20 || c == 0x7f || c == 0xef) {
        return String::from_utf8_lossy(raw);
    }
    let mut b = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let c = raw[i];
        if c < 0x20 || c == 0x7f {
            b.push(b' ');
        } else if c == 0xef && raw.get(i + 1) == Some(&0xbf) && matches!(raw.get(i + 2), Some(0xbe | 0xbf)) {
            b.push(b' ');
            i += 2;
        } else {
            b.push(c);
        }
        i += 1;
    }
    Cow::Owned(String::from_utf8_lossy(&b).into_owned())
}

/// Builds pages from a record stream that arrives in pieces (see the module documentation).
pub struct Reader {
    state: ParseState,
    /// bytes of a record not complete yet
    buf: Vec<u8>,
    /// decimal places of word coordinates, once the stream's start is read
    scale: Option<usize>,
    ended: bool,
    /// any byte read at all
    started: bool,
    failed: Option<RecordError>,
    /// the font name of the following words (escaped, as the XHTML attribute) and its style,
    /// computed once per font record (a long name is not compared again for every word)
    font: Option<(String, (bool, bool, bool))>,
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

impl Reader {
    pub fn new() -> Self {
        Reader {
            state: ParseState::default(),
            buf: Vec::new(),
            scale: None,
            ended: false,
            started: false,
            failed: None,
            font: None,
        }
    }

    /// Reads `bytes` and passes each page they complete to `emit`. After an error every call
    /// returns it again.
    pub fn push(&mut self, bytes: &[u8], emit: &mut dyn FnMut(Page)) -> Result<(), RecordError> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.started |= !bytes.is_empty();
        let r = if self.buf.is_empty() {
            self.records(bytes, emit).map(|used| self.buf.extend_from_slice(&bytes[used..]))
        } else {
            let mut buf = std::mem::take(&mut self.buf);
            buf.extend_from_slice(bytes);
            let r = self.records(&buf, emit).map(|used| {
                buf.drain(..used);
            });
            self.buf = buf;
            r
        };
        if let Err(e) = r {
            self.failed = Some(e);
            self.buf = Vec::new();
        }
        r
    }

    /// Whether the stream is whole: its end record was read, or it is empty (no output at all,
    /// which reads as no page, as empty XHTML does).
    pub fn complete(&self) -> bool {
        self.failed.is_none() && self.buf.is_empty() && (self.ended || !self.started)
    }

    /// Ends the input: emits the last page and returns the report. Call [`Reader::complete`]
    /// first to know whether the stream was whole.
    pub fn finish(self, emit: &mut dyn FnMut(Page)) -> ParseReport {
        self.state.finish(emit)
    }

    /// Reads the complete records at the start of `data`; returns the bytes used.
    fn records(&mut self, data: &[u8], emit: &mut dyn FnMut(Page)) -> Result<usize, RecordError> {
        let mut at = 0;
        if self.scale.is_none() {
            let n = data.len().min(MAGIC.len());
            if data[..n] != MAGIC[..n] {
                return Err(RecordError::Magic);
            }
            if data.len() < MAGIC.len() + 2 {
                return Ok(0);
            }
            let (version, scale) = (data[8], data[9] as usize);
            if version != VERSION || scale >= POW10.len() {
                return Err(RecordError::Version);
            }
            self.scale = Some(scale);
            at = MAGIC.len() + 2;
        }
        while at < data.len() {
            if self.ended {
                return Err(RecordError::AfterEnd);
            }
            let kind = data[at];
            if !(PAGE..=END).contains(&kind) {
                return Err(RecordError::Malformed);
            }
            let Some((len, n)) = varint(&data[at + 1..])? else { break };
            if len > MAX_RECORD as u64 {
                return Err(RecordError::TooLong);
            }
            let start = at + 1 + n;
            let Some(payload) = data.get(start..start + len as usize) else { break };
            self.record(kind, payload, emit)?;
            at = start + len as usize;
        }
        Ok(at)
    }

    fn record(&mut self, kind: u8, payload: &[u8], emit: &mut dyn FnMut(Page)) -> Result<(), RecordError> {
        let mut f = Fields { b: payload, at: 0 };
        let st = &mut self.state;
        match kind {
            PAGE => {
                let width = f.num(SIZE_SCALE)?;
                let height = f.num(SIZE_SCALE)?;
                let flags = f.u()?;
                if flags & !PAGE_FLAGS != 0 {
                    return Err(RecordError::Malformed);
                }
                let number = if flags & PAGE_NUMBER != 0 { u32::try_from(f.i()?).ok() } else { None };
                let scan = if flags & PAGE_SCAN != 0 {
                    let kind = match f.byte()? {
                        0 => None,
                        1 => Some(ScanKind::Single),
                        2 => Some(ScanKind::Tiled),
                        3 => Some(ScanKind::Layered),
                        _ => return Err(RecordError::Malformed),
                    };
                    let image = f.i()?;
                    kind.filter(|_| (1..=MAX_PAGE_IMAGES as i64).contains(&image))
                        .map(|kind| ScanInfo { kind, image: image as usize })
                } else {
                    None
                };
                let crop = if flags & PAGE_CROP != 0 {
                    let v = String::from_utf8_lossy(f.bytes()?);
                    model::crop_value(&v).then(|| v.into())
                } else {
                    None
                };
                f.done()?;
                self.font = None;
                st.open_page(
                    PageOpen {
                        width,
                        height,
                        rules_truncated: (flags & PAGE_RULES_TRUNCATED != 0).then_some(true),
                        glyphs_truncated: false,
                        content_truncated: flags & PAGE_CONTENT_TRUNCATED != 0,
                        number,
                        images_truncated: flags & PAGE_IMAGES_TRUNCATED != 0,
                        scan,
                        crop,
                        xref_rebuilt: flags & PAGE_XREF_REBUILT != 0,
                        annots_truncated: flags & PAGE_ANNOTS_TRUNCATED != 0,
                    },
                    emit,
                );
            }
            PAGE_END | FLOW | BLOCK | LINE | LINE_END | XREF_REBUILT | END => {
                f.done()?;
                match kind {
                    PAGE_END => st.close("page"),
                    FLOW => st.open_flow(),
                    BLOCK => st.open_block(),
                    LINE => st.open_line(),
                    LINE_END => st.close("line"),
                    XREF_REBUILT => st.xref(true),
                    _ => self.ended = true,
                }
            }
            FONT => {
                let name = String::from_utf8_lossy(f.bytes()?).into_owned();
                f.done()?;
                let style = model::font_flags(&name);
                self.font = Some((name, style));
            }
            WORD => {
                let scale = self.scale.unwrap_or(0);
                let (x0, y0, x1, y1) = (f.fixed(scale)?, f.fixed(scale)?, f.fixed(scale)?, f.fixed(scale)?);
                let (size, base) = (f.fixed(SIZE_SCALE)?, f.fixed(SIZE_SCALE)?);
                let flags = f.u()?;
                let rgb = [f.byte()?, f.byte()?, f.byte()?];
                let text = f.bytes()?;
                f.done()?;
                if flags & !WORD_FLAGS != 0 {
                    return Err(RecordError::Malformed);
                }
                let Some((font, style)) = self.font.as_ref() else { return Err(RecordError::Malformed) };
                if !st.in_line() {
                    st.word_outside_line();
                    return Ok(());
                }
                if flags & WORD_WIDGET != 0 {
                    st.widget_word();
                    return Ok(());
                }
                let mut color = [b'#'; 7];
                for (k, c) in rgb.iter().enumerate() {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    color[1 + 2 * k] = HEX[(c >> 4) as usize];
                    color[2 + 2 * k] = HEX[(c & 15) as usize];
                }
                let color = std::str::from_utf8(&color).map_err(|_| RecordError::Malformed)?;
                let w = WordAttrs {
                    x0,
                    y0,
                    x1,
                    y1,
                    size,
                    base,
                    font,
                    style: Some(*style),
                    invisible: flags & WORD_INVISIBLE != 0,
                    space: flags & WORD_SPACE_AFTER != 0,
                    color,
                    rot: (flags >> 2) as u8,
                    shown: None,
                };
                st.push_word(w, raw_word_text(text));
            }
            RAW_WORD => {
                let attrs = f.bytes()?;
                let text = f.bytes()?;
                f.done()?;
                let attrs: Cow<str> = String::from_utf8_lossy(attrs);
                let mut a = Attrs::parse("");
                st.word(&attrs, &mut a, || raw_word_text(text));
            }
            RULE => {
                let boxed = match f.byte()? {
                    0 => false,
                    1 => true,
                    _ => return Err(RecordError::Malformed),
                };
                let coords = [f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?];
                let color = String::from_utf8_lossy(f.bytes()?);
                f.done()?;
                st.rule(boxed, all(coords), &color);
            }
            IMAGE => {
                let coords = [f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?];
                let (px_w, px_h) = (f.i()?, f.i()?);
                let flags = f.u()?;
                if flags & !IMAGE_FLAGS != 0 {
                    return Err(RecordError::Malformed);
                }
                let obj = if flags & IMAGE_REF != 0 {
                    let (n, g) = (f.i()?, f.i()?);
                    u32::try_from(n).ok().zip(u32::try_from(g).ok())
                } else {
                    None
                };
                let copy = match f.byte()? {
                    0 => CopyClass::Render,
                    1 => CopyClass::Jpeg,
                    2 => CopyClass::Bilevel,
                    3 => CopyClass::Decode,
                    _ => return Err(RecordError::Malformed),
                };
                f.done()?;
                st.image(
                    all(coords),
                    ImageAttrs {
                        px_w: u32::try_from(px_w).unwrap_or(0),
                        px_h: u32::try_from(px_h).unwrap_or(0),
                        mask: flags & IMAGE_MASK != 0,
                        obj,
                        copy,
                        orient0: flags & IMAGE_ORIENT0 != 0,
                        overlaid0: flags & IMAGE_OVERLAID0 != 0,
                        copyable: flags & IMAGE_COPYABLE != 0,
                        smask: flags & IMAGE_SMASK != 0,
                    },
                );
            }
            LINK => {
                let coords = [f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?];
                let uri = f.bytes()?;
                f.done()?;
                st.annot(all(coords), Annot::Link(Some(escaped_text(uri))));
            }
            FIELD => {
                let coords = [f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?];
                let what = match f.byte()? {
                    1 | 2 => Annot::Text(raw_word_text(f.bytes()?)),
                    3 | 4 => match f.byte()? {
                        0 => Annot::Check(false),
                        1 => Annot::Check(true),
                        _ => return Err(RecordError::Malformed),
                    },
                    _ => return Err(RecordError::Malformed),
                };
                f.done()?;
                st.annot(all(coords), what);
            }
            GRAPHIC => {
                let coords = [f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?, f.num(RULE_SCALE)?];
                let (paths, segments, curves, directions) = (f.u()?, f.u()?, f.u()?, f.u()?);
                f.done()?;
                st.graphic(all(coords), paths, segments, curves, directions);
            }
            _ => return Err(RecordError::Malformed),
        }
        Ok(())
    }
}

fn all([a, b, c, d]: [Option<f64>; 4]) -> Option<[f64; 4]> {
    Some([a?, b?, c?, d?])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64*: deterministic test data without a dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// pdftotext's myXmlTokenReplace on a C string (the text before its first NUL).
    fn xml_escape(raw: &[u8]) -> Vec<u8> {
        let raw = &raw[..raw.iter().position(|&c| c == 0).unwrap_or(raw.len())];
        let mut out = Vec::new();
        let mut i = 0;
        while i < raw.len() {
            let c = raw[i];
            match c {
                b'&' => out.extend_from_slice(b"&amp;"),
                b'\'' => out.extend_from_slice(b"&apos;"),
                b'"' => out.extend_from_slice(b"&quot;"),
                b'<' => out.extend_from_slice(b"&lt;"),
                b'>' => out.extend_from_slice(b"&gt;"),
                c if c < 0x20 || c == 0x7f => out.push(b' '),
                0xef if raw.get(i + 1) == Some(&0xbf) && matches!(raw.get(i + 2), Some(0xbe | 0xbf)) => {
                    out.push(b' ');
                    i += 2;
                }
                c => out.push(c),
            }
            i += 1;
        }
        out
    }

    #[test]
    fn raw_text_reads_as_the_escaped_xhtml_text() {
        let pieces: [&[u8]; 24] = [
            b"a",
            b"Z",
            b" ",
            b"&",
            b"&amp;",
            b"&#10;",
            b"<",
            b">",
            b"\"",
            b"'",
            b"\t",
            b"\n",
            b"\r",
            b"\x01",
            b"\x7f",
            "\u{85}".as_bytes(),
            "\u{2028}".as_bytes(),
            "\u{fffd}".as_bytes(),
            "\u{fffe}".as_bytes(),
            "\u{ffff}".as_bytes(),
            "é漢".as_bytes(),
            b"\xef\xbf",
            b"\xe2\x80",
            b"\xc3",
        ];
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..100_000 {
            let mut raw = Vec::new();
            for _ in 0..rng.below(8) {
                if rng.below(4) == 0 {
                    raw.push(rng.next() as u8 | 1); // any byte but NUL
                } else {
                    raw.extend_from_slice(pieces[rng.below(pieces.len() as u64) as usize]);
                }
            }
            let escaped = String::from_utf8_lossy(&xml_escape(&raw)).into_owned();
            assert_eq!(raw_word_text(&raw), model::word_text(&escaped), "{raw:?}");
            // a URI attribute: unescaped, not cleaned
            let raw = &raw[..raw.iter().position(|&c| c == 0).unwrap_or(raw.len())];
            assert_eq!(escaped_text(raw), crate::pyc::html_unescape(&escaped), "{raw:?}");
        }
    }

    #[test]
    fn fixed_point_numbers_parse_as_their_text() {
        let mut rng = Rng(12345);
        for _ in 0..200_000 {
            let scale = [0usize, 2, 3, 6][rng.below(4) as usize];
            let m = match rng.below(3) {
                0 => rng.below(1 << 53),
                1 => rng.below(10_000_000_000),
                _ => rng.below(1000),
            };
            let negative = rng.below(2) == 1;
            let digits = format!("{m:0width$}", width = scale + 1);
            let (int, frac) = digits.split_at(digits.len() - scale);
            let text = format!("{}{int}{}{frac}", if negative { "-" } else { "" }, if scale > 0 { "." } else { "" });
            let v = fixed((m << 2) | if negative { 2 } else { 0 }, scale).unwrap();
            assert_eq!(v.to_bits(), py_float(&text).unwrap().to_bits(), "{text}");
        }
        assert_eq!(fixed(1 << 55, 3), Err(RecordError::Malformed));
    }

    /// The same document as XHTML and as records, built side by side.
    struct Both {
        x: String,
        r: Vec<u8>,
        scale: usize,
        /// the font of the last FONT record on this page (one is sent only when it changes)
        font: Option<String>,
        /// FONT and WORD records written
        fonts: usize,
        words: usize,
    }

    /// A number as both: its `%.<scale>f` text and its record field.
    fn number(m: u64, negative: bool, scale: usize) -> (String, Vec<u8>) {
        let digits = format!("{m:0width$}", width = scale + 1);
        let (int, frac) = digits.split_at(digits.len() - scale);
        let text = format!("{}{int}{}{frac}", if negative { "-" } else { "" }, if scale > 0 { "." } else { "" });
        let mut field = Vec::new();
        put(&mut field, (m << 2) | if negative { 2 } else { 0 });
        (text, field)
    }

    fn put(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn zig(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    fn bytes(out: &mut Vec<u8>, b: &[u8]) {
        put(out, b.len() as u64);
        out.extend_from_slice(b);
    }

    impl Both {
        fn new(scale: usize) -> Both {
            let mut r = MAGIC.to_vec();
            r.extend_from_slice(&[VERSION, scale as u8]);
            Both { x: "<doc>\n".into(), r, scale, font: None, fonts: 0, words: 0 }
        }
        fn rec(&mut self, kind: u8, payload: &[u8]) {
            self.r.push(kind);
            put(&mut self.r, payload.len() as u64);
            self.r.extend_from_slice(payload);
        }
        fn empty(&mut self, kind: u8, xhtml: &str) {
            self.rec(kind, &[]);
            self.x.push_str(xhtml);
        }
        fn page(
            &mut self,
            w: u64,
            h: u64,
            number: Option<i64>,
            scan: Option<(u8, i64)>,
            crop: Option<&str>,
            flags: u64,
        ) {
            let (wt, wf) = number_pair(w, 6);
            let (ht, hf) = number_pair(h, 6);
            let mut p = [wf, hf].concat();
            let flags = flags
                | number.map_or(0, |_| PAGE_NUMBER)
                | scan.map_or(0, |_| PAGE_SCAN)
                | crop.map_or(0, |_| PAGE_CROP);
            put(&mut p, flags);
            let mut attrs = format!("width=\"{wt}\" height=\"{ht}\"");
            if flags & PAGE_RULES_TRUNCATED != 0 {
                attrs += " rulesTruncated=\"1\"";
            }
            if flags & PAGE_CONTENT_TRUNCATED != 0 {
                attrs += " contentTruncated=\"1\"";
            }
            if let Some(n) = number {
                put(&mut p, zig(n));
                attrs += &format!(" number=\"{n}\"");
            }
            if flags & PAGE_IMAGES_TRUNCATED != 0 {
                attrs += " imagesTruncated=\"1\"";
            }
            if let Some((kind, image)) = scan {
                p.push(kind);
                put(&mut p, zig(image));
                let name = ["none", "single", "tiled", "layered"][kind as usize];
                attrs += &format!(" scan=\"{name}\" scanImage=\"{image}\"");
            }
            if let Some(c) = crop {
                bytes(&mut p, c.as_bytes());
                attrs += &format!(" crop=\"{c}\"");
            }
            if flags & PAGE_XREF_REBUILT != 0 {
                attrs += " xrefRebuilt=\"1\"";
            }
            if flags & PAGE_ANNOTS_TRUNCATED != 0 {
                attrs += " annotsTruncated=\"1\"";
            }
            self.rec(PAGE, &p);
            self.font = None;
            self.x += &format!("  <page {attrs}>\n");
        }
        fn word(
            &mut self,
            c: [(u64, bool); 4],
            size: u64,
            base: u64,
            font: &str,
            flags: u64,
            rgb: [u8; 3],
            text: &[u8],
        ) {
            let mut p = Vec::new();
            let mut attrs = String::new();
            for (k, (m, neg)) in c.iter().enumerate() {
                let (t, f) = number(*m, *neg, self.scale);
                p.extend_from_slice(&f);
                attrs += &format!("{}=\"{t}\" ", ["xMin", "yMin", "xMax", "yMax"][k]);
            }
            let (st, sf) = number_pair(size, 6);
            let (bt, bf) = number_pair(base, 6);
            p.extend_from_slice(&sf);
            p.extend_from_slice(&bf);
            put(&mut p, flags);
            p.extend_from_slice(&rgb);
            bytes(&mut p, text);
            if self.font.as_deref() != Some(font) {
                let mut f = Vec::new();
                bytes(&mut f, font.as_bytes());
                self.rec(FONT, &f);
                self.font = Some(font.to_string());
                self.fonts += 1;
            }
            self.rec(WORD, &p);
            self.words += 1;
            let rot = flags >> 2;
            let color = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
            self.x += &format!(
                "<word {attrs}fontName=\"{font}\" fontSize=\"{st}\" rotation=\"{rot}\" spaceAfter=\"{}\" invisible=\"{}\" color=\"{color}\" baseline=\"{bt}\">",
                flags & WORD_SPACE_AFTER,
                (flags & WORD_INVISIBLE) >> 1
            );
            if flags & WORD_WIDGET != 0 {
                self.x.truncate(self.x.len() - 1);
                self.x += " widget=\"1\">";
            }
            self.x += &String::from_utf8_lossy(&xml_escape(text));
            self.x += "</word>\n";
        }
        fn raw_word(&mut self, attrs: &str, text: &[u8]) {
            let mut p = Vec::new();
            bytes(&mut p, attrs.as_bytes());
            bytes(&mut p, text);
            self.rec(RAW_WORD, &p);
            self.x += &format!("<word {attrs}>{}</word>\n", String::from_utf8_lossy(&xml_escape(text)));
        }
        fn rule(&mut self, boxed: bool, c: [&str; 4], color: &str) {
            let mut p = vec![boxed as u8];
            for v in c {
                text_or_fixed(&mut p, v);
            }
            bytes(&mut p, color.as_bytes());
            self.rec(RULE, &p);
            self.x += &format!(
                "<{} xMin=\"{}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{}\" color=\"{color}\"/>\n",
                if boxed { "box" } else { "rule" },
                c[0],
                c[1],
                c[2],
                c[3]
            );
        }
        #[allow(clippy::too_many_arguments)]
        fn image(&mut self, c: [&str; 4], w: i64, h: i64, flags: u64, obj: Option<(i64, i64)>, copy: u8) {
            let mut p = Vec::new();
            for v in c {
                text_or_fixed(&mut p, v);
            }
            put(&mut p, zig(w));
            put(&mut p, zig(h));
            put(&mut p, flags | obj.map_or(0, |_| IMAGE_REF));
            let mut attrs = format!(
                "xMin=\"{}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{}\" width=\"{w}\" height=\"{h}\"",
                c[0], c[1], c[2], c[3]
            );
            if flags & IMAGE_MASK != 0 {
                attrs += " kind=\"mask\"";
            }
            if let Some((n, g)) = obj {
                put(&mut p, zig(n));
                put(&mut p, zig(g));
                attrs += &format!(" ref=\"{n} {g}\"");
            }
            p.push(copy);
            if flags & IMAGE_SMASK != 0 {
                attrs += " smask=\"1\"";
            }
            attrs += &format!(" copy=\"{}\"", ["render", "jpeg", "bilevel", "decode"][copy as usize]);
            attrs += if flags & IMAGE_ORIENT0 != 0 { " orient=\"0\"" } else { " orient=\"90\"" };
            attrs += if flags & IMAGE_OVERLAID0 != 0 { " overlaid=\"0\"" } else { " overlaid=\"1\"" };
            if flags & IMAGE_COPYABLE != 0 {
                attrs += " copyable=\"1\"";
            }
            self.rec(IMAGE, &p);
            self.x += &format!("<image {attrs}/>\n");
        }
        fn link(&mut self, c: [&str; 4], uri: &[u8]) {
            let mut p = Vec::new();
            for v in c {
                text_or_fixed(&mut p, v);
            }
            bytes(&mut p, uri);
            self.rec(LINK, &p);
            self.x += &format!(
                "<link xMin=\"{}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{}\" uri=\"{}\"/>\n",
                c[0],
                c[1],
                c[2],
                c[3],
                String::from_utf8_lossy(&xml_escape(uri))
            );
        }
        /// kind 1 text, 2 choice (with `value`), 3 checkbox, 4 radio (with `on`)
        fn field(&mut self, c: [&str; 4], kind: u8, value: &[u8], on: bool) {
            let mut p = Vec::new();
            for v in c {
                text_or_fixed(&mut p, v);
            }
            p.push(kind);
            let name = ["", "text", "choice", "checkbox", "radio"][kind as usize];
            let tail = if kind <= 2 {
                bytes(&mut p, value);
                format!("value=\"{}\"", String::from_utf8_lossy(&xml_escape(value)))
            } else {
                p.push(on as u8);
                format!("checked=\"{}\"", on as u8)
            };
            self.rec(FIELD, &p);
            self.x += &format!(
                "<field xMin=\"{}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{}\" kind=\"{name}\" {tail}/>\n",
                c[0], c[1], c[2], c[3]
            );
        }
        fn graphic(&mut self, c: [&str; 4], n: [u64; 4]) {
            let mut p = Vec::new();
            for v in c {
                text_or_fixed(&mut p, v);
            }
            for v in n {
                put(&mut p, v);
            }
            self.rec(GRAPHIC, &p);
            self.x += &format!(
                "<graphic xMin=\"{}\" yMin=\"{}\" xMax=\"{}\" yMax=\"{}\" paths=\"{}\" segments=\"{}\" curves=\"{}\" directions=\"{}\"/>\n",
                c[0], c[1], c[2], c[3], n[0], n[1], n[2], n[3]
            );
        }
    }

    fn number_pair(m: u64, scale: usize) -> (String, Vec<u8>) {
        number(m, false, scale)
    }

    /// A `%.2f` number: fixed point when it is plain, else its text.
    fn text_or_fixed(p: &mut Vec<u8>, v: &str) {
        let plain = v.trim_start_matches('-');
        if let Some((int, frac)) = plain.split_once('.')
            && frac.len() == 2
            && plain.bytes().filter(|c| *c != b'.').all(|c| c.is_ascii_digit())
        {
            let m: u64 = format!("{int}{frac}").parse().unwrap();
            put(p, (m << 2) | if v.starts_with('-') { 2 } else { 0 });
        } else {
            put(p, 1);
            bytes(p, v.as_bytes());
        }
    }

    fn sample(scale: usize) -> Both {
        let mut d = Both::new(scale);
        // before any page: dropped the same way
        d.rule(false, ["1.00", "2.00", "3.00", "4.00"], "#000000");
        d.empty(LINE, "<line>");
        d.word(
            [(1, false), (2, false), (3, false), (4, false)],
            12_000_000,
            700_000_000,
            "Helvetica",
            1,
            [0, 0, 0],
            b"orphan",
        );
        d.empty(LINE_END, "</line>\n");
        d.page(
            612_000_000,
            792_000_000,
            Some(3),
            Some((1, 1)),
            Some("612 792"),
            PAGE_RULES_TRUNCATED | PAGE_XREF_REBUILT,
        );
        d.rule(false, ["72.00", "560.00", "540.00", "562.00"], "#0000ff");
        d.rule(true, ["nan", "1.00", "2.00", "3.00"], "#808080");
        d.rule(true, ["-0.00", "-1.25", "1e3", "inf"], "#808080");
        d.image(
            ["0.00", "0.00", "612.00", "792.00"],
            2480,
            -1,
            IMAGE_ORIENT0 | IMAGE_OVERLAID0 | IMAGE_COPYABLE,
            Some((12, 0)),
            1,
        );
        d.image(["10.00", "10.00", "20.00", "20.00"], 8, 8, IMAGE_MASK | IMAGE_SMASK | IMAGE_ORIENT0, Some((-1, 0)), 2);
        d.image(["10.00", "x", "20.00", "20.00"], 8, 8, 0, None, 0);
        d.graphic(["1.00", "2.00", "300.00", "400.00"], [3, 40, 12, 9]);
        d.graphic(["5.00", "2.00", "3.00", "400.00"], [1, 1, 1, 1]);
        d.link(["72.00", "700.00", "130.00", "712.00"], b"https://example.org/a?b=1&c=<2>\"'");
        d.link(["72.00", "700.00", "130.00", "712.00"], b"mailto:x\x01@y\xef\xbf\xbez\xff");
        d.link(["nan", "700.00", "130.00", "712.00"], b"https://example.org/");
        d.link(["140.00", "700.00", "130.00", "712.00"], b"https://example.org/");
        d.link(["1.00", "2.00", "3.00", "4.00"], "https://example.org/".repeat(103).as_bytes());
        d.field(["72.00", "600.00", "200.00", "612.00"], 1, b" Jane \x01Doe & <co> ", false);
        d.field(["72.00", "580.00", "200.00", "592.00"], 2, "Option A, Option B \u{2028}".as_bytes(), false);
        d.field(["72.00", "560.00", "200.00", "572.00"], 1, b"   ", false);
        d.field(["72.00", "540.00", "200.00", "552.00"], 1, "x".repeat(1200).as_bytes(), false);
        d.field(["72.00", "520.00", "80.00", "528.00"], 3, b"", true);
        d.field(["72.00", "500.00", "80.00", "508.00"], 4, b"", false);
        d.field(["x", "500.00", "80.00", "508.00"], 4, b"", true);
        d.empty(FLOW, "<flow>\n");
        d.empty(BLOCK, "<block xMin=\"0\">\n");
        d.empty(LINE, "<line xMin=\"1\">\n");
        let c = [(72_123, false), (700_655, false), (130_456, false), (712_001, false)];
        d.word(c, 12_000_000, 709_000_000, "ABCDEF+Times-Bold", 1, [255, 0, 0], b"Same & <tags> \"q\" 'a'");
        d.word(c, 9_000_000, 709_000_000, "Symbol&amp;Math", 2 | (1 << 2), [1, 2, 3], b"\x01ctl\xef\xbf\xbe\xff\xc3");
        d.raw_word("xMin=\"nan\" yMin=\"1.000\" xMax=\"2.000\" yMax=\"3.000\" fontName=\"F\"", b"bad");
        d.raw_word("yMin=\"1.000\" xMax=\"2.000\" yMax=\"3.000\" fontName=\"F\"", b"missing");
        d.raw_word("xMin=\"1e400\" yMin=\"1.000\" xMax=\"2.000\" yMax=\"3.000\" fontName=\"F\" fontSize=\"10000000000000000000000.000000\" rotation=\"7\" spaceAfter=\"0\" invisible=\"1\" color=\"#80000000\" baseline=\"3.5", b"long");
        d.raw_word("xMin=\"1.500\" yMin=\"1.000\" xMax=\"2.000\" yMax=\"3.000\" fontName=\"Bold\" fontSize=\"1e300\" color=\"#80000000\"", b"raw ok");
        d.word([(0, true), (5, true), (0, false), (1, false)], 0, 0, "Helvetica", 0, [9, 9, 9], b"");
        d.empty(LINE_END, "</line>\n");
        d.empty(LINE, "<line>\n");
        d.empty(LINE_END, "</line>\n");
        d.empty(LINE, "<line>\n");
        d.word(c, 12_000_000, 709_000_000, "Helvetica", 1, [0, 0, 0], b"left open");
        d.empty(LINE, "<line>\n");
        d.word(c, 12_000_000, 709_000_000, "Helvetica-Oblique", 1, [0, 0, 0], b"kept");
        d.word(c, 12_000_000, 709_000_000, "Helvetica-Oblique", 1 | WORD_WIDGET, [0, 0, 0], b"Jane Doe");
        d.raw_word("xMin=\"1.000\" yMin=\"1.000\" xMax=\"2.000\" yMax=\"3.000\" fontName=\"F\" widget=\"1\"", b"drawn");
        d.empty(LINE_END, "</line>\n");
        d.empty(PAGE_END, "</page>\n");
        d.word(c, 12_000_000, 709_000_000, "Helvetica", 1, [0, 0, 0], b"outside");
        d.page(
            595_275_591,
            841_889_764,
            None,
            Some((3, 2001)),
            Some("bad crop!"),
            PAGE_CONTENT_TRUNCATED | PAGE_IMAGES_TRUNCATED | PAGE_ANNOTS_TRUNCATED,
        );
        d.empty(FLOW, "<flow>\n");
        d.empty(BLOCK, "<block>\n");
        d.empty(LINE, "<line>\n");
        d.word(
            [(1, false), (2, false), (3, false), (4, false)],
            10_500_000,
            4_000_000,
            "Helvetica",
            1,
            [0, 0, 0],
            "مرحبا 12".as_bytes(),
        );
        d.empty(LINE_END, "</line>\n");
        d.empty(PAGE_END, "</page>\n");
        d.page(100_000_000, 200_000_000, Some(9), None, None, 0);
        d.empty(LINE, "<line>\n");
        d.word(
            [(1, false), (2, false), (3, false), (4, false)],
            10_500_000,
            4_000_000,
            "Helvetica",
            1,
            [0, 0, 0],
            b"unclosed",
        );
        d.empty(XREF_REBUILT, "<xref rebuilt=\"1\"/>\n");
        d.empty(END, "</doc>\n");
        d
    }

    fn read_records(r: &[u8], chunk: usize) -> (Vec<Page>, ParseReport, bool) {
        let mut reader = Reader::new();
        let mut pages = Vec::new();
        for piece in r.chunks(chunk.max(1)) {
            reader.push(piece, &mut |p| pages.push(p)).unwrap();
        }
        let complete = reader.complete();
        let report = reader.finish(&mut |p| pages.push(p));
        (pages, report, complete)
    }

    #[test]
    fn records_build_the_pages_the_xhtml_does() {
        for scale in [3, 6] {
            let d = sample(scale);
            let mut report = ParseReport::default();
            let xhtml = model::parse_with(&d.x, &mut report, false);
            for chunk in [1, 2, 3, 7, 64, d.r.len()] {
                let (pages, rec_report, complete) = read_records(&d.r, chunk);
                assert!(complete);
                assert_eq!(format!("{pages:#?}"), format!("{xhtml:#?}"), "chunk {chunk}");
                assert_eq!(rec_report, report);
            }
            // fonts are sent once per run of words with the same font (and again after a page)
            assert!(d.fonts > 0 && d.fonts < d.words, "{} {}", d.fonts, d.words);
            // the sample reaches every counter
            assert!(report.rules_skipped > 0 && report.images_skipped > 0 && report.graphics_skipped > 0);
            assert!(report.words_bad_number > 0 && report.words_missing_coord > 0 && report.words_outside_line > 0);
            assert!(report.words_unclosed_line > 0 && report.unclosed_line_at_eof && report.xref_rebuilt);
            assert_eq!(report.words_widget, 2);
            assert_eq!((xhtml[0].links.len(), xhtml[0].fields.len()), (2, 5));
            assert!(xhtml[0].annots_truncated && xhtml[1].annots_truncated && !xhtml[2].annots_truncated);
            assert_eq!(xhtml.len(), 3);
        }
    }

    #[test]
    fn every_prefix_is_incomplete_and_harmless() {
        let d = sample(3);
        assert!(Reader::new().complete(), "an empty stream is whole (and has no page)");
        for n in 1..d.r.len() {
            let mut reader = Reader::new();
            reader.push(&d.r[..n], &mut |_| {}).unwrap();
            assert!(!reader.complete(), "prefix {n}");
            reader.finish(&mut |_| {});
        }
    }

    #[test]
    fn corrupt_streams_fail_closed_without_panicking() {
        let d = sample(3);
        let mut rng = Rng(7);
        for _ in 0..20_000 {
            let mut r = d.r.clone();
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(r.len() as u64) as usize;
                match rng.below(3) {
                    0 => r[at] = rng.next() as u8,
                    1 => {
                        r.remove(at);
                    }
                    _ => r.insert(at, rng.next() as u8),
                }
            }
            let mut reader = Reader::new();
            let mut pages = 0usize;
            let res = reader.push(&r, &mut |_| pages += 1);
            if res.is_err() {
                assert!(!reader.complete());
                // a failed reader stays failed
                assert_eq!(reader.push(b"", &mut |_| {}), res);
            }
            reader.finish(&mut |_| {});
        }
    }

    #[test]
    fn hostile_framing_is_refused() {
        let start = |scale: u8| [MAGIC.as_slice(), &[VERSION, scale]].concat();
        let push = |b: &[u8]| Reader::new().push(b, &mut |_| {});
        assert_eq!(push(b"<doc>\n<page"), Err(RecordError::Magic));
        assert_eq!(push(&[MAGIC.as_slice(), &[2, 3]].concat()), Err(RecordError::Version));
        assert_eq!(push(&start(16)), Err(RecordError::Version));
        // a declared length past the limit is refused before any of it arrives
        let mut long = start(3);
        long.push(WORD);
        put(&mut long, MAX_RECORD as u64 + 1);
        assert_eq!(push(&long), Err(RecordError::TooLong));
        let mut huge = start(3);
        huge.push(WORD);
        huge.extend_from_slice(&[0xff; 9]);
        huge.push(0x7f);
        assert_eq!(push(&huge), Err(RecordError::Malformed));
        // overlong varint
        let mut overlong = start(3);
        overlong.extend_from_slice(&[FLOW, 0x80, 0x00]);
        assert_eq!(push(&overlong), Err(RecordError::Malformed));
        // unknown type, leftover bytes, a word before any font, a field past its record
        for rec in [vec![0x42, 0], vec![FLOW, 1, 0], vec![WORD, 1, 0], vec![FONT, 2, 5, b'a']] {
            assert_eq!(push(&[start(3), rec.clone()].concat()), Err(RecordError::Malformed), "{rec:?}");
        }
        // a word after a page without its own font record (fonts do not carry over pages)
        let mut d = Both::new(3);
        d.page(612_000_000, 792_000_000, None, None, None, 0);
        d.empty(LINE, "<line>\n");
        let before = d.r.len();
        d.word([(1, false), (2, false), (3, false), (4, false)], 1, 1, "F", 1, [0, 0, 0], b"a");
        // FONT, length 2, name length 1, "F"; then the WORD record
        assert_eq!(&d.r[before..before + 4], &[FONT, 2, 1, b'F']);
        let word = d.r[before + 4..].to_vec();
        assert_eq!(push(&d.r), Ok(()));
        d.page(612_000_000, 792_000_000, None, None, None, 0);
        d.empty(LINE, "<line>\n");
        d.r.extend_from_slice(&word);
        assert_eq!(push(&d.r), Err(RecordError::Malformed));
        // anything after the end record
        assert_eq!(push(&[start(3), vec![END, 0, FLOW, 0]].concat()), Err(RecordError::AfterEnd));
        // a length that ends the input is only incomplete
        let mut reader = Reader::new();
        let mut partial = start(3);
        partial.extend_from_slice(&[WORD, 0xff]);
        reader.push(&partial, &mut |_| {}).unwrap();
        assert!(!reader.complete());
    }
}
