//! Links and filled form fields (`pdftotext -annots`).
//!
//! **Links.** A link annotation whose action is a URI with an `http`, `https` or `mailto` scheme
//! becomes a Markdown link over the words it covers (a word's centre inside the annotation's
//! box): `[text](uri)`. Any other scheme (`javascript:`, `file:`, `data:`, a relative
//! reference), and every internal destination (GoTo, named actions: a page of the same PDF has
//! no address in the Markdown), stays plain text. The URI is checked again here (scheme, at most
//! [`MAX_URI_BYTES`] bytes) and percent-encodes spaces, parentheses, brackets, angle brackets,
//! backslashes, quotes and anything outside printable ASCII, so it cannot end the link or the
//! line; `[`, `]` and `\` in the link text are escaped. Links are written in prose, headings,
//! captions and list items, only after the layout has decided everything from the plain text
//! (the same paragraphs, headings and tables as without links); table cells keep plain text.
//!
//! **Form fields.** A text or choice field's value is placed after its label: the nearest line
//! on the field's row that ends left of it (the value goes into that line after the label), else
//! the nearest line just above it (the value goes on a line of its own below the label), else on
//! a line of its own where the field is. A check box or radio button is `[x]` (on) or `[ ]` (off)
//! at its place in its row: before a label to its right, that line becomes a list item
//! (`- [x] I agree`), one per widget. The words the field's appearance drew are not used (the
//! producer marks them `widget="1"`). Values are document data, written as content only.
//!
//! Work is bounded: at most [`crate::model::MAX_PAGE_LINKS`] links and
//! [`crate::model::MAX_PAGE_FIELDS`] fields a page (the parser's caps), and [`MAX_PAGE_WORK`]
//! word visits a page for each of the two; past it the page's links are not applied and its
//! remaining fields go on lines of their own after its other lines.
//!
//! A line that starts with a word `[x]` or `[ ]` opens a list item: the marks this module writes
//! (a PDF's own `[x]` at the start of a line does too).

use std::rc::Rc;

use crate::model::MAX_URI_BYTES;
use crate::model::{FieldBox, FieldValue, Line, Page, Word};
use crate::pyc::{fcmp, pmax, pmin};

/// Word visits (link boxes times words, fields times lines) a page may use.
pub const MAX_PAGE_WORK: usize = 4_000_000;

/// The URI to write for a link, or `None` when it is not one to write: an `http`, `https` or
/// `mailto` scheme (any case), at most [`MAX_URI_BYTES`] bytes, with spaces, parentheses,
/// brackets, angle brackets, quotes, backslashes, `|`, `` ` ``, braces, `^` and anything
/// outside printable ASCII percent-encoded.
pub fn safe_uri(uri: &str) -> Option<String> {
    let uri = uri.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_control());
    if uri.len() > MAX_URI_BYTES {
        return None;
    }
    let colon = uri.find(':')?;
    let scheme = &uri[..colon];
    if !(scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || scheme.eq_ignore_ascii_case("mailto"))
    {
        return None;
    }
    if uri.len() == colon + 1 {
        return None;
    }
    let mut out = String::with_capacity(uri.len());
    for b in uri.bytes() {
        let keep = b.is_ascii_graphic()
            && !matches!(
                b,
                b'(' | b')' | b'[' | b']' | b'<' | b'>' | b'"' | b'\'' | b'\\' | b'|' | b'`' | b'{' | b'}' | b'^'
            );
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    (out.len() <= 3 * MAX_URI_BYTES).then_some(out)
}

