//! Image markers: where pictures sit in the text, so a caller can put them back.
//!
//! The producer (`pdftotext -images`) says where each visible image lands; the image data is
//! never read. A picture between paragraphs gets a marker paragraph of its own, in reading
//! order, and a small picture inside a line of text gets the marker inside that line, in
//! its place among the words. Both are the Markdown image `![image](doppler-image:pN.M)`,
//! where `N` is the PDF page number and `M` is the picture's position in the producer's list
//! for that page (one-based), so the ids stay the same whatever the converter decides about
//! its neighbours. [`Note`] says what happened to each image.

use std::rc::Rc;

use crate::extract::settings::ScanPages;
use crate::layout::Budget;
use crate::model::{CopyClass, Line, Page, ScanKind, Word};
use crate::params::Params;
use crate::pyc::{fcmp, pmax, pmin};

/// The URL scheme of a marker.
pub const SCHEME: &str = "doppler-image:";

/// The marker of picture `index` (one-based) on page `page`.
pub fn marker(page: u32, index: usize) -> String {
    sealed(page, &index.to_string(), "")
}

/// A marker for picture id `p{page}.{id}` with `seal` after its `doppler` (see [`seal`]).
pub(crate) fn sealed(page: u32, id: &str, seal: &str) -> String {
    format!("![image](doppler{seal}-image:p{page}.{id})")
}

/// The marker of a full-page scan: `![page N scan](...)` for image id `id` (`pN.M`), with
/// `seal` after its `doppler` (see [`seal`]).
pub(crate) fn scan_marker(page: u32, id: &str, seal: &str) -> String {
    format!("![page {page} scan](doppler{seal}-image:{id})")
}

/// Whether a rendered part is a picture marker (sealed or not).
pub(crate) fn is_marker(part: &str) -> bool {
    part.starts_with("![image](doppler") && part.ends_with(')') && part.contains("-image:p")
}

/// A seal for one conversion: four private-use characters (plane 15) drawn from 64 bits of the
/// process's random hash keys. The converter's own markers carry it between `doppler` and the
/// `:` or `-image:` that follows, and its links from link annotations carry it between `](` and
/// the URI, so no text of the PDF (which cannot know it) can pass for either; [`unseal`] removes
/// it from each page's Markdown, so the markers and links come out as documented.
pub(crate) fn seal() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(0x0064_6f70_706c_6572);
    let bits = h.finish();
    (0..4)
        .map(|k| char::from_u32(0xF0000 + ((bits >> (16 * k)) & 0xFFFF) as u32 % 0xFFFE).unwrap_or('\u{F0000}'))
        .collect()
}

