# Conservative HTML ruled spans

HTML output can retain empty geometric rows and columns and emit rectangular
rowspan/colspan cells. GFM uses the text grid for body cells. Multi-level headers use the projection below.
The optional HTML representation reads original rules, including partial rules
discarded by legacy row/column inference; it never infers merges from empty text.

Only existing ruled-table candidates qualify. Closed outer borders are mandatory.
Each atomic edge must be absent or completely covered (0.5 point tolerance);
partially covered edges, nonrectangular connected cells, internal walls, and
explicitly truncated rule streams reject the candidate. Stroke thickness up to
one point is accepted. Shaded rectangles are not boundary evidence.
Limits: 2048 page rules, 64 rows/columns, 1024 atomic cells.
Text is assigned once by word midpoint, in baseline order; bidi line handling
and HTML escaping are retained. External detected headers currently use the
legacy HTML renderer, preserving header semantics but disabling spans.

The reproducible synthetic source is tables.rs::span_tests::fixture: coordinates
0,100,200,300 on both axes, upper-left 2x2 merged, five remaining unit cells.
Expected topology is six cells, including one rowspan=2 colspan=2. Tests also
reject broken/missing borders, an internal wall, truncated evidence and rule limits.

Limitations: candidate discovery still uses legacy full-width-rule grouping and
text plausibility; sparse tables may therefore be missed. A completely missing
internal edge is indistinguishable from an intentional merge when the remaining
topology is rectangular. Public conversion coverage and a generated real-PDF CLI regression now exercise
combined spans. Public tests also cover individual spans, empty cells, escaping,
RTL order, ambiguous/truncated evidence and external-header fallback. See
`../../docslurp-review/html-spans-20261030/README.md` for comparison evidence
and its settings/deployment limitations.

## Final conservative fallback and validation

Any boxed/shading rule on the page declines span rendering broadly, even outside
the candidate: discovery uses shading boundaries, so ignoring them could erase
rows. Multiple source text fragments in a cell also fall back to the established
grid assembler. External detected headers retain legacy header semantics. These
fallbacks preserve baseline output rather than promising spans for every table.
Color scanning is charged before luminance work; budget exhaustion is distinct
from unsupported geometry and follows the existing degradation path.

Final cf566e64f validation supersedes earlier quality claims: all 254 HTML and
GFM outputs equal baseline, zero HTML degradation; synthetic 33-page spans and
chunk transition pass. Integrity remains blocked by missing author/creation-time
provenance, not passed. See final-validation/README.md in the review evidence.

## Grouped labels over a continuous divider

With `ruled_header_spans`, a fully ruled table can have a coarser first row
even when the rule below it runs the full width. Before reading separate boxes,
check for a centered label over consecutive columns with the same vertical
boundaries in the leaf row and at least two body rows. This path expects one
baseline per band and alphabetic labels in both tiers. It declines truncated
rules, shifting body divisions, widely separated phrases and numeric-only
labels. Other table readers still run on declined candidates.

HTML keeps the two header rows in `thead`. GFM repeats the parent in each
covered column, e.g. `Bulk GPUs / Count` and `Bulk GPUs / Cost`. A heading
spanning rows in a partially ruled header contributes its text once. The
continuous-divider path leaves body row spans to the existing box and ruled
readers. It never copies body values into empty cells.

## Spans without a full grid

Four readings add spans where the page does not draw every cell. Each declines to the
earlier output when its evidence is incomplete.

- **Shaded cells.** A fill is not an edge, so shading no longer turns span output off for the
  page. Every row boundary that discovery found must still be a stroked division; a row that
  only shading separates declines.
- **Banded rows and page dividers.** Shaded cells set up to 0.6 of the body size apart are one
  band, so a table shaded cell by cell stays one table. A rule at least 1.4 times wider than
  every other rule of its group (a divider across a two-column page) is not the table's edge.
- **Boxed header over a ruled body** (`ruled_body_spans`, HTML). When a header is a closed
  grid and the body below it has rules only under its rows, the header's columns continue
  down the body and each rule is a row. A body cell runs over the rows where no rule crosses
  its column, as `rowspan`. The header rows are written in `thead`. The body needs at least
  half-width rules, no vertical rule of its own and all text inside the table.
- **Header labels over labelled columns.** In a table read from its gutters
  (`gutter_header_spans`), a label spans the columns it is the nearest label of in its row,
  that have labels of their own below and none in its row, once it is centred over them. In
  HTML (`even_header_spans`), the rows above the first row of values are also read from the
  grid text: labels that divide the labelled columns evenly span their shares (`Bulk GPUs | Leather jackets`
  over `Count | Cost | Count | Cost`), a lone label over value columns spans them all, and a unit
  note cut by the gutters (`(In | thousands)`) becomes one cell. A column holding only
  currency signs is folded into the amounts after it first.

Limits: at most 64 columns and five header rows. Uneven groups without rules, a lone label
over a table whose first column is also labelled, and headers whose labels sit in one column's
own extent are left as they were.

## Statements of amounts and tables cut in pieces

Financial statements print a column of labels beside columns of amounts set flush right, with
uneven row gaps, striped fills, wrapped labels and currency signs set apart. The gutter and rule
readers cut such a table at every wider gap. These readings put it back together. Each has a
parameter, on by default, and each declines to the earlier output when its evidence is short.

- **Statement reader** (`amount_tables`). The right edges that amounts share on two rows or
  more are the columns; each line ending in amounts is a row. A label line with no amounts
  joins the row under it when that row's label goes on from it in lower case, and is a section
  row otherwise. Header lines above are read upward: each label takes the columns it is nearest
  and centred over, a rule under one label gives its columns outright, and a lone unruled label wider
  than a column pitch spans them all. The reader needs two columns, two full rows, worded
  labels and evidence of a statement (a label standing alone among the rows, or a currency
  sign). It declines beside other text on the same lines, for digits grouped by spaces, for
  labels set in several columns and inside a grid of dark vertical rules. At most 40 columns.
- **Table pieces** (`table_fragments`). A table right under another with the same columns,
  whose first row is data, is the same table. Up to three short body-size lines in the first
  column between them become section rows. A heading in larger type, a link, or a line running
  past the first column keeps the tables apart.
- **Mark columns of drawn grids** (`sign_tracks`). A currency sign, `%` or `)` drawn in a cell
  of its own goes into the amount beside it. A sign beside words stays a cell, and a drawn
  column without marks keeps its place.
- **HTML clean-up of text-read grids** (`even_header_spans`). Signs and closing marks the
  gutters cut off join their amounts (`$6,188`, `21.0%`), amounts set apart inside a cell
  close up (`$ 43,006` to `$43,006`), two nearby amount columns under one label become one
  when no row fills both and a closing bracket or percent sign suggests a shifted edge.
  A label wrapped above its amounts joins its row, and header labels
  stacked on several lines (`December 31,` over `2025`) become one header row.

The shape of a table is always decided on its plain cells. Superscript and subscript markup
is applied to the cells shown afterwards, so turning script formatting on cannot move a
header, a row or a column. A header row is never folded into the row under it.
