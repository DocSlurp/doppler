//! The XHTML parser (`model::parse_with`, `model::Parser`, `model::decode_lossy`) on arbitrary
//! bytes. Besides not panicking, two documented properties are checked:
//! - `decode_lossy` over the input in two pieces gives `String::from_utf8_lossy` of the whole;
//! - `Parser` fed the text in two pieces gives the pages and report of one `parse_with` over
//!   the whole, "however it is split".
//! The first byte picks the split point and whether glyph records are read (`--math`).
#![no_main]

use doppler_md::model::{self, ParseReport, Parser};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&ctl, bytes)) = data.split_first() else { return };
    let glyphs = ctl & 1 != 0;

    let whole = String::from_utf8_lossy(bytes).into_owned();
    let cut = if bytes.is_empty() { 0 } else { (ctl as usize >> 1) * bytes.len() / 127 }.min(bytes.len());
    let mut partial = Vec::new();
    let mut text = String::new();
    model::decode_lossy(&mut partial, &bytes[..cut], false, &mut text);
    model::decode_lossy(&mut partial, &bytes[cut..], true, &mut text);
    assert_eq!(text, whole, "decode_lossy in pieces differs from from_utf8_lossy");

    let mut report = ParseReport::default();
    let pages = model::parse_with(&whole, &mut report, glyphs);

    let mut at = (ctl as usize >> 1) * whole.len() / 127;
    while !whole.is_char_boundary(at.min(whole.len())) {
        at += 1;
    }
    let at = at.min(whole.len());
    let mut parser = Parser::with_glyphs(glyphs);
    let mut streamed = Vec::new();
    parser.push(&whole[..at], &mut |p| streamed.push(p));
    parser.push(&whole[at..], &mut |p| streamed.push(p));
    let streamed_report = parser.finish(&mut |p| streamed.push(p));
    assert_eq!(streamed_report, report, "Parser report differs from parse_with");
    assert_eq!(format!("{streamed:?}"), format!("{pages:?}"), "Parser pages differ from parse_with");
});
