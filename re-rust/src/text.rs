//! A page's text: characters into lines, the text out, search, selection, blocks for the Markdown export, and what a
//! font's ToUnicode table says.
use std::collections::HashMap;

use crate::lex::{next_val, Val};

/// One character as drawn: `x0,y0` is its origin on the baseline and `x1,y1` the origin of whatever follows it, in the
/// space the page was run in (y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ch {
    pub u: u32,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub size: f32,
    pub font: u32,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub chars: Vec<Ch>,
    /// How many characters had been drawn on the page before this line's first.
    pub start: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Something drawn that is not text: where in the order of drawing, and where on the page.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub at: u64,
    pub rect: Rect,
}

/// A run of lines that belong together, or (`art`) a drawing.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub art: bool,
    pub first: u64,
    pub count: u64,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
}

#[derive(Clone, Debug)]
pub struct TextPage {
    pub lines: Vec<Line>,
    /// By `Ch.font`.
    pub styles: Vec<Style>,
    pub names: Vec<String>,
    pub marks: Vec<Mark>,
    pub w: f32,
    pub h: f32,
}

pub const NO_RECT: Rect = Rect {
    x0: 1.0e30,
    y0: 1.0e30,
    x1: -1.0e30,
    y1: -1.0e30,
};

const ZERO_RECT: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 0.0,
    y1: 0.0,
};

/// The larger of two: the first when they are equal, the other when one is not a number.
fn max(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() || b <= a {
        a
    } else {
        b
    }
}

/// The smaller of two: the first when they are equal, the other when one is not a number.
fn min(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        b
    } else if b.is_nan() || b >= a {
        a
    } else {
        b
    }
}

/// `r` grown to hold `b`.
fn cover(r: Rect, b: Rect) -> Rect {
    Rect {
        x0: min(r.x0, b.x0),
        y0: min(r.y0, b.y0),
        x1: max(r.x1, b.x1),
        y1: max(r.y1, b.y1),
    }
}

pub fn push_utf8(out: &mut Vec<u8>, cp: u32) {
    if cp < 0x80 {
        out.push(cp as u8);
    } else if cp < 0x800 {
        out.push((0xc0 | (cp >> 6)) as u8);
        out.push((0x80 | (cp & 63)) as u8);
    } else if cp < 0x10000 {
        out.push((0xe0 | (cp >> 12)) as u8);
        out.push((0x80 | ((cp >> 6) & 63)) as u8);
        out.push((0x80 | (cp & 63)) as u8);
    } else {
        out.push((0xf0 | ((cp >> 18) & 7)) as u8);
        out.push((0x80 | ((cp >> 12) & 63)) as u8);
        out.push((0x80 | ((cp >> 6) & 63)) as u8);
        out.push((0x80 | (cp & 63)) as u8);
    }
}

/// The bytes as text; "" when a code point among them was not one.
fn utf8_text(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap_or_default()
}

/// UTF-16BE bytes as code points.
pub fn utf16_points(b: &[u8]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        let u = b[i] as u32 * 256 + b[i + 1] as u32;
        i += 2;
        if (0xd800..0xdc00).contains(&u) && i + 1 < b.len() {
            let lo = b[i] as u32 * 256 + b[i + 1] as u32;
            if (0xdc00..0xe000).contains(&lo) {
                i += 2;
                out.push(0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00));
                continue;
            }
        }
        out.push(u);
    }
    out
}

fn code_of(b: &[u8]) -> u32 {
    let mut v: u32 = 0;
    for &x in b {
        v = (v << 8) | x as u32;
    }
    v
}

