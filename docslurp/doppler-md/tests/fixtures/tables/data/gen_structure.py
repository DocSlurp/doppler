# Table-structure fixtures (made-up content): a ruled grid with a two-level header whose
# vertical rules are drawn row by row, a booktabs header block over a borderless body, a
# booktabs table whose two cost columns the gutters fuse (values in scientific notation, one
# centred across both, citations after names), and a page of two narrow columns of
# hyphen-broken prose. Courier, so every string's width is 0.6 font sizes a character.
#   python3 gen_structure.py OUTDIR
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pdfg import PDFG

H = 792.0


def esc(s):
    return s.replace('\\', '\\\\').replace('(', '\\(').replace(')', '\\)')


class Page:
    def __init__(self):
        self.ops = []

    def text(self, x, top, s, size=10, font='F1', right=None, centre=None):
        w = 0.6 * size * len(s)
        if right is not None:
            x = right - w
        if centre is not None:
            x = centre - w / 2
        # top: the y-down top of the text line; baseline 0.8 sizes below it
        self.ops.append('BT /%s %g Tf %.2f %.2f Td (%s) Tj ET' % (font, size, x, H - top - 0.8 * size, esc(s)))

    def hrule(self, x0, x1, y, w=0.5):
        self.ops.append('%.2f %.2f %.2f %.2f re f' % (x0, H - y - w / 2, x1 - x0, w))

    def vrule(self, x, y0, y1, w=0.5):
        self.ops.append('%.2f %.2f %.2f %.2f re f' % (x - w / 2, H - y1, w, y1 - y0))

    def write(self, path):
        p = PDFG()
        cat = p.reserve()
        pages = p.reserve()
        f1 = p.add('<</Type/Font/Subtype/Type1/BaseFont/Courier/Encoding/WinAnsiEncoding>>')
        f2 = p.add('<</Type/Font/Subtype/Type1/BaseFont/Courier-Bold/Encoding/WinAnsiEncoding>>')
        content = p.stream('\n'.join(self.ops))
        page = p.add('<</Type/Page/Parent %d 0 R/MediaBox[0 0 612 792]/Contents %d 0 R/Resources<</Font<</F1 %d 0 R/F2 %d 0 R>>>>>>' % (pages, content, f1, f2))
        p.set(pages, '<</Type/Pages/Kids[%d 0 R]/Count 1>>' % page)
        p.set(cat, '<</Type/Catalog/Pages %d 0 R>>' % pages)
        p.write(path, cat)


def spanhead(path):
    """A ruled grid: `No.`, `Region` and `Year` span both header rows, `Visitors` and
    `Overnight stays` span two columns each over `Count | Rate`. Every vertical rule is drawn
    row by row (one segment a row), as some report generators do."""
    pg = Page()
    edges = [72, 112, 212, 272, 352, 412, 492, 552]
    top, mid, head = 100, 116, 132
    rows = [('1.', 'North', '2019', '12650', '25.4', '38820', '7.8'),
            ('2.', 'South', '2020', '12030', '24.7', '40610', '8.0'),
            ('3.', 'East', '2021', '13075', '25.0', '43630', '8.4'),
            ('4.', 'West', '2022', '13972', '26.2', '48420', '9.1'),
            ('5.', 'Central', '2023', '10560', '19.2', '43670', '7.9'),
            ('6.', 'Coast', '2024', '10618', '18.8', '43600', '7.7')]
    pitch = 16
    pg.text(72, 80, 'Visitors and Overnight Stays by Region', font='F2')
    for y in [top] + [head + pitch * i for i in range(len(rows) + 1)]:
        pg.hrule(edges[0], edges[-1], y)
    pg.hrule(edges[3], edges[7], mid)  # under the spanning cells only
    # the header's verticals: none inside the spanning cells in the upper band
    for x in edges:
        if x not in (edges[4], edges[6]):
            pg.vrule(x, top, mid)
        pg.vrule(x, mid, head)
    for i in range(len(rows)):
        for x in edges:
            pg.vrule(x, head + pitch * i, head + pitch * (i + 1))
    c = lambda k: (edges[k] + edges[k + 1]) / 2
    pg.text(0, 103, 'No.', font='F2', centre=c(0))
    pg.text(0, 110, 'Region', font='F2', centre=c(1))
    pg.text(0, 110, 'Year', font='F2', centre=c(2))
    pg.text(0, 103, 'Visitors', font='F2', centre=(edges[3] + edges[5]) / 2)
    pg.text(0, 103, 'Overnight stays', font='F2', centre=(edges[5] + edges[7]) / 2)
    for k, h in ((3, 'Count'), (4, 'Rate'), (5, 'Count'), (6, 'Rate')):
        pg.text(0, 119, h, font='F2', centre=c(k))
    for i, r in enumerate(rows):
        y = head + pitch * i + 3
        for k, v in enumerate(r):
            if k < 3:
                pg.text(0, y, v, centre=c(k))
            else:
                pg.text(0, y, v, right=edges[k + 1] - 8)
    pg.write(path)


