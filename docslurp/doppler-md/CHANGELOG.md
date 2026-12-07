# Changelog

## 0.1.6

- The superscript and subscript pass (`scripts`) is off by default: with it on, Doppler still moves the reading order
  of some lines on science pages. Pass `--params '{"scripts":true}'` to turn it on. It will be on by default again only once
  [#107](https://github.com/DocSlurp/doppler/issues/107) is fixed.

## 0.1.5

- Tall bracket and brace pieces are never superscripts, subscripts or their bases; stacked superscripts and subscripts
  attach to one base; the space after a script that a word follows is kept.
- The prose column guard requires a real column width.
- `pdftomarkdown --furniture-out FILE` writes the lines removed as running headers, footers and repeated watermarks.
