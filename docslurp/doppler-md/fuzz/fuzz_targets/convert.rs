//! The whole conversion, XHTML to Markdown (`to_markdown_report_with` and the streaming
//! `Converter`), on arbitrary text. The first byte picks the options: tables as GFM or HTML
//! (`--html`), `--math`, `--markers`, page markers, and a furniture window (`--stream`'s 4, or
//! the whole document).
#![no_main]

use doppler_md::model::Parser;
use doppler_md::{Converter, Options, Params, TableFormat, STREAM_WINDOW};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&ctl, bytes)) = data.split_first() else { return };
    let xhtml = String::from_utf8_lossy(bytes);
    let params = Params::default();
    let opts = Options {
        tables: if ctl & 1 != 0 { TableFormat::Html } else { TableFormat::Gfm },
        math: ctl & 2 != 0,
        markers: ctl & 4 != 0,
        table_markers: ctl & 32 != 0,
        page_markers: ctl & 8 != 0,
        first_page: None,
    };
    if ctl & 16 == 0 {
        let _ = doppler_md::to_markdown_report_with(&xhtml, &params, &opts);
    } else {
        let mut parser = Parser::with_glyphs(opts.math);
        let mut conv = Converter::new(&params, opts, Some(STREAM_WINDOW));
        let mut out = Vec::new();
        parser.push(&xhtml, &mut |page| conv.push(page, &mut |_, md| out.push(md)));
        let parse = parser.finish(&mut |page| conv.push(page, &mut |_, md| out.push(md)));
        let _ = conv.finish(parse, &mut |_, md| out.push(md));
    }
});