def bookhead(path):
    """A booktabs header block (stacked header lines, then a row of column numbers between two
    rules) over a borderless body of state rows: the body is read from its gutters as a table of
    its own, the header from the rules."""
    pg = Page()
    x0, x1 = 72, 540
    cols = [(72, 'left'), (250, 'right'), (330, 'right'), (410, 'right'), (490, 'right'), (540, 'right')]
    head = [('States', '', ''), ('Total', 'Internal', 'Debt'), ('Market', 'Loans', ''),
            ('Loans', 'from', 'Banks'), ('Loans', 'from', 'Insurers'), ('Other', 'Loans', '')]
    nums = ['1', '2', '3', '4', '5', '6']
    body = [('Alder', '48.11', '40.45', '3.26', '4.40', '0.25'), ('Birch', '1.23', '1.10', '0.13', '0.00', '0.00'),
            ('Cedar', '12.69', '10.02', '2.41', '0.26', '0.24'), ('Dune', '40.75', '41.54', '1.42', '0.19', '0.20'),
            ('Elm', '1.40', '1.02', '0.38', '0.31', '0.07'), ('Fir', '19.75', '17.10', '2.64', '1.17', '0.44'),
            ('Gale', '11.53', '9.67', '1.80', '0.55', '0.49'), ('Holt', '8.02', '2.94', '4.55', '0.53', '0.25')]
    pg.text(x0, 80, 'Outstanding Liabilities by State', font='F2')

    def put(top, k, s, font='F1'):
        x, how = cols[k]
        if how == 'left':
            pg.text(x, top, s, font=font)
        else:
            pg.text(0, top, s, font=font, right=x)

    pg.hrule(x0, x1, 100)
    for line in range(3):
        for k, h in enumerate(head):
            if h[line]:
                put(104 + 11 * line, k, h[line], font='F2')
    pg.hrule(x0, x1, 140)
    for k, n in enumerate(nums):
        put(144, k, n)
    pg.hrule(x0, x1, 158)
    for i, r in enumerate(body):
        for k, v in enumerate(r):
            put(166 + 14 * i, k, v)
    pg.write(path)