/// Gives each word of the page whose centre lies inside a link box that box's URI (the
/// smallest box when several hold it). Returns how many words got one.
pub(crate) fn assign_links(page: &mut Page) -> usize {
    if page.links.is_empty() {
        return 0;
    }
    let links: Vec<(f64, f64, f64, f64, Rc<str>)> =
        page.links.iter().filter_map(|l| safe_uri(&l.uri).map(|u| (l.x0, l.y0, l.x1, l.y1, Rc::from(u)))).collect();
    if links.is_empty() {
        return 0;
    }
    let words: usize = page.lines.iter().map(|l| l.words.len()).sum();
    if words.saturating_mul(links.len()) > MAX_PAGE_WORK {
        page.annots_truncated = true;
        return 0;
    }
    let mut n = 0;
    for line in &mut page.lines {
        let mut hits: Vec<Option<Rc<str>>> = Vec::with_capacity(line.words.len());
        let mut any = false;
        for w in &line.words {
            let (cx, cy) = ((w.x0 + w.x1) / 2.0, (w.y0 + w.y1) / 2.0);
            let best = links
                .iter()
                .filter(|l| l.0 - 1.0 <= cx && cx <= l.2 + 1.0 && l.1 - 1.0 <= cy && cy <= l.3 + 1.0)
                .min_by(|a, b| fcmp((a.2 - a.0) * (a.3 - a.1), (b.2 - b.0) * (b.3 - b.1)));
            any |= best.is_some();
            hits.push(best.map(|l| l.4.clone()));
        }
        if any {
            let mut ws = line.words.clone();
            for (w, h) in ws.iter_mut().zip(hits) {
                if h.is_some() {
                    n += 1;
                }
                w.link = h;
            }
            *line = Rc::new(Line::new_like(ws, line));
        }
    }
    n
}