/// A page's Markdown as written. First, text of the PDF that could pass for the converter's
/// output is neutralised, however it was joined (glued words, a hyphen across lines, cells, math
/// rebuilt from glyphs; any case): every `doppler:` and `doppler-image:` that does not carry
/// `seal` gets a zero-width space after its `doppler`, and every `page-` followed by four or
/// more digits and `/image-` or `/figure-` (an image path, whatever the link prefix) gets one
/// after its `page`. Because a Markdown renderer decodes escapes, entities and percent signs in
/// a link (`page&#45;0001`, `page\-0001`, `page%2D0001`, `./`), no spelling of a path can be
/// matched reliably; so the syntax that makes a link is broken too: a zero-width space goes
/// between `]` and `(` (an inline link or image) and between `]` and `:` (a reference
/// definition), and after the `<` of every HTML tag (`<img`, `<a`, `<table background=...>`,
/// `<p style=...>`: any element can load a URL), and after the `<` of every `<!` and `<?` (a
/// comment, CDATA section or processing instruction would hide the converter's links that
/// follow), except table markup as the converter writes it (attribute-free, or `dir="rtl"`,
/// `rowspan`, `colspan`), script tags as it writes them (`<sup>`, `</sup>`, `<sub>`, `</sub>`,
/// attribute-free: they load nothing either) and the converter's sealed page markers. The
/// converter's own links from link annotations are kept: `](`, the seal, and a URI
/// [`kept_link`] accepts (checked when the link was written and again here). The `doppler` and
/// `page-` rules apply inside a kept URI as everywhere else. So that the text cannot turn a kept
/// link into an image by opening one before it (`![a\` glued to a linked word pairs its `![`
/// with the link's `](`), a zero-width space also goes between `!` and `[` of every `![` that
/// does not open one of the converter's sealed picture markers. Then the converter's own sealed
/// picture markers are expanded:
/// `expand` maps a marker's id (`pN.M`, `pN.gK`) to its link (`None` keeps
/// `doppler-image:<id>`). Last, the seal goes, leaving the converter's other markers exactly as
/// documented. Only the converter can therefore put a link into the Markdown, and only expansion
/// an image path: a kept link is to an absolute `http://`, `https://` or `mailto:` URI, which no
/// decoding turns into a path of this document.
pub(crate) fn unseal(md: &str, seal: &str, expand: &dyn Fn(&str) -> Option<String>) -> String {
    let bytes = md.as_bytes();
    let mut out = String::with_capacity(md.len());
    let mut from = 0;
    let at = |i: usize, s: &str| bytes.len() >= i + s.len() && bytes[i..i + s.len()].eq_ignore_ascii_case(s.as_bytes());
    // the converter's own markers open with `](doppler<seal>-image:`, its page markers with
    // `<!-- doppler<seal>:`
    let own = format!("](doppler{seal}");
    // its links from link annotations open with `](<seal>`
    let own_link = format!("]({seal}");
    let own_comment = format!("<!-- doppler{seal}:");
    let mut i = 0;
    while i + 1 < bytes.len() {
        // an image of the PDF's text: `![`, unless it opens a sealed picture marker of the
        // converter. Breaking the text's own `](` is not enough: its `![` could pair with the
        // `](` of a link the converter keeps
        if bytes[i] == b'!' && bytes[i + 1] == b'[' {
            if seal.is_empty() || !own_image_at(md, i + 2, &own) {
                out.push_str(&md[from..i + 1]);
                out.push('\u{200b}');
                from = i + 1;
            }
            i += 1;
            continue;
        }
        // a link of the PDF's text: `](` or `]:`, unless it is a sealed marker of the converter
        if bytes[i] == b']' && (bytes[i + 1] == b'(' || bytes[i + 1] == b':') {
            let kept = !seal.is_empty()
                && (md[i..].starts_with(&own)
                    || (md[i..].starts_with(&own_link) && link_scheme_at(bytes, i + own_link.len())));
            if !kept {
                out.push_str(&md[from..i + 1]);
                out.push('\u{200b}');
                from = i + 1;
            }
            i += 1;
            continue;
        }
        // an HTML tag: any element can load a URL through some attribute (`background=`,
        // `style="...url(...)"`, `<mglyph src=...>`, ...), so every tag is broken except the
        // table markup the converter writes itself (attribute-free, or `dir`, `rowspan`,
        // `colspan` with plain values)
        if bytes[i] == b'<' && tag_start_at(bytes, i + 1) {
            if let Some(len) = own_table_tag_at(bytes, i).or_else(|| script_tag_at(bytes, i)) {
                i += len;
                continue;
            }
            if !seal.is_empty() && md[i..].starts_with(&own_comment) {
                i += own_comment.len();
                continue;
            }
            out.push_str(&md[from..i + 1]);
            out.push('\u{200b}');
            from = i + 1;
            i += 1;
            continue;
        }
        if i + 5 > bytes.len() {
            i += 1;
            continue;
        }
        // only a `d` or a `p` (any case) can start the other patterns
        let lead = bytes[i] | 0x20;
        if lead != b'd' && lead != b'p' {
            i += 1;
            continue;
        }
        if at(i, "doppler") && (at(i + 7, ":") || at(i + 7, "-image:")) {
            out.push_str(&md[from..i + 7]);
            out.push('\u{200b}');
            from = i + 7;
            i += 7;
        } else if at(i, "page-") && image_path_at(bytes, i + 5) {
            out.push_str(&md[from..i + 4]);
            out.push('\u{200b}');
            from = i + 4;
            i += 5;
        } else {
            i += 1;
        }
    }
    out.push_str(&md[from..]);
    if seal.is_empty() {
        return out;
    }
    let sealed = format!("doppler{seal}-image:");
    let out = if out.contains(&sealed) {
        let mut x = String::with_capacity(out.len() + 64);
        let mut rest = out.as_str();
        while let Some(k) = rest.find(&sealed) {
            x.push_str(&rest[..k]);
            let after = &rest[k + sealed.len()..];
            let end = after.find(')').unwrap_or(after.len());
            let id = &after[..end];
            match expand(id) {
                Some(link) => x.push_str(&link),
                None => {
                    x.push_str(SCHEME);
                    x.push_str(id);
                }
            }
            rest = &after[end..];
        }
        x.push_str(rest);
        x
    } else {
        out
    };
    out.replace(seal, "")
}

/// Whether `b[i..]` (just after a `<`) starts an HTML tag: an ASCII letter, or `/` and one;
/// or a comment, CDATA section, declaration or processing instruction (`<!--`, `<![CDATA[`,
/// `<!X`, `<?`), each of which hides what follows it up to its end, the converter's links
/// included.
fn tag_start_at(b: &[u8], i: usize) -> bool {
    match b.get(i) {
        Some(c) if c.is_ascii_alphabetic() => true,
        Some(b'!' | b'?') => true,
        Some(b'/') => b.get(i + 1).is_some_and(|c| c.is_ascii_alphabetic()),
        _ => false,
    }
}