def scicols(path):
    """A booktabs table: `Test score` spans `A | B`, `Training cost (ops)` spans `A | B` (each with a
    \\cmidrule under it). Costs are written 2.3·10 with a raised exponent; the last two rows
    have one cost centred across both cost columns. Names end with citations."""
    pg = Page()
    x0, x1 = 72, 540
    # mantissas of different widths, so the words of the values do not line up across rows
    rows = [('Alpha net [18]', '23.75', '', '', ''), ('Beta + Gamma [39]', '', '39.2', '', '1.05'),
            ('Delta model [38]', '24.6', '39.92', '2.3', '14.2'), ('Echo stack [9]', '25.16', '40.46', '9.65', '1.5'),
            ('Foxtrot [32]', '26.03', '40.56', '20.1', '1.25'), ('Beta + Gamma Ensemble [39]', '', '40.4', '', '8.0'),
            ('Delta Ensemble [38]', '26.30', '41.16', '1.8', '11.4'), ('Echo Ensemble [9]', '26.36', '41.29', '7.75', '1.2'),
            ('Ours (base)', '27.3', '38.1', 'mid:3.3', ''), ('Ours (big)', '28.4', '41.8', 'mid:23.6', '')]
    exps = {'2.3': '19', '9.65': '18', '20.1': '19', '1.8': '20', '7.75': '19', '14.2': '20', '1.5': '20', '1.25': '20',
            '1.05': '20', '8.0': '20', '11.4': '21', '1.2': '21', '3.3': '18', '23.6': '19'}
    score_r = [300, 360]
    cost_r = [460, 530]
    pg.text(x0, 80, 'Table 2: Scores and training cost of the models', font='F1')
    pg.hrule(x0, x1, 100)
    pg.text(0, 104, 'Test score', centre=(270 + 360) / 2)
    pg.text(0, 104, 'Training cost (ops)', centre=(404 + 530) / 2)
    pg.hrule(262, 364, 116, w=0.3)
    pg.hrule(400, 534, 116, w=0.3)
    pg.text(x0, 112, 'Model')
    pg.text(0, 120, 'A', right=score_r[0])
    pg.text(0, 120, 'B', right=score_r[1])
    pg.text(0, 120, 'A', right=cost_r[0])
    pg.text(0, 120, 'B', right=cost_r[1])
    pg.hrule(x0, x1, 132)

    def sci(top, v, right=None, centre=None):
        e = exps[v]
        s = v + '\xb710'
        w = 6 * len(s) + 4.2 * len(e)
        x = right - w if right is not None else centre - w / 2
        # the exponent raised in the same text object, as TeX sets it
        pg.ops.append('BT /F1 10 Tf %.2f %.2f Td (%s) Tj /F1 7 Tf 3.5 Ts (%s) Tj 0 Ts ET' % (x, H - top - 8, esc(s), e))

    for i, r in enumerate(rows):
        y = 137 + 14 * i
        pg.text(x0, y, r[0])
        for k, v in enumerate(r[1:3]):
            if v:
                pg.text(0, y, v, right=score_r[k])
        if r[3].startswith('mid:'):
            sci(y, r[3][4:], centre=(cost_r[0] + cost_r[1] - 40) / 2)
        else:
            for k, v in enumerate(r[3:5]):
                if v:
                    sci(y, v, right=cost_r[k])
    pg.hrule(x0, x1, 137 + 14 * len(rows) + 2)
    pg.write(path)


def newspaper(path):
    """Two narrow columns of running text with hyphenated line ends and a gutter of 1.1 font
    sizes, each row written as one string: pdftotext reads each pair of lines across the gutter
    as one line."""
    left = ['Today you are reading the last print', 'edition of the morning paper. With', 'it ends a long chapter of local', 'press history. For twenty-six years',
            'this paper has given you something', 'to talk about on the way to work.', 'Even though many readers have long', 'used our app and website on the go,',
            'more than a million people still', 'reach into the blue box every morn-', 'ing. Thank you for your loyalty and', 'for every letter you sent us over',
            'the years. Our thanks also go to the', 'advertisers who made the paper pos-', 'sible from its very first edition.']
    right = ['and distribution of our free paper', 'has become too expensive to carry', 'on. That is why we are now putting', 'everything into our digital offer,',
             'which is visited more than four mil-', 'lion times a day across the coun-', 'try, most often through the app. It', 'makes the paper by far the strong-',
             'est digital news brand in every re-', 'gion. At the start of this success', 'story stood our unique newspaper.', 'In this edition we look back at the',
             'media revolution it started once', 'more. Enjoy the look into the past,', 'and see you soon on the app.']
    pg = Page()
    pg.text(72, 70, 'From today: digital only', size=16, font='F2')
    # each row of the page is one text string across both columns, the gap a kern (as some
    # layout programs write a page): one line to pdftotext, split only by the wide gap
    for i, (a, b) in enumerate(zip(left, right)):
        y = 100 + 12 * i
        gap = (72 + 216 + 11) - (72 + 6 * len(a))
        pg.ops.append('BT /F1 10 Tf 72 %.2f Td [(%s) %d (%s)] TJ ET' % (H - y - 8, esc(a), -round(gap * 100), esc(b)))
    pg.write(path)


if __name__ == '__main__':
    out = sys.argv[1] if len(sys.argv) > 1 else '.'
    spanhead(os.path.join(out, 'spanhead.pdf'))
    bookhead(os.path.join(out, 'bookhead.pdf'))
    scicols(os.path.join(out, 'scicols.pdf'))
    newspaper(os.path.join(out, 'newspaper.pdf'))