/// A word's text with `[`, `]` and `\` escaped, for a link's text.
fn escape_link_text(t: &str, out: &mut String) {
    for c in t.chars() {
        if matches!(c, '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
}

/// The words of a paragraph, in reading order, with their links; empty when none has one (or a
/// line reads right to left: its words are not in text order).
pub(crate) fn linked_words(lines: &[Rc<Line>]) -> Vec<(Rc<str>, Option<Rc<str>>)> {
    if !lines.iter().any(|l| l.words.iter().any(|w| w.link.is_some())) || lines.iter().any(|l| l.rtl()) {
        return Vec::new();
    }
    lines.iter().flat_map(|l| l.words.iter().map(|w| (w.text.clone(), w.link.clone()))).collect()
}

/// `text` (a paragraph as written) with Markdown links over the runs of linked `words`. The
/// words are found in the text in order; when one is not found (the text was rewritten past
/// recognition), the text is returned unchanged.
pub(crate) fn link_text(text: &str, words: &[(Rc<str>, Option<Rc<str>>)]) -> String {
    if words.is_empty() {
        return text.to_string();
    }
    // (start, end) of each word in `text`
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(words.len());
    let mut at = 0;
    for (t, _) in words {
        let t: &str = t;
        if t.is_empty() {
            spans.push((at, at));
            continue;
        }
        // a word that ends a line in a hyphen may have lost it to the join
        let found = text[at..].find(t).map(|k| (at + k, at + k + t.len())).or_else(|| {
            let h = t.strip_suffix('-').filter(|h| !h.is_empty())?;
            text[at..].find(h).map(|k| (at + k, at + k + h.len()))
        });
        let Some((s, e)) = found else { return text.to_string() };
        spans.push((s, e));
        at = e;
    }
    let mut out = String::with_capacity(text.len() + 32);
    let mut pos = 0;
    let mut i = 0;
    while i < words.len() {
        let Some(uri) = &words[i].1 else {
            i += 1;
            continue;
        };
        // the run of words with this URI
        let mut j = i;
        while j + 1 < words.len() && words[j + 1].1.as_deref() == Some(&**uri) {
            j += 1;
        }
        let (s, e) = (spans[i].0, spans[j].1);
        if s < pos || e < s {
            return text.to_string();
        }
        out.push_str(&text[pos..s]);
        out.push('[');
        escape_link_text(&text[s..e], &mut out);
        out.push_str("](");
        out.push_str(uri);
        out.push(')');
        pos = e;
        i = j + 1;
    }
    out.push_str(&text[pos..]);
    out
}

/// A synthetic word for a field: `text` at `x0..x1`, in the size, baseline and colour of `like`.
fn field_word(text: &str, x0: f64, x1: f64, like: &Word) -> Word {
    Word {
        x0,
        y0: like.y0,
        x1: pmax(x1, x0 + 1.0),
        y1: like.y1,
        text: Rc::from(text),
        bold: false,
        italic: false,
        math_font: false,
        size: like.size,
        base: like.base,
        space: true,
        color: like.color.clone(),
        rot: 0,
        invisible: false,
        shown: None,
        glyphs: Default::default(),
        link: None,
    }
}

/// A word for a field with no line to join: sized from the field's box.
fn lone_word(text: &str, f: &FieldBox) -> Word {
    let size = (0.7 * (f.y1 - f.y0)).clamp(6.0, 14.0);
    let base = pmin(f.y1, f.y0 + 1.1 * size);
    let like = Word {
        x0: f.x0,
        y0: base - size,
        x1: f.x1,
        y1: base + 0.25 * size,
        text: Rc::from(""),
        bold: false,
        italic: false,
        math_font: false,
        size,
        base,
        space: true,
        color: Rc::from("#000000"),
        rot: 0,
        invisible: false,
        shown: None,
        glyphs: Default::default(),
        link: None,
    };
    field_word(text, f.x0, f.x1, &like)
}

/// Whether a line lies on the row of a field: its baseline within the field's box (a little
/// slack), upright.
fn on_row(l: &Line, f: &FieldBox) -> bool {
    let s = pmax(l.size(), 1.0);
    l.words.iter().all(|w| w.rot == 0) && l.base() >= f.y0 - 0.25 * s && l.base() <= f.y1 + 0.5 * s
}

/// Places the page's filled form fields in its lines (see the module docs). Returns how many
/// were placed.
pub(crate) fn place_fields(page: &mut Page) -> usize {
    if page.fields.is_empty() {
        return 0;
    }
    let mut fields = std::mem::take(&mut page.fields);
    fields.sort_by(|a, b| fcmp(a.y0, b.y0).then(fcmp(a.x0, b.x0)));
    let mut work = 0usize;
    // past the work cap the rest go after the page's lines, without a search
    let mut late: Vec<Word> = Vec::new();
    for f in &fields {
        work = work.saturating_add(page.lines.len());
        let room = work <= MAX_PAGE_WORK;
        let (text, placed) = match &f.value {
            FieldValue::Text(v) => (&**v, room && place_value(page, f, v)),
            FieldValue::Check(on) => {
                let mark = if *on { "[x]" } else { "[ ]" };
                (mark, room && place_check(page, f, mark))
            }
        };
        if placed {
            continue;
        }
        if room {
            push_lone(page, lone_word(text, f));
        } else {
            late.push(lone_word(text, f));
        }
    }
    let (block, flow) = page.lines.last().map_or((-1, -1), |l| (l.block, l.flow));
    page.lines.extend(late.into_iter().map(|w| Rc::new(Line::new(vec![w], block, flow))));
    let n = fields.len();
    page.fields = fields;
    n
}

/// A line of its own for `w`, before the first line that starts below it.
fn push_lone(page: &mut Page, w: Word) {
    let at = page.lines.iter().position(|l| l.y0 > w.y0).unwrap_or(page.lines.len());
    let (block, flow) = page.lines.get(at.saturating_sub(1)).map_or((-1, -1), |l| (l.block, l.flow));
    page.lines.insert(at, Rc::new(Line::new(vec![w], block, flow)));
}

/// A text value after its label: left of it on its row, else just above it.
fn place_value(page: &mut Page, f: &FieldBox, v: &str) -> bool {
    // the label on the row: the line with a word ending left of the field nearest to it
    let mut best: Option<(f64, usize, usize)> = None;
    for (li, l) in page.lines.iter().enumerate() {
        if !on_row(l, f) {
            continue;
        }
        let s = pmax(l.size(), 1.0);
        // words that end left of the field's start
        let k = l.words.iter().take_while(|w| w.x1 <= f.x0 + 0.5 * s).count();
        if k == 0 {
            continue;
        }
        let gap = f.x0 - l.words[k - 1].x1;
        if gap > 20.0 * s {
            continue;
        }
        if best.is_none_or(|(g, _, _)| gap < g) {
            best = Some((gap, li, k));
        }
    }
    if let Some((_, li, k)) = best {
        let l = page.lines[li].clone();
        let label = &l.words[k - 1];
        let x0 = pmax(f.x0, label.x1 + 1.0);
        let x1 = l.words.get(k).map_or(f.x1, |n| pmin(f.x1, n.x0 - 1.0));
        let mut ws = l.words.clone();
        ws[k - 1].space = true;
        ws.insert(k, field_word(v, x0, x1, label));
        page.lines[li] = Rc::new(Line::new_like(ws, &l));
        return true;
    }
    // a label above: the nearest line ending above the field, close to it, over it
    let mut above: Option<(f64, usize)> = None;
    for (li, l) in page.lines.iter().enumerate() {
        let s = pmax(l.size(), 1.0);
        let d = f.y0 - l.y1;
        if d < -0.5 * s || d > 2.5 * s || l.x0 >= f.x1 || l.x1 <= f.x0 || l.words.iter().any(|w| w.rot != 0) {
            continue;
        }
        if above.is_none_or(|(b, _)| d < b) {
            above = Some((d, li));
        }
    }
    let Some((_, li)) = above else { return false };
    let l = page.lines[li].clone();
    let Some(like) = l.words.first() else { return false };
    let size = like.size;
    // below the label, inside the field where it can be
    let base = pmax(l.base() + 1.2 * size, pmin(f.y1 - 0.2 * size, f.y0 + size));
    let mut w = field_word(v, f.x0 + 1.0, f.x1, like);
    w.base = base;
    w.y0 = base - size;
    w.y1 = base + 0.25 * size;
    page.lines.insert(li + 1, Rc::new(Line::new(vec![w], l.block, l.flow)));
    true
}

/// A check box or radio button at its place in its row.
fn place_check(page: &mut Page, f: &FieldBox, mark: &str) -> bool {
    // the line on the row nearest to the box (a label right of it, or text around it)
    let mut best: Option<(f64, usize)> = None;
    for (li, l) in page.lines.iter().enumerate() {
        if !on_row(l, f) {
            continue;
        }
        let s = pmax(l.size(), 1.0);
        let d = if l.x0 >= f.x1 {
            l.x0 - f.x1
        } else if l.x1 <= f.x0 {
            f.x0 - l.x1
        } else {
            0.0
        };
        if d > 3.0 * s {
            continue;
        }
        if best.is_none_or(|(b, _)| d < b) {
            best = Some((d, li));
        }
    }
    let Some((_, li)) = best else { return false };
    let l = page.lines[li].clone();
    let k = l.words.iter().take_while(|w| (w.x0 + w.x1) / 2.0 < (f.x0 + f.x1) / 2.0).count();
    let Some(like) = l.words.get(k.min(l.words.len().saturating_sub(1))) else { return false };
    let mut ws = l.words.clone();
    if k > 0 {
        ws[k - 1].space = true;
    }
    ws.insert(k, field_word(mark, f.x0, f.x1, like));
    page.lines[li] = Rc::new(Line::new_like(ws, &l));
    true
}

/// Whether a word is a check box mark this module wrote (`[x]` or `[ ]`; a PDF's own word
/// cannot hold a space).
pub(crate) fn check_mark(w: &Word) -> bool {
    &*w.text == "[x]" || &*w.text == "[ ]"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris() {
        assert_eq!(safe_uri("https://example.org/a b(c)").as_deref(), Some("https://example.org/a%20b%28c%29"));
        assert_eq!(safe_uri("  HTTP://x.org  ").as_deref(), Some("HTTP://x.org"));
        assert_eq!(safe_uri("mailto:a@b.org").as_deref(), Some("mailto:a@b.org"));
        assert_eq!(safe_uri("javascript:alert(1)"), None);
        assert_eq!(safe_uri("file:///etc/passwd"), None);
        assert_eq!(safe_uri("data:text/html,x"), None);
        assert_eq!(safe_uri("/relative"), None);
        assert_eq!(safe_uri("https:"), None);
        assert_eq!(
            safe_uri("https://x.org/\n)[evil](javascript:x"),
            Some("https://x.org/%0A%29%5Bevil%5D%28javascript:x".into())
        );
        assert_eq!(safe_uri(&format!("https://x.org/{}", "a".repeat(5000))), None);
    }

    #[test]
    fn link_runs() {
        let u: Option<Rc<str>> = Some(Rc::from("https://example.org"));
        let words = vec![
            (Rc::from("See"), u.clone()),
            (Rc::from("example.org"), u.clone()),
            (Rc::from("for"), None),
            (Rc::from("details"), None),
        ];
        assert_eq!(
            link_text("See example.org for details", &words),
            "[See example.org](https://example.org) for details"
        );
        // a word lost: unchanged
        assert_eq!(link_text("See for details", &words), "See for details");
        let words = vec![(Rc::from("a[1]"), u.clone())];
        assert_eq!(link_text("a[1]", &words), "[a\\[1\\]](https://example.org)");
        // a hyphen dropped at a line join
        let words = vec![(Rc::from("com-"), u.clone()), (Rc::from("puting"), u.clone())];
        assert_eq!(link_text("computing", &words), "[computing](https://example.org)");
    }
}