/// The length of the tag at `b[i..]` (from its `<`) when it is table markup as the converter
/// writes it: `<table>`, `<thead>`, `<tbody>`, `<tr>`, `<th>`, `<td>` or their closing tags,
/// with no attribute other than `dir="rtl"`, `rowspan="N"` and `colspan="N"` (digits). Such a
/// tag loads nothing, whether the converter or the PDF's text wrote it.
fn own_table_tag_at(b: &[u8], i: usize) -> Option<usize> {
    const TAGS: [&[u8]; 6] = [b"table", b"thead", b"tbody", b"tr", b"th", b"td"];
    let mut k = i + 1;
    let closing = b.get(k) == Some(&b'/');
    if closing {
        k += 1;
    }
    let name_len = b[k.min(b.len())..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
    if !TAGS.iter().any(|t| *t == &b[k..k + name_len]) {
        return None;
    }
    k += name_len;
    loop {
        match b.get(k) {
            Some(b'>') => return Some(k + 1 - i),
            Some(b' ') if !closing => {
                k += 1;
                let rest = &b[k..];
                let value_at = if rest.starts_with(b"dir=\"rtl\"") {
                    k += 9;
                    continue;
                } else if rest.starts_with(b"rowspan=\"") || rest.starts_with(b"colspan=\"") {
                    k + 9
                } else {
                    return None;
                };
                let digits = b[value_at.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
                if digits == 0 || digits > 6 || b.get(value_at + digits) != Some(&b'"') {
                    return None;
                }
                k = value_at + digits + 1;
            }
            _ => return None,
        }
    }
}

/// The length of the tag at `b[i..]` (from its `<`) when it is a script tag exactly as the
/// converter writes it (`scripts::tags`): `<sup>`, `</sup>`, `<sub>` or `</sub>`, lower case,
/// with no attribute. Such a tag loads nothing and hides nothing after it, whether the converter
/// or the text of the PDF wrote it.
fn script_tag_at(b: &[u8], i: usize) -> Option<usize> {
    const TAGS: [&[u8]; 4] = [b"<sup>", b"</sup>", b"<sub>", b"</sub>"];
    let rest = b.get(i..)?;
    TAGS.iter().find(|t| rest.starts_with(t)).map(|t| t.len())
}

/// Whether the `![` whose alt text starts at `md[j..]` opens a picture marker of the converter:
/// alt text without a bracket, then `own` (`](doppler<seal>`). The converter's alt texts
/// (`image`, `page N scan`) hold no bracket, and each of its markers has its own `![`, so an
/// `![` of the PDF's text never reaches a sealed `](` without crossing a bracket.
fn own_image_at(md: &str, j: usize, own: &str) -> bool {
    let b = md.as_bytes();
    match b[j..].iter().position(|&c| c == b'[' || c == b']') {
        Some(k) => b[j + k] == b']' && md[j + k..].starts_with(own),
        None => false,
    }
}

/// Whether `uri` is one the converter keeps as a link beside its markers: `mailto:` (any case),
/// or `http://` or `https://` (any case) and a plain host: ASCII letters, digits, `.`, `-` and
/// `_`, starting with a letter or digit, then an optional `:port`, ending the URI or followed by
/// `/`, `?` or `#`. Such a URI names its own host to every resolver, and `mailto:` has no path:
/// whatever a renderer decodes in the rest, the link cannot resolve to a file of this document.
/// Not kept, because some resolver reads them as a path beside the document: no `//`
/// (`http:images/...`, `https:/images/...`), an empty host (`https:///images/...`), a host
/// that is only spelled with dots or percent signs (`https://%2e/...`). User info
/// (`https://user@host/`), bracketed addresses and hosts outside ASCII (which arrive
/// percent-encoded) are not kept either.
pub(crate) fn kept_link(uri: &str) -> bool {
    link_scheme_at(uri.as_bytes(), 0)
}

/// Whether `b[i..]` starts a URI [`kept_link`] accepts; a `)` may end it as well (the end of a
/// link's destination: a URI itself never holds one, see `annots::safe_uri`).
fn link_scheme_at(b: &[u8], i: usize) -> bool {
    let rest = b.get(i..).unwrap_or(&[]);
    let starts = |s: &str| rest.len() >= s.len() && rest[..s.len()].eq_ignore_ascii_case(s.as_bytes());
    if starts("mailto:") {
        return true;
    }
    let Some(scheme) = ["http://", "https://"].into_iter().find(|s| starts(s)) else { return false };
    let host = &rest[scheme.len()..];
    let name = host.iter().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_')).count();
    if name == 0 || !host[0].is_ascii_alphanumeric() {
        return false;
    }
    let mut end = name;
    if host.get(end) == Some(&b':') {
        end += 1 + host[end + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
    }
    matches!(host.get(end), None | Some(b'/' | b'?' | b'#' | b')'))
}

/// Whether `b[i..]` is four or more ASCII digits, then `/image-` or `/figure-` (any case).
fn image_path_at(b: &[u8], i: usize) -> bool {
    let digits = b[i.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits < 4 {
        return false;
    }
    let rest = &b[i + digits..];
    let starts = |s: &[u8]| rest.len() >= s.len() && rest[..s.len()].eq_ignore_ascii_case(s);
    starts(b"/image-") || starts(b"/figure-")
}

/// What became of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// a marker paragraph between paragraphs
    Block,
    /// a marker inside a line of text
    Inline,
    /// covers the page under its text (a scan with a text layer): no marker
    Background,
    /// wholly inside the header or footer band: no marker
    Furniture,
    /// the same backdrop picture at the same place on enough pages: no marker
    Watermark,
    /// below the size floors: no marker
    Small,
    /// drawn again at the same place: no marker
    Duplicate,
    /// text-sized, among text, on a page full of them (text drawn as pictures): no marker
    Fragment,
    /// one of several neighbouring images marked together, at the first of them (`group`)
    Grouped,
    /// vector drawing among a mass of words (a form, a callout of prose): no marker
    Text,
    /// the page is a scan of this image (and the images grouped with it): the page's Markdown
    /// starts with `![page N scan](...)`, then its (OCR) text
    PageScan,
}

impl Fate {
    pub fn as_str(self) -> &'static str {
        match self {
            Fate::Block => "block",
            Fate::Inline => "inline",
            Fate::Background => "background",
            Fate::Furniture => "furniture",
            Fate::Watermark => "watermark",
            Fate::Small => "small",
            Fate::Duplicate => "duplicate",
            Fate::Fragment => "fragment",
            Fate::Grouped => "grouped",
            Fate::Text => "text",
            Fate::PageScan => "page-scan",
        }
    }

    /// Whether the image has a marker, and so a link, in the Markdown.
    pub fn marked(self) -> bool {
        matches!(self, Fate::Block | Fate::Inline | Fate::PageScan)
    }
}

/// How the file of a full-page scan is made: the scan image's own pixels when its dictionary
/// allows, it is upright and nothing else shows over it (`orient="0"`, `overlaid="0"`), else a
/// render of the page region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanSource {
    /// its JPEG stream, copied without its metadata segments (`.jpg`)
    Jpeg,
    /// its 1-bit samples, decoded once (`.png`)
    Bilevel,
    /// its samples decoded once at native size, scaled to `--scan-max-dpi` at most (raster format)
    Decode,
    /// a render of its box at `--scan-dpi` (raster format): tiles, layers, a turned or inline
    /// image, or `--scan-pages render`
    Render,
}

impl ScanSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ScanSource::Jpeg => "jpeg",
            ScanSource::Bilevel => "bilevel",
            ScanSource::Decode => "decode",
            ScanSource::Render => "render",
        }
    }
}

