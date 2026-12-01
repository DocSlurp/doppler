//! End-of-line hyphenation in prose, decided with evidence from the document itself.
//!
//! A prose line that ends in a letter and a hyphen (`com-`), followed by a line or paragraph
//! that starts with a lowercase letter (`puting`), is one word broken by the layout. It is
//! joined:
//!
//! - with the hyphen kept (`dependent-care`) when the hyphenated form appears as a word
//!   elsewhere within the furniture window (the whole document without one): the document's
//!   own spelling, no dictionary;
//! - with the hyphen and a space kept (`public- and private-sector`, `Ein- und Ausgang`) when
//!   the next word is a conjunction followed by a hyphenated or capitalised word: a suspended
//!   hyphen, not a break;
//! - else without the hyphen (`computing`).
//!
//! Two prose paragraphs of one page that follow each other in reading order are one when the
//! first ends that way and the second starts in lowercase (the layout broke a paragraph at the
//! hyphen: a list item's wrapped line, a column break that left no other evidence). Table cells
//! keep their own joining (unchanged), and no text is joined across a table, a picture or a
//! page.
//!
//! The evidence is per page: the hyphenated words of a page (at most [`MAX_PAGE_WORDS`], each
//! at most [`MAX_WORD_CHARS`] characters), counted over the pages in the window like running
//! headers.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::model::Page;
use crate::pyc;

/// Hyphenated words kept per page as evidence.
pub const MAX_PAGE_WORDS: usize = 4096;
/// The longest hyphenated word kept as evidence, in characters.
pub const MAX_WORD_CHARS: usize = 64;

/// Hyphenated words of the pages in the window, with how many pages have each.
pub type Evidence = Rc<RefCell<HashMap<String, usize>>>;

/// Words after which a line-end hyphen is a suspended one (`public- and private-sector`).
const CONJUNCTIONS: [&str; 11] = ["and", "or", "nor", "und", "oder", "bzw", "sowie", "et", "ou", "y", "o"];

fn trim_punct(t: &str) -> &str {
    t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-').trim_end_matches('-')
}

/// A word with a hyphen between two letters (`dependent-care`), lowercased, without the
/// punctuation around it.
fn key(word: &str) -> Option<String> {
    let t = word.trim_matches(|c: char| !c.is_alphanumeric());
    if t.is_empty() || t.chars().count() > MAX_WORD_CHARS {
        return None;
    }
    let cs: Vec<char> = t.chars().collect();
    let inner = cs.windows(3).any(|w| w[0].is_alphabetic() && w[1] == '-' && w[2].is_alphabetic());
    inner.then(|| pyc::py_lower(t).into_owned())
}

/// The hyphenated words of a page.
pub(crate) fn page_words(page: &Page) -> HashSet<String> {
    let mut out = HashSet::new();
    for w in page.lines.iter().flat_map(|l| l.words.iter()) {
        if !w.text.contains('-') {
            continue;
        }
        for part in w.text.split_whitespace() {
            if let Some(k) = key(part) {
                out.insert(k);
                if out.len() >= MAX_PAGE_WORDS {
                    return out;
                }
            }
        }
    }
    out
}

pub(crate) fn add(ev: &Evidence, words: &HashSet<String>) {
    let mut m = ev.borrow_mut();
    for k in words {
        *m.entry(k.clone()).or_default() += 1;
    }
}

pub(crate) fn remove(ev: &Evidence, words: &HashSet<String>) {
    let mut m = ev.borrow_mut();
    for k in words {
        if let Some(n) = m.get_mut(k) {
            *n -= 1;
            if *n == 0 {
                m.remove(k);
            }
        }
    }
}

/// How `text` (ending in a letter and a hyphen) goes on with `next` (starting in lowercase).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Join {
    /// drop the hyphen: one word
    Word,
    /// keep the hyphen, no space: a hyphenated word
    Hyphen,
    /// keep the hyphen and a space: a suspended hyphen
    Suspended,
}

/// The last word of `text` (after its last whitespace), when it is at most [`MAX_WORD_CHARS`]
/// characters: found from the end, so a paragraph of many glued fragments costs the same.
fn last_word(text: &str) -> Option<&str> {
    let mut start = text.len();
    for (n, (i, c)) in text.char_indices().rev().enumerate() {
        if c.is_whitespace() {
            break;
        }
        if n >= MAX_WORD_CHARS {
            return None;
        }
        start = i;
    }
    Some(&text[start..])
}

pub(crate) fn decide(text: &str, next: &str, ev: Option<&Evidence>) -> Join {
    let mut words = next.split_whitespace();
    let first = words.next().unwrap_or("");
    let word = trim_punct(first);
    // a conjunction, then a word that is hyphenated itself or a capitalised noun: "public- and
    // private-sector", "Ein- und Ausgang" (a word that ends in a conjunction's letters, "col-"
    // "or", goes on in lowercase)
    if CONJUNCTIONS.contains(&&*pyc::py_lower(word)) && first.len() == word.len() {
        let after = words.next().unwrap_or("");
        let hyphenated = key(after).is_some();
        let noun = after.chars().find(|c| c.is_alphanumeric()).is_some_and(|c| c.is_uppercase());
        if hyphenated || noun {
            return Join::Suspended;
        }
    }
    let Some(ev) = ev else { return Join::Word };
    let Some(head) = last_word(text) else { return Join::Word };
    let head = head.trim_start_matches(|c: char| !c.is_alphanumeric());
    if head.is_empty() || word.is_empty() {
        return Join::Word;
    }
    let candidate = pyc::py_lower(&format!("{head}{word}")).into_owned();
    if ev.borrow().contains_key(&candidate) { Join::Hyphen } else { Join::Word }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key("(dependent-care,").as_deref(), Some("dependent-care"));
        assert_eq!(key("State-of-the-Art").as_deref(), Some("state-of-the-art"));
        assert_eq!(key("com-"), None);
        assert_eq!(key("1-2"), None);
        assert_eq!(key("-x"), None);
    }

    #[test]
    fn decisions() {
        let ev: Evidence = Rc::new(RefCell::new(HashMap::new()));
        ev.borrow_mut().insert("dependent-care".into(), 1);
        assert_eq!(decide("a dependent-", "care program.", Some(&ev)), Join::Hyphen);
        assert_eq!(decide("of com-", "puting", Some(&ev)), Join::Word);
        assert_eq!(decide("public-", "and private-sector", Some(&ev)), Join::Suspended);
        assert_eq!(decide("Medien-", "oder Kanäle", None), Join::Suspended);
        // a word that ends in a conjunction's letters
        assert_eq!(decide("the col-", "or of", Some(&ev)), Join::Word);
        assert_eq!(decide("le mark-", "et share", Some(&ev)), Join::Word);
        // a very long glued token: no evidence lookup, no quadratic scan
        let long = "ab".repeat(5000) + "-";
        assert_eq!(decide(&long, "cd", Some(&ev)), Join::Word);
        assert_eq!(decide("a (dependent-", "care) program", Some(&ev)), Join::Hyphen);
        assert_eq!(decide("of com-", "puting", None), Join::Word);
    }
}