/// The code-to-text table of a ToUnicode CMap.
pub fn parse_to_unicode(d: &[u8]) -> HashMap<u32, Vec<u32>> {
    let mut out: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut at = 0;
    let mut mode: u8 = 0;
    let mut pending: Vec<Val> = Vec::new();
    loop {
        let v = next_val(d, &mut at);
        if v == Val::End {
            break;
        }
        if let Val::Op(name) = v {
            match name {
                "beginbfchar" => mode = 1,
                "beginbfrange" => mode = 2,
                "endbfchar" | "endbfrange" => mode = 0,
                _ => {}
            }
            pending.clear();
            continue;
        }
        if mode == 0 {
            continue;
        }
        pending.push(v);
        if mode == 1 && pending.len() == 2 {
            if let (Val::Str(src), Val::Str(dst)) = (&pending[0], &pending[1]) {
                out.insert(code_of(src), utf16_points(dst));
            }
            pending.clear();
        } else if mode == 2 && pending.len() == 3 {
            if let (Val::Str(lo), Val::Str(hi)) = (&pending[0], &pending[1]) {
                let a = code_of(lo);
                let b = code_of(hi);
                if b >= a && b - a < 65536 {
                    match &pending[2] {
                        Val::Str(dst) => {
                            let base = utf16_points(dst);
                            for k in 0..=(b - a) {
                                let mut t = base.clone();
                                if let Some(last) = t.last_mut() {
                                    *last += k;
                                }
                                out.insert(a + k, t);
                            }
                        }
                        Val::Arr(items) => {
                            for k in 0..=(b - a) {
                                if let Some(Val::Str(dst)) = items.get(k as usize) {
                                    out.insert(a + k, utf16_points(dst));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            pending.clear();
        }
    }
    out
}

/// Appends what code point `u` reads as: ligatures come apart, as in mupdf.
pub fn push_expanded(out: &mut Vec<u32>, u: u32) {
    match u {
        0xfb00 => out.extend_from_slice(&[102, 102]),
        0xfb01 => out.extend_from_slice(&[102, 105]),
        0xfb02 => out.extend_from_slice(&[102, 108]),
        0xfb03 => out.extend_from_slice(&[102, 102, 105]),
        0xfb04 => out.extend_from_slice(&[102, 102, 108]),
        0xa0 => out.push(32),
        _ => out.push(u),
    }
}

fn is_space(u: u32) -> bool {
    u == 32 || u == 9 || u == 0xa0
}

/// Groups characters, in the order they were drawn, into lines; a gap wide enough to be a word space becomes one.
pub fn build_lines(glyphs: &[Ch]) -> TextPage {
    let mut lines: Vec<Line> = Vec::new();
    let mut cur: Vec<Ch> = Vec::new();
    let mut start: u64 = 0;
    for (seen, &g) in glyphs.iter().enumerate() {
        if let Some(&prev) = cur.last() {
            let dx = prev.x1 - prev.x0;
            let dy = prev.y1 - prev.y0;
            let len = (dx * dx + dy * dy).sqrt();
            let ux = if len > 0.0 { dx / len } else { 1.0 };
            let uy = if len > 0.0 { dy / len } else { 0.0 };
            let ox = g.x0 - prev.x1;
            let oy = g.y0 - prev.y1;
            let along = ox * ux + oy * uy;
            let off = (-ox * uy + oy * ux).abs();
            let size = max(g.size, 0.01);
            let same = off < max(prev.size, 0.01) * 0.8 && along > -size * 0.8 && along < size * 0.8;
            if same {
                if along > size * 0.15 && !is_space(prev.u) && !is_space(g.u) {
                    cur.push(Ch {
                        u: 32,
                        x0: prev.x1,
                        y0: prev.y1,
                        x1: g.x0,
                        y1: g.y0,
                        size: prev.size,
                        font: prev.font,
                    });
                }
            } else {
                lines.push(Line {
                    chars: std::mem::take(&mut cur),
                    start,
                });
                start = seen as u64;
            }
        }
        cur.push(g);
    }
    if !cur.is_empty() {
        lines.push(Line { chars: cur, start });
    }
    TextPage { lines, ..TextPage::empty() }
}

fn line_top(l: &Line) -> f32 {
    let mut y: f32 = 1.0e30;
    for c in &l.chars {
        y = min(y, c.y0 - c.size * 0.8);
    }
    y
}

fn fold(u: u32) -> u32 {
    if (65..=90).contains(&u) {
        return u + 32;
    }
    if (0xc0..=0xde).contains(&u) && u != 0xd7 {
        return u + 32;
    }
    if (0x410..=0x42f).contains(&u) {
        return u + 32;
    }
    if (0x400..=0x40f).contains(&u) {
        return u + 80;
    }
    if (0x391..=0x3a9).contains(&u) && u != 0x3a2 {
        return u + 32;
    }
    if is_space(u) {
        return 32;
    }
    u
}

pub fn is_hyphen(u: u32) -> bool {
    u == 45 || u == 0xad || u == 0x2010 || u == 0x2011
}

fn box_of(c: Ch) -> Rect {
    Rect {
        x0: min(c.x0, c.x1),
        y0: c.y0 - c.size * 0.8,
        x1: max(c.x0, c.x1),
        y1: c.y0 + c.size * 0.2,
    }
}

pub fn join(a: Rect, b: Rect) -> Rect {
    if a.x1 < a.x0 {
        return b;
    }
    if b.x1 < b.x0 {
        return a;
    }
    cover(a, b)
}

impl Line {
    pub fn rect(&self) -> Rect {
        let mut r = NO_RECT;
        for &c in &self.chars {
            if !is_space(c.u) {
                r = join(r, box_of(c));
            }
        }
        r
    }
}

impl TextPage {
    pub fn empty() -> TextPage {
        TextPage {
            lines: Vec::new(),
            styles: Vec::new(),
            names: Vec::new(),
            marks: Vec::new(),
            w: 0.0,
            h: 0.0,
        }
    }

    pub fn text(&self) -> String {
        let mut out: Vec<u8> = Vec::new();
        let mut last: f32 = -1.0e30;
        let mut last_size: f32 = 0.0;
        for l in &self.lines {
            if l.chars.iter().all(|c| is_space(c.u)) {
                continue;
            }
            let top = line_top(l);
            if last > -1.0e29 && (top - last).abs() > max(last_size, l.chars[0].size) * 1.9 {
                out.push(10);
            }
            let mut n = l.chars.len();
            while n > 0 && is_space(l.chars[n - 1].u) {
                n -= 1;
            }
            let mut from = 0;
            while from < n && is_space(l.chars[from].u) {
                from += 1;
            }
            for c in &l.chars[from..n] {
                push_utf8(&mut out, c.u);
            }
            out.push(10);
            last = top;
            last_size = l.chars[0].size;
        }
        utf8_text(out)
    }

    /// Every place `needle` occurs, case-insensitively and across line breaks (a hyphen at a line's end may be dropped);
    /// each hit is one rectangle per line it touches, and hits are separated by an empty rectangle.
    pub fn search(&self, needle: &str) -> Vec<Rect> {
        let mut want: Vec<u32> = Vec::new();
        for c in needle.chars() {
            let f = fold(c as u32);
            if f == 32 && want.last().is_none_or(|&w| w == 32) {
                continue;
            }
            want.push(f);
        }
        while want.last() == Some(&32) {
            want.pop();
        }
        let mut out: Vec<Rect> = Vec::new();
        if want.is_empty() {
            return out;
        }
        let mut flat: Vec<u32> = Vec::new();
        let mut boxes: Vec<Rect> = Vec::new();
        let mut rows: Vec<u32> = Vec::new();
        let mut soft: Vec<bool> = Vec::new();
        for (li, l) in self.lines.iter().enumerate() {
            let mut n = l.chars.len();
            while n > 0 && is_space(l.chars[n - 1].u) {
                n -= 1;
            }
            for (k, &c) in l.chars[..n].iter().enumerate() {
                let f = fold(c.u);
                if f == 32 && flat.last().is_none_or(|&w| w == 32) {
                    continue;
                }
                flat.push(f);
                boxes.push(box_of(c));
                rows.push(li as u32);
                soft.push(k + 1 == n && is_hyphen(c.u) && n > 1);
            }
            if n > 0 && flat.last().is_some_and(|&w| w != 32) && soft.last() == Some(&false) {
                flat.push(32);
                boxes.push(ZERO_RECT);
                rows.push(li as u32);
                soft.push(false);
            }
        }
        let mut i = 0;
        while i < flat.len() {
            let mut j = i;
            let mut k = 0;
            while k < want.len() && j < flat.len() {
                if soft[j] && flat[j] != want[k] {
                    j += 1;
                    continue;
                }
                if flat[j] != want[k] {
                    break;
                }
                j += 1;
                k += 1;
            }
            if k == want.len() {
                let mut row = rows[i];
                let mut r = NO_RECT;
                for m in i..j {
                    let b = boxes[m];
                    if b.x1 <= b.x0 && b.y1 <= b.y0 {
                        continue;
                    }
                    if rows[m] != row && r.x1 > r.x0 {
                        out.push(r);
                        r = NO_RECT;
                    }
                    row = rows[m];
                    r = cover(r, b);
                }
                if r.x1 > r.x0 {
                    out.push(r);
                }
                out.push(ZERO_RECT);
                i = j;
            } else {
                i += 1;
            }
        }
        out
    }

    /// The box around everything that is not a space; empty when the page has no text.
    pub fn bounds(&self) -> Rect {
        let mut r = NO_RECT;
        for l in &self.lines {
            for &c in &l.chars {
                if is_space(c.u) {
                    continue;
                }
                r = cover(r, box_of(c));
            }
        }
        if r.x1 < r.x0 {
            ZERO_RECT
        } else {
            r
        }
    }

    /// The line and character nearest to a point.
    fn nearest(&self, x: f32, y: f32) -> (usize, usize) {
        let mut best = (0, 0);
        let mut far: f32 = 1.0e30;
        for (li, l) in self.lines.iter().enumerate() {
            for (ci, &c) in l.chars.iter().enumerate() {
                let b = box_of(c);
                let dx = if x < b.x0 {
                    b.x0 - x
                } else if x > b.x1 {
                    x - b.x1
                } else {
                    0.0
                };
                let dy = if y < b.y0 {
                    b.y0 - y
                } else if y > b.y1 {
                    y - b.y1
                } else {
                    0.0
                };
                let d = dx + dy * 4.0;
                if d < far {
                    far = d;
                    best = (li, ci);
                }
            }
        }
        best
    }

    /// The text between two points in reading order, with one rectangle per line it covers.
    pub fn select(&self, ax: f32, ay: f32, bx: f32, by: f32) -> (String, Vec<Rect>) {
        let mut rects: Vec<Rect> = Vec::new();
        let mut out: Vec<u8> = Vec::new();
        if self.lines.is_empty() {
            return (String::new(), rects);
        }
        let a = self.nearest(ax, ay);
        let b = self.nearest(bx, by);
        let (from, to) = if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) { (a, b) } else { (b, a) };
        for li in from.0..=to.0 {
            let l = &self.lines[li];
            let lo = if li == from.0 { from.1 } else { 0 };
            let hi = if li == to.0 { (to.1 + 1).min(l.chars.len()) } else { l.chars.len() };
            let mut r = NO_RECT;
            for &c in l.chars.get(lo..hi).unwrap_or(&[]) {
                push_utf8(&mut out, c.u);
                r = cover(r, box_of(c));
            }
            if r.x1 > r.x0 {
                rects.push(r);
            }
            if li != to.0 {
                out.push(10);
            }
        }
        (utf8_text(out), rects)
    }

    /// The text of the line at or nearest to a point, "" when none is within `reach`.
    pub fn line_at(&self, x: f32, y: f32, reach: f32) -> String {
        let mut best: Option<&Line> = None;
        let mut far = reach;
        for l in &self.lines {
            let mut r = NO_RECT;
            for &c in &l.chars {
                r = cover(r, box_of(c));
            }
            if r.x1 < r.x0 {
                continue;
            }
            let dx = if x < r.x0 {
                r.x0 - x
            } else if x > r.x1 {
                x - r.x1
            } else {
                0.0
            };
            let dy = if y < r.y0 {
                r.y0 - y
            } else if y > r.y1 {
                y - r.y1
            } else {
                0.0
            };
            let d = (dx * dx + dy * dy).sqrt();
            if d < far {
                far = d;
                best = Some(l);
            }
        }
        let Some(l) = best else { return String::new() };
        let mut out: Vec<u8> = Vec::new();
        for c in &l.chars {
            push_utf8(&mut out, c.u);
        }
        utf8_text(out)
    }

    /// The page as blocks in the order it was drawn: lines less than a line and a half apart share a block, and a
    /// drawing between two lines parts them.
    pub fn blocks(&self) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::new();
        let mut mi = 0;
        let mut open = false;
        for (li, l) in self.lines.iter().enumerate() {
            while mi < self.marks.len() && self.marks[mi].at <= l.start {
                out.push(Block {
                    art: true,
                    first: 0,
                    count: 0,
                    rect: self.marks[mi].rect,
                });
                mi += 1;
                open = false;
            }
            let mut near = false;
            if open && li > 0 {
                if let (Some(&p), Some(&g)) = (self.lines[li - 1].chars.last(), l.chars.first()) {
                    let dx = p.x1 - p.x0;
                    let dy = p.y1 - p.y0;
                    let len = (dx * dx + dy * dy).sqrt();
                    let ux = if len > 0.0 { dx / len } else { 1.0 };
                    let uy = if len > 0.0 { dy / len } else { 0.0 };
                    let off = (-(g.x0 - p.x1) * uy + (g.y0 - p.y1) * ux).abs();
                    near = off <= max(p.size, 0.01) * 1.5;
                }
            }
            match out.last_mut() {
                Some(b) if near => {
                    *b = Block {
                        art: false,
                        first: b.first,
                        count: b.count + 1,
                        rect: join(b.rect, l.rect()),
                    }
                }
                _ => {
                    out.push(Block {
                        art: false,
                        first: li as u64,
                        count: 1,
                        rect: l.rect(),
                    });
                    open = true;
                }
            }
        }
        while mi < self.marks.len() {
            out.push(Block {
                art: true,
                first: 0,
                count: 0,
                rect: self.marks[mi].rect,
            });
            mi += 1;
        }
        out
    }

    /// The size most of the page's text is set in, to the nearest point; 10 when there is none.
    pub fn body_size(&self) -> f32 {
        let mut counts = [0u32; 200];
        for l in &self.lines {
            for c in &l.chars {
                if c.u <= 32 {
                    continue;
                }
                let i = (c.size + 0.5) as u64;
                if i < 200 {
                    counts[i as usize] += 1;
                }
            }
        }
        let mut best = 10;
        let mut most: u32 = 0;
        for (i, &n) in counts.iter().enumerate().skip(4) {
            if n > most {
                most = n;
                best = i;
            }
        }
        best as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars_of(s: &str, x: f32, y: f32) -> Vec<Ch> {
        let mut out = Vec::new();
        let mut at = x;
        for c in s.chars() {
            out.push(Ch {
                u: c as u32,
                x0: at,
                y0: y,
                x1: at + 5.0,
                y1: y,
                size: 10.0,
                font: 0,
            });
            at += 5.0;
        }
        out
    }

    fn two_lines() -> TextPage {
        let mut g = chars_of("Parallel program-", 10.0, 100.0);
        g.extend(chars_of("ming is hard", 10.0, 112.0));
        build_lines(&g)
    }

    fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect { x0, y0, x1, y1 }
    }

    #[test]
    fn lines_break_on_a_new_baseline() {
        let t = two_lines();
        assert_eq!(t.lines.len(), 2);
        assert_eq!(t.text(), "Parallel program-\nming is hard\n");
    }

    #[test]
    fn a_gap_becomes_a_space_and_an_overlap_does_not() {
        let mut g = chars_of("ab", 0.0, 50.0);
        g.extend(chars_of("cd", 13.0, 50.0));
        g.extend(chars_of("ef", 23.0, 50.0));
        assert_eq!(build_lines(&g).text(), "ab cdef\n");
    }

    #[test]
    fn search_folds_case_and_joins_a_hyphenated_word() {
        let t = two_lines();
        let hits = t.search("PROGRAMMING");
        let mut ends = 0;
        let mut boxes = 0;
        for r in &hits {
            if r.x1 <= r.x0 {
                ends += 1
            } else {
                boxes += 1
            }
        }
        assert_eq!(ends, 1);
        assert_eq!(boxes, 2);
        assert_eq!(t.search("parallel program").len(), 2);
        assert_eq!(t.search("absent").len(), 0);
        assert_eq!(t.search("").len(), 0);
    }

    #[test]
    fn selection_returns_text_and_one_box_per_line() {
        let t = two_lines();
        let (s, r) = t.select(57.0, 98.0, 28.0, 110.0);
        assert_eq!(s, "program-\nming");
        assert_eq!(r.len(), 2);
        let b = t.bounds();
        assert!(b.x0 == 10.0 && b.y1 > 112.0);
    }

    #[test]
    fn to_unicode_maps_chars_and_ranges() {
        let cmap = "1 beginbfchar <01> <00660069> endbfchar 2 beginbfrange <10> <12> <0041> <20> <21> [<0058> <D83DDE00>] endbfrange";
        let m = parse_to_unicode(cmap.as_bytes());
        assert_eq!(m.get(&1), Some(&vec![102, 105]));
        assert_eq!(m.get(&0x11), Some(&vec![66]));
        assert_eq!(m.get(&0x21), Some(&vec![0x1f600]));
        let mut out: Vec<u32> = Vec::new();
        push_expanded(&mut out, 0xfb03);
        assert_eq!(out, vec![102, 102, 105]);
    }

    #[test]
    fn to_unicode_reads_bfchar_and_both_forms_of_bfrange_from_a_whole_cmap() {
        let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
            /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
            1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
            2 beginbfchar\n<0003> <0020>\n<0010> <00660066006C> % three letters\nendbfchar\n\
            6 beginbfrange\n\
            <0041> <0043> <0061>\n\
            <0050> <0052> [<0058> <D83DDE00> <00410042>]\n\
            <0060> <0061> <00660069>\n\
            <0070> <0073> [<0031>]\n\
            <0090> <0080> <0041>\n\
            <00000000> <00010000> <0042>\n\
            endbfrange\n\
            <00A0> <00A1> <0043>\n\
            endcmap CMapName currentdict /CMap defineresource pop end end";
        let m = parse_to_unicode(cmap);
        assert_eq!(m.get(&3), Some(&vec![32]));
        assert_eq!(m.get(&0x10), Some(&vec![102, 102, 108]));
        assert_eq!(m.get(&0x41), Some(&vec![0x61]));
        assert_eq!(m.get(&0x42), Some(&vec![0x62]));
        assert_eq!(m.get(&0x43), Some(&vec![0x63]));
        assert_eq!(m.get(&0x50), Some(&vec![0x58]));
        assert_eq!(m.get(&0x51), Some(&vec![0x1f600]));
        assert_eq!(m.get(&0x52), Some(&vec![0x41, 0x42]));
        assert_eq!(m.get(&0x60), Some(&vec![0x66, 0x69]));
        assert_eq!(m.get(&0x61), Some(&vec![0x66, 0x6a]));
        assert_eq!(m.get(&0x70), Some(&vec![0x31]));
        assert_eq!(m.len(), 11);
        assert!(parse_to_unicode(b"1 beginbfchar <01>").is_empty());
        assert_eq!(parse_to_unicode(b"1 beginbfrange <01> <02> <>").get(&2), Some(&vec![]));
    }

    #[test]
    fn utf16_pairs_and_utf8_of_every_length() {
        assert_eq!(
            utf16_points(&[0, 0x41, 0xd8, 0x3d, 0xde, 0x00, 0xd8, 0x3d, 0, 0x42, 0xd8]),
            vec![0x41, 0x1f600, 0xd83d, 0x42]
        );
        let mut out = Vec::new();
        for cp in [0x41, 0xe9, 0x20ac, 0x1f600] {
            push_utf8(&mut out, cp);
        }
        assert_eq!(out, "A\u{e9}\u{20ac}\u{1f600}".as_bytes());
        assert_eq!(code_of(&[1, 2, 3, 4, 5]), 0x02030405);
    }

    #[test]
    fn text_with_a_code_point_that_is_not_one_comes_out_empty() {
        let mut g = chars_of("ab", 0.0, 50.0);
        g[1].u = 0xd800;
        let t = build_lines(&g);
        assert_eq!(t.text(), "");
        assert_eq!(t.line_at(2.0, 48.0, 24.0), "");
        assert_eq!(t.select(0.0, 50.0, 9.0, 50.0).0, "");
        g[1].u = 0x110000;
        assert_eq!(build_lines(&g).text(), "");
    }

    #[test]
    fn the_larger_and_smaller_keep_the_first_of_equals_and_skip_what_is_not_a_number() {
        assert_eq!(max(1.0, 2.0), 2.0);
        assert_eq!(min(1.0, 2.0), 1.0);
        assert_eq!(max(f32::NAN, 2.0), 2.0);
        assert_eq!(max(2.0, f32::NAN), 2.0);
        assert_eq!(min(f32::NAN, 2.0), 2.0);
        assert_eq!(min(2.0, f32::NAN), 2.0);
        assert!(max(-0.0, 0.0).is_sign_negative() && max(0.0, -0.0).is_sign_positive());
        assert!(min(0.0, -0.0).is_sign_positive() && min(-0.0, 0.0).is_sign_negative());
    }

    #[test]
    fn search_crosses_a_hyphenated_line_break() {
        let t = two_lines();
        let hits = t.search("programming");
        assert_eq!(hits, vec![rect(55.0, 92.0, 95.0, 102.0), rect(10.0, 104.0, 30.0, 114.0), ZERO_RECT]);
        assert_eq!(t.search("program-ming"), hits);
        assert_eq!(t.search("program ming").len(), 0);
        assert_eq!(
            t.search("gramming  IS\u{a0}hard "),
            vec![rect(70.0, 92.0, 95.0, 102.0), rect(10.0, 104.0, 70.0, 114.0), ZERO_RECT]
        );
        assert_eq!(t.search("hard parallel").len(), 0);
        let mut g = chars_of("abab", 0.0, 20.0);
        g.extend(chars_of("-", 0.0, 40.0));
        g.extend(chars_of("ab", 0.0, 60.0));
        let u = build_lines(&g);
        assert_eq!(u.lines.len(), 3);
        assert_eq!(
            u.search("AB"),
            vec![
                rect(0.0, 12.0, 10.0, 22.0),
                ZERO_RECT,
                rect(10.0, 12.0, 20.0, 22.0),
                ZERO_RECT,
                rect(0.0, 52.0, 10.0, 62.0),
                ZERO_RECT
            ]
        );
        assert_eq!(u.search("b - a").len(), 4);
        assert_eq!(u.search("b a").len(), 0);
    }

    #[test]
    fn select_over_two_lines_reads_in_order_whichever_point_comes_first() {
        let t = two_lines();
        let want = vec![rect(55.0, 92.0, 95.0, 102.0), rect(10.0, 104.0, 30.0, 114.0)];
        let (s, r) = t.select(28.0, 110.0, 57.0, 98.0);
        assert_eq!(s, "program-\nming");
        assert_eq!(r, want);
        assert_eq!(t.select(57.0, 98.0, 28.0, 110.0).1, want);
        let (s, r) = t.select(31.0, 111.0, 12.0, 111.0);
        assert_eq!(s, "ming ");
        assert_eq!(r, vec![rect(10.0, 104.0, 35.0, 114.0)]);
        let (s, r) = t.select(-50.0, -50.0, 500.0, 500.0);
        assert_eq!(s, "Parallel program-\nming is hard");
        assert_eq!(r, vec![rect(10.0, 92.0, 95.0, 102.0), rect(10.0, 104.0, 70.0, 114.0)]);
        assert_eq!(TextPage::empty().select(0.0, 0.0, 1.0, 1.0), (String::new(), vec![]));
    }

    #[test]
    fn the_line_at_a_point_is_the_nearest_within_reach() {
        let t = two_lines();
        assert_eq!(t.line_at(40.0, 100.0, 24.0), "Parallel program-");
        assert_eq!(t.line_at(40.0, 103.5, 24.0), "ming is hard");
        assert_eq!(t.line_at(40.0, 130.0, 24.0), "ming is hard");
        assert_eq!(t.line_at(40.0, 140.0, 24.0), "");
        assert_eq!(t.line_at(100.0, 100.0, 5.0), "");
    }

    #[test]
    fn blocks_join_near_lines_and_part_at_a_drawing() {
        let mut g = chars_of("one", 10.0, 100.0);
        g.extend(chars_of("two", 10.0, 112.0));
        g.extend(chars_of("far", 10.0, 140.0));
        g.extend(chars_of("end", 10.0, 152.0));
        let mut t = build_lines(&g);
        assert_eq!(t.lines.iter().map(|l| l.start).collect::<Vec<_>>(), vec![0, 3, 6, 9]);
        let b = t.blocks();
        assert_eq!(b.len(), 2);
        assert!(!b[0].art && b[0].first == 0 && b[0].count == 2);
        assert_eq!(b[0].rect, rect(10.0, 92.0, 25.0, 114.0));
        assert!(b[1].first == 2 && b[1].count == 2);
        let art = rect(1.0, 2.0, 3.0, 4.0);
        t.marks = vec![Mark { at: 9, rect: art }, Mark { at: 12, rect: art }];
        let b = t.blocks();
        assert_eq!(
            b.iter().map(|x| (x.art, x.first, x.count)).collect::<Vec<_>>(),
            vec![(false, 0, 2), (false, 2, 1), (true, 0, 0), (false, 3, 1), (true, 0, 0)]
        );
        assert_eq!(b[2].rect, art);
        t.lines[2].chars.clear();
        assert_eq!(t.blocks().len(), 5);
    }

    #[test]
    fn body_size_is_the_commonest_and_ten_without_text() {
        assert_eq!(TextPage::empty().body_size(), 10.0);
        let mut g = chars_of("heading", 0.0, 20.0);
        for c in g.iter_mut() {
            c.size = 17.6;
        }
        let mut body = chars_of("the body of the page", 0.0, 40.0);
        for c in body.iter_mut() {
            c.size = 11.4;
        }
        g.extend(body);
        g.push(Ch {
            u: 65,
            x0: 0.0,
            y0: 90.0,
            x1: 1.0,
            y1: 90.0,
            size: -3.0,
            font: 0,
        });
        g.push(Ch {
            u: 65,
            x0: 0.0,
            y0: 190.0,
            x1: 1.0,
            y1: 190.0,
            size: 1.0e9,
            font: 0,
        });
        assert_eq!(build_lines(&g).body_size(), 11.0);
    }
}