/// One image of the report.
#[derive(Clone, Debug)]
pub struct Note {
    pub id: String,
    pub page: u32,
    pub bbox: (f64, f64, f64, f64),
    pub px: (u32, u32),
    pub mask: bool,
    /// vector drawing (`<graphic>` clusters), not an image
    pub vector: bool,
    pub fate: Fate,
    /// images marked together at this one (1 when alone); its box is then the union of theirs
    pub members: usize,
    /// for a grouped image, the id of the image that stands for the group
    pub group: Option<String>,
    /// the image XObject (`ref="num gen"` from the producer), when known
    pub obj: Option<(u32, u32)>,
    /// drawn upright with nothing over it, cutting or masking it, not an image mask (the
    /// producer's `orient="0"`, `overlaid="0"`, no `smask=`): only such placements of one object
    /// are linked as repeats at conversion, since their renders are the same
    pub plain: bool,
    /// lines of text lie inside the box (a crop of it holds labels: encode it losslessly)
    pub text: bool,
    /// the file written for it by image extraction (`pdftomarkdown --images-dir`): its path
    /// relative to the images folder
    pub file: Option<String>,
    /// its link's path relative to the images folder (see [`crate::extract::layout`]): set for
    /// marked images when the page is written; a repeat's is its first placement's path
    pub link: Option<String>,
    /// a repeat of an earlier marked image (same image object, same size), known at conversion:
    /// that image's id
    pub repeat_of: Option<String>,
    /// its page ran out of layout work and was written as plain lines: a block marker then
    /// follows the page's text instead of sitting in reading order
    pub degraded: bool,
    /// part of its page's full-page scan (the producer's `scan=`): how the scan's file is made.
    /// Set whatever `--scan-pages` says; with `skip` such an image keeps its own placement and
    /// is not extracted, with `copy` a scan that is not copied is a background (not extracted)
    pub scan: Option<ScanSource>,
}

/// A picture that is its own paragraph: the marker and the box it fills.
#[derive(Clone, Debug)]
pub struct Figure {
    pub marker: Rc<str>,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    /// lines of the page drawn inside the figure (labels of a vector figure), written after
    /// the marker instead of in the page's flow
    pub labels: Vec<usize>,
}

/// Decide each image of `page`. Neighbouring images (within about a line of each other, one
/// after another) are one figure: a diagram or a chart assembled from pieces, or a line of
/// words drawn as pictures. A figure is marked once, at its representative: the first of its
/// images. Inline pictures are put into their lines of `page` now; the figures that stand
/// alone come back for the layout to order. The search for each figure's line and its text is
/// charged to `budget`; once that runs out, figures are marked between paragraphs and not
/// checked for text.
///
/// A page the producer calls a scan (`scan=`, `scanImage=`) gets [`Fate::PageScan`] for its
/// scan image first (unless `scans` is [`ScanPages::Skip`]): a tiled or layered scan groups the
/// page's other images of at least 1% of the page with it, its box their union. The caller
/// puts the scan's marker at the top of the page. With [`ScanPages::Copy`] only a scan copied
/// as its own bytes ([`ScanSource::Jpeg`], [`ScanSource::Bilevel`]) is one; the images of any
/// other scan are [`Fate::Background`].
#[allow(clippy::too_many_arguments)]
pub fn place(
    page: &mut Page,
    drop: &[bool],
    body: f64,
    p: &Params,
    number: u32,
    watermarks: &[bool],
    seal: &str,
    budget: &mut Budget,
    scans: ScanPages,
) -> (Vec<Figure>, Vec<Note>) {
    let images = std::mem::take(&mut page.images);
    // the page's scan: its image, the images that make it with it, and how its file is made
    let scan: Option<(usize, Vec<usize>, ScanSource)> = page.scan.and_then(|sc| {
        let k = sc.image.checked_sub(1)?;
        let im = images.get(k)?;
        if im.mask || page.images_truncated {
            return None;
        }
        let area = pmax(page.width * page.height, 1.0);
        let members: Vec<usize> = match sc.kind {
            ScanKind::Single => vec![k],
            ScanKind::Tiled | ScanKind::Layered => std::iter::once(k)
                .chain((0..images.len()).filter(|&i| {
                    let o = &images[i];
                    i != k && (o.x1 - o.x0) * (o.y1 - o.y0) >= 0.01 * area
                }))
                .collect(),
        };
        let source = if scans == ScanPages::Render || sc.kind != ScanKind::Single || !im.copy_exact || im.obj.is_none()
        {
            ScanSource::Render
        } else {
            match im.copy {
                CopyClass::Jpeg => ScanSource::Jpeg,
                CopyClass::Bilevel => ScanSource::Bilevel,
                CopyClass::Decode => ScanSource::Decode,
                CopyClass::Render => ScanSource::Render,
            }
        };
        Some((k, members, source))
    });
    // `copy` (the default) keeps a page scan only when its file is the scan's own bytes (a JPEG
    // copied unchanged, 1-bit samples as PNG): this is final now, from the producer's
    // `copyable=`/`copy=`, so the links are. Any other scan is the page's backdrop, unmarked
    // and not extracted (the host's page rendering pictures the page)
    let copied = scan.as_ref().is_some_and(|(_, _, src)| matches!(src, ScanSource::Jpeg | ScanSource::Bilevel));
    let placed_scan = match scans {
        ScanPages::Skip => false,
        ScanPages::Copy => copied,
        ScanPages::Image | ScanPages::Render => true,
    };
    let backdrop_scan = scans == ScanPages::Copy && !copied;
    let mut figures = Vec::new();
    let mut notes: Vec<Note> = Vec::with_capacity(images.len());
    let area = pmax(page.width * page.height, 1.0);
    let band = p.furniture_band * page.height;
    let kept_text = page.lines.iter().zip(drop).any(|(l, d)| !*d && !l.text().trim().is_empty());
    let mut seen: Vec<(f64, f64, f64, f64)> = Vec::new();
    // images that may get a marker: the others are settled here
    let mut candidates: Vec<usize> = Vec::new();
    for (i, im) in images.iter().enumerate() {
        let (w, h) = (im.x1 - im.x0, im.y1 - im.y0);
        let floor = if im.mask { p.image_min_mask } else { p.image_min_size };
        let bbox = (im.x0, im.y0, im.x1, im.y1);
        let in_scan = scan.as_ref().filter(|(_, m, _)| m.contains(&i));
        // a page scan comes first; then a page background: a scan repeats its page image on
        // every page, which is not a watermark
        let fate = if let Some((k, _, _)) = in_scan.filter(|_| placed_scan) {
            Some(if *k == i { Fate::PageScan } else { Fate::Grouped })
        } else if in_scan.is_some() && backdrop_scan {
            Some(Fate::Background)
        } else if w * h >= p.image_background_share * area && kept_text {
            Some(Fate::Background)
        } else if watermarks.get(i).copied().unwrap_or(false) {
            Some(Fate::Watermark)
        } else if pmin(w, h) < floor {
            Some(Fate::Small)
        } else if seen.iter().any(|s| same_box(*s, bbox)) {
            Some(Fate::Duplicate)
        } else if im.y1 <= band || im.y0 >= page.height - band {
            Some(Fate::Furniture)
        } else {
            seen.push(bbox);
            candidates.push(i);
            None
        };
        notes.push(Note {
            id: format!("p{number}.{}", i + 1),
            page: number,
            bbox,
            px: (im.px_w, im.px_h),
            mask: im.mask,
            vector: false,
            fate: fate.unwrap_or(Fate::Block),
            members: 1,
            group: None,
            obj: im.obj,
            plain: im.plain,
            text: false,
            file: None,
            degraded: false,
            link: None,
            repeat_of: None,
            scan: in_scan.map(|(_, _, src)| *src),
        });
    }
    if let Some((k, members, _)) = scan.as_ref().filter(|_| placed_scan) {
        let id = notes[*k].id.clone();
        let b = members.iter().fold((f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |b, &i| {
            let im = &images[i];
            (pmin(b.0, im.x0), pmin(b.1, im.y0), pmax(b.2, im.x1), pmax(b.3, im.y1))
        });
        notes[*k].bbox = b;
        notes[*k].members = members.len();
        for &i in members.iter().filter(|&&i| i != *k) {
            notes[i].group = Some(id.clone());
        }
    }
    let boxes: Vec<(f64, f64, f64, f64)> = images.iter().map(|im| (im.x0, im.y0, im.x1, im.y1)).collect();
    let units: Vec<Vec<usize>> = clusters(&boxes, &candidates, pmax(p.image_group_gap * body, 2.0));
    let bbox_of = |unit: &[usize]| {
        unit.iter().fold((f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |b, &i| {
            let im = &images[i];
            (pmin(b.0, im.x0), pmin(b.1, im.y0), pmax(b.2, im.x1), pmax(b.3, im.y1))
        })
    };
    // pieces that together cover the page under its text (a scan drawn as strips or tiles) are
    // its background, like one page-sized picture
    let backdrop: Vec<bool> = units
        .iter()
        .map(|u| {
            let b = bbox_of(u);
            u.len() > 1 && kept_text && (b.2 - b.0) * (b.3 - b.1) >= p.image_background_share * area
        })
        .collect();
    // the line each unit would sit in, when it is text-sized and in one
    let lines: Vec<Option<usize>> = units
        .iter()
        .zip(&backdrop)
        .map(|(u, &backdrop)| {
            if backdrop {
                return None;
            }
            let b = bbox_of(u);
            let short = b.3 - b.1 <= p.image_inline_height * body;
            if short && budget.spend(page.lines.len()) { inline_line(page, drop, b) } else { None }
        })
        .collect();
    // a page with this many pictures inside its text has text drawn as pictures: word-sized
    // fragments are not figures to restitch
    let fragments = lines.iter().flatten().count() as f64 > p.image_inline_max;
    for ((unit, line), backdrop) in units.iter().zip(lines).zip(backdrop) {
        if backdrop {
            for &i in unit {
                notes[i].fate = Fate::Background;
            }
            continue;
        }
        let rep = unit[0];
        let b = bbox_of(unit);
        let id = notes[rep].id.clone();
        let marker = sealed(number, &(rep + 1).to_string(), seal);
        notes[rep].members = unit.len();
        if unit.len() > 1 {
            notes[rep].bbox = b;
            notes[rep].mask = unit.iter().all(|&i| images[i].mask);
        }
        notes[rep].text = budget.spend(page.lines.len()) && holds_text(page, drop, b);
        // on such a page, a figure made only of text-sized pieces is words too (lines of them
        // run together, which a marker would cut in two)
        let word_sized = || unit.iter().all(|&i| images[i].y1 - images[i].y0 <= p.image_inline_height * body);
        notes[rep].fate = match line {
            Some(_) if fragments => Fate::Fragment,
            None if fragments && word_sized() => Fate::Fragment,
            Some(li) => {
                insert_marker(page, li, b, &marker);
                Fate::Inline
            }
            None => {
                figures.push(Figure {
                    marker: Rc::from(marker),
                    x0: b.0,
                    y0: b.1,
                    x1: b.2,
                    y1: b.3,
                    labels: Vec::new(),
                });
                Fate::Block
            }
        };
        for &i in &unit[1..] {
            notes[i].fate = Fate::Grouped;
            notes[i].group = Some(id.clone());
        }
    }
    page.images = images;
    (figures, notes)
}

/// Candidate boxes (x0, y0, x1, y1) that touch once each is grown by `gap` points,
/// transitively, each group in ascending order of index and the groups by their first box.
pub(crate) fn clusters(boxes: &[(f64, f64, f64, f64)], candidates: &[usize], gap: f64) -> Vec<Vec<usize>> {
    let n = candidates.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    // sweep by left edge: only images whose grown left edge is within reach can touch
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| fcmp(boxes[candidates[a]].0, boxes[candidates[b]].0));
    let mut reach: Vec<usize> = Vec::new();
    for &b in &order {
        let ib = boxes[candidates[b]];
        reach.retain(|&a| boxes[candidates[a]].2 + gap >= ib.0);
        for &a in &reach {
            let ia = boxes[candidates[a]];
            if ia.3 + gap >= ib.1 && ib.3 + gap >= ia.1 {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra != rb {
                    parent[ra.max(rb)] = ra.min(rb);
                }
            }
        }
        reach.push(b);
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut slot: Vec<Option<usize>> = vec![None; n];
    for k in 0..n {
        let r = find(&mut parent, k);
        match slot[r] {
            Some(g) => groups[g].push(candidates[k]),
            None => {
                slot[r] = Some(groups.len());
                groups.push(vec![candidates[k]]);
            }
        }
    }
    groups
}

/// Whether a kept line of text lies mostly (half its area) inside the box `b`.
pub(crate) fn holds_text(page: &Page, drop: &[bool], b: (f64, f64, f64, f64)) -> bool {
    page.lines.iter().zip(drop).any(|(l, d)| {
        if *d || l.words.is_empty() {
            return false;
        }
        let w = pmin(l.x1, b.2) - pmax(l.x0, b.0);
        let h = pmin(l.y1, b.3) - pmax(l.y0, b.1);
        let area = (l.x1 - l.x0) * (l.y1 - l.y0);
        w > 0.0 && h > 0.0 && area > 0.0 && w * h >= 0.5 * area
    })
}

fn same_box(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1.0 && (a.1 - b.1).abs() < 1.0 && (a.2 - b.2).abs() < 1.0 && (a.3 - b.3).abs() < 1.0
}

/// The kept line of text that a box sits in: at least half of the shorter of the two heights
/// overlap, and the box lies within the line's horizontal extent (within two line heights of
/// either end). The one with the most overlap.
fn inline_line(page: &Page, drop: &[bool], b: (f64, f64, f64, f64)) -> Option<usize> {
    let mid = (b.0 + b.2) / 2.0;
    let mut best: Option<(usize, f64)> = None;
    for (li, line) in page.lines.iter().enumerate() {
        if drop[li] || line.words.is_empty() || line.rtl() {
            continue;
        }
        let overlap = pmin(line.y1, b.3) - pmax(line.y0, b.1);
        let shorter = pmin(line.y1 - line.y0, b.3 - b.1);
        let slack = 2.0 * pmax(line.size(), 1.0);
        if shorter <= 0.0 || overlap < 0.5 * shorter || mid < line.x0 - slack || mid > line.x1 + slack {
            continue;
        }
        if best.is_none_or(|(_, o)| overlap > o) {
            best = Some((li, overlap));
        }
    }
    best.map(|(li, _)| li)
}

/// Put `marker` into line `li` of `page`, where the box `b` lies among its words.
fn insert_marker(page: &mut Page, li: usize, b: (f64, f64, f64, f64), marker: &str) {
    let line = &page.lines[li];
    let mid = (b.0 + b.2) / 2.0;
    let at = line.words.iter().position(|w| (w.x0 + w.x1) / 2.0 > mid).unwrap_or(line.words.len());
    let neighbour = &line.words[at.saturating_sub(1).min(line.words.len() - 1)];
    let word = Word {
        text: Rc::from(marker),
        x0: b.0,
        x1: b.2,
        y0: pmin(neighbour.y0, b.1),
        y1: pmax(neighbour.y1, b.3),
        bold: false,
        italic: false,
        math_font: false,
        space: true,
        glyphs: Default::default(),
        link: None,
        ..neighbour.clone()
    };
    let mut words = line.words.clone();
    words.insert(at, word);
    let new = Line::new(words, line.block, line.flow);
    page.lines[li] = Rc::new(new);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEAL: &str = "\u{F0001}\u{F0002}\u{F0003}\u{F0004}";

    fn plain(md: &str) -> String {
        unseal(md, SEAL, &|_| None)
    }

    #[test]
    fn the_converters_links_are_kept_and_the_texts_are_not() {
        // sealed: the link as documented, without the seal
        let md = format!("see [a]({SEAL}https://example.org/a%20b) and [b]({SEAL}MAILTO:a@b.org)");
        assert_eq!(plain(&md), "see [a](https://example.org/a%20b) and [b](MAILTO:a@b.org)");
        // text of the PDF that spells a link, a reference definition or an image
        assert_eq!(plain("[a](https://example.org)"), "[a]\u{200b}(https://example.org)");
        assert_eq!(plain("[a]: https://example.org"), "[a]\u{200b}: https://example.org");
        assert_eq!(
            plain("![a](images/page-0001/image-001.webp)"),
            "!\u{200b}[a]\u{200b}(images/page\u{200b}-0001/image-001.webp)"
        );
        // without a seal nothing is the converter's
        assert_eq!(unseal("[a](https://example.org)", "", &|_| None), "[a]\u{200b}(https://example.org)");
    }

    #[test]
    fn a_sealed_link_is_kept_only_to_an_absolute_uri() {
        for uri in [
            "http:images/page%2D0001/image-001.webp",
            "https:/images/a.webp",
            "images/a.webp",
            "//example.org/a",
            "javascript:alert%281%29",
            "data:text/html,x",
            "https:",
            "mailto",
            "",
            // no host, or none that every resolver reads as one
            "https://",
            "http://",
            "https:///images/page%2D0001/image-001.webp",
            "https:///../docs/images/page%2D0001/image-001.webp",
            "https://%2e/images/page%2D0001/image-001.webp",
            "https://./images/a.webp",
            "https://-x/a",
            "https://?x",
            "https://#x",
            "https://user:pw@images/a.webp",
            "https://example&period;org/a",
            "https://example.org:80a/",
            "https://%5B::1%5D/",
        ] {
            let out = plain(&format!("[a]({SEAL}{uri})"));
            assert!(out.starts_with("[a]\u{200b}("), "{uri}: {out:?}");
            assert!(!out.contains(SEAL), "{uri}: {out:?}");
        }
        // at the very end of the text
        assert_eq!(plain(&format!("[a]({SEAL}")), "[a]\u{200b}(");
        // the marker and path rules reach inside a kept URI
        assert_eq!(
            plain(&format!("[a]({SEAL}https://example.org/page-0001/image-001.webp)")),
            "[a](https://example.org/page\u{200b}-0001/image-001.webp)"
        );
        assert_eq!(
            plain(&format!("[a]({SEAL}https://example.org/doppler:x)")),
            "[a](https://example.org/doppler\u{200b}:x)"
        );
    }

    #[test]
    fn a_kept_link_names_a_plain_host() {
        for uri in [
            "https://example.org",
            "HTTPS://Example.ORG/a%20b?c=d#e",
            "http://a-b_c.example:8080/x",
            "http://127.0.0.1:/",
            "https://example.org?x",
            "https://example.org#x",
            "mailto:a@b.org",
        ] {
            assert!(kept_link(uri), "{uri}");
            assert_eq!(plain(&format!("[a]({SEAL}{uri})")), format!("[a]({uri})"), "{uri}");
        }
    }

    #[test]
    fn the_texts_image_openers_cannot_take_a_kept_link() {
        // the text opens an image and stops the converter's `[` from opening the link: without
        // the break, `![a\[b](uri)` is an image of the URI
        let md = format!("![a\\[b]({SEAL}https://text.example/t.png) tail");
        assert_eq!(plain(&md), "!\u{200b}[a\\[b](https://text.example/t.png) tail");
        let md = format!("![x ` [q`r]({SEAL}https://text.example/t.png)");
        assert_eq!(plain(&md), "!\u{200b}[x ` [q`r](https://text.example/t.png)");
        // the converter's picture markers keep their `![`
        let own = format!("![image](doppler{SEAL}-image:p1.1) and ![page 3 scan](doppler{SEAL}-image:p3.scan)");
        assert_eq!(plain(&own), "![image](doppler-image:p1.1) and ![page 3 scan](doppler-image:p3.scan)");
        // an opener of the text before one of them does not
        let md = format!("![x ![image](doppler{SEAL}-image:p1.1) y]({SEAL}https://text.example/t.png)");
        assert_eq!(plain(&md), "!\u{200b}[x ![image](doppler-image:p1.1) y](https://text.example/t.png)");
        // nor one whose bracket never closes, or that ends the text
        assert_eq!(plain("a ![b"), "a !\u{200b}[b");
        assert_eq!(plain("a !["), "a !\u{200b}[");
        assert_eq!(unseal("![a]", "", &|_| None), "!\u{200b}[a]");
    }

    #[test]
    fn script_tags_are_kept_only_as_the_converter_writes_them() {
        assert_eq!(plain("x<sup>2</sup> and H<sub>2</sub>O"), "x<sup>2</sup> and H<sub>2</sub>O");
        for (tag, broken) in [
            ("<sup onclick=x>", "<\u{200b}sup onclick=x>"),
            ("<sup >", "<\u{200b}sup >"),
            ("<SUP>", "<\u{200b}SUP>"),
            ("</sub >", "<\u{200b}/sub >"),
            ("<sub/>", "<\u{200b}sub/>"),
            ("<super>", "<\u{200b}super>"),
            ("<sup", "<\u{200b}sup"),
            ("<a href=x>", "<\u{200b}a href=x>"),
        ] {
            assert_eq!(plain(tag), broken);
        }
    }
}
