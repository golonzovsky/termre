//! Reading a bare CFF font: its glyph names, built-in encoding and CIDs, and wrapping it as OpenType.
use crate::names::{encoding_names, std_string};
use std::collections::HashMap;

pub struct CffInfo {
    pub ok: bool,
    pub glyphs: u32,
    pub cid: bool,
    pub names: Vec<String>,
    pub cids: Vec<u32>,
    pub builtin: Vec<u32>,
}

#[derive(Clone, Copy)]
struct CffIndex {
    n: usize,
    offsets: usize,
    size: usize,
    data: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct CffTop {
    charset: usize,
    encoding: usize,
    chars: usize,
    cid: bool,
    /// The private dictionary's length and place, and in a private dictionary where its subroutines are from its start.
    private: (usize, usize),
    subrs: usize,
}

fn cff_u8(d: &[u8], at: usize) -> u32 {
    d.get(at).map_or(0, |b| *b as u32)
}

fn cff_u16(d: &[u8], at: usize) -> u32 {
    cff_u8(d, at) << 8 | cff_u8(d, at + 1)
}

pub(crate) fn cff_u32(d: &[u8], at: usize) -> u32 {
    cff_u16(d, at) << 16 | cff_u16(d, at + 2)
}

fn cff_offset(d: &[u8], x: CffIndex, i: usize) -> usize {
    let mut v: usize = 0;
    for k in 0..x.size {
        v = v << 8 | cff_u8(d, x.offsets + i * x.size + k) as usize;
    }
    v
}

fn cff_index(d: &[u8], at: usize) -> Option<CffIndex> {
    if at + 2 > d.len() {
        return None;
    }
    let n = cff_u16(d, at) as usize;
    if n == 0 {
        return Some(CffIndex {
            n,
            offsets: 0,
            size: 0,
            data: 0,
            end: at + 2,
        });
    }
    let size = cff_u8(d, at + 2) as usize;
    let after = at + 3 + (n + 1) * size;
    if !(1..=4).contains(&size) || after > d.len() {
        return None;
    }
    let mut x = CffIndex {
        n,
        offsets: at + 3,
        size,
        data: after - 1,
        end: 0,
    };
    let last = cff_offset(d, x, n);
    if last < 1 || x.data + last > d.len() {
        return None;
    }
    x.end = x.data + last;
    Some(x)
}

/// Where item `i` starts and ends; an empty stretch when there is none or it is broken.
fn cff_span(d: &[u8], x: CffIndex, i: usize) -> (usize, usize) {
    if i >= x.n {
        return (0, 0);
    }
    let a = x.data + cff_offset(d, x, i);
    let b = x.data + cff_offset(d, x, i + 1);
    if a > b || b > d.len() {
        (0, 0)
    } else {
        (a, b)
    }
}

fn cff_item(d: &[u8], x: CffIndex, i: usize) -> &[u8] {
    let (a, b) = cff_span(d, x, i);
    &d[a..b]
}

fn cff_top(d: &[u8]) -> CffTop {
    let mut out = CffTop {
        charset: 0,
        encoding: 0,
        chars: 0,
        cid: false,
        private: (0, 0),
        subrs: 0,
    };
    let mut before: u32 = 0;
    let mut v: u32 = 0;
    let mut p: usize = 0;
    while p < d.len() {
        let c = cff_u8(d, p);
        p += 1;
        if c > 21 {
            before = v;
        }
        if c == 28 {
            v = cff_u16(d, p);
            if v >= 0x8000 {
                v |= 0xFFFF_0000;
            }
            p += 2;
        } else if c == 29 {
            v = cff_u32(d, p);
            p += 4;
        } else if c == 30 {
            v = 0;
            while p < d.len() {
                let x = cff_u8(d, p);
                p += 1;
                if x & 15 == 15 || x >> 4 == 15 {
                    break;
                }
            }
        } else if (32..=246).contains(&c) {
            v = (c as i32 - 139) as u32;
        } else if (247..=250).contains(&c) {
            v = (c - 247) * 256 + cff_u8(d, p) + 108;
            p += 1;
        } else if (251..=254).contains(&c) {
            v = (0 - (c as i32 - 251) * 256 - cff_u8(d, p) as i32 - 108) as u32;
            p += 1;
        } else if c <= 21 {
            if c == 12 {
                if cff_u8(d, p) == 30 {
                    out.cid = true;
                }
                p += 1;
            } else if c == 15 {
                out.charset = v as usize;
            } else if c == 16 {
                out.encoding = v as usize;
            } else if c == 17 {
                out.chars = v as usize;
            } else if c == 18 {
                out.private = (before as usize, v as usize);
            } else if c == 19 {
                out.subrs = v as usize;
            }
            v = 0;
        }
    }
    out
}

fn cff_charset(d: &[u8], at: usize, glyphs: usize) -> Option<Vec<u32>> {
    let mut out: Vec<u32> = vec![0];
    let kind = cff_u8(d, at);
    if at >= d.len() || kind > 2 {
        return None;
    }
    let step: usize = if kind == 2 { 4 } else { kind as usize + 2 };
    let mut p = at + 1;
    while out.len() < glyphs {
        if p + step > d.len() {
            return None;
        }
        let first = cff_u16(d, p);
        let more = match kind {
            0 => 0,
            1 => cff_u8(d, p + 2),
            _ => cff_u16(d, p + 2),
        };
        for i in 0..=more {
            if out.len() < glyphs {
                out.push(first + i);
            }
        }
        p += step;
    }
    Some(out)
}

fn cff_encoding(d: &[u8], at: usize, glyphs: usize) -> Option<Vec<u32>> {
    let mut out = vec![0u32; 256];
    let kind = cff_u8(d, at) & 0x7F;
    let n = cff_u8(d, at + 1) as usize;
    let step = kind as usize + 1;
    if kind > 1 || at + 2 + n * step > d.len() {
        return None;
    }
    let mut gid: usize = 1;
    for i in 0..n {
        let first = cff_u8(d, at + 2 + i * step) as usize;
        let more = if kind == 1 { cff_u8(d, at + 3 + i * step) as usize } else { 0 };
        for code in first..=first + more {
            if code < 256 && gid < glyphs {
                out[code] = gid as u32;
            }
            gid += 1;
        }
    }
    Some(out)
}

fn cff_standard(names: &[String]) -> Vec<u32> {
    let mut gids: HashMap<&str, u32> = HashMap::new();
    for (g, name) in names.iter().enumerate().skip(1) {
        gids.entry(name.as_str()).or_insert(g as u32);
    }
    encoding_names(0).iter().map(|code| gids.get(code).copied().unwrap_or(0)).collect()
}

fn cff_read(d: &[u8]) -> Option<CffInfo> {
    if d.len() < 4 || d[0] != 1 {
        return None;
    }
    let fonts = cff_index(d, d[2] as usize)?;
    let tops = cff_index(d, fonts.end)?;
    let strings = cff_index(d, tops.end)?;
    let top = cff_top(cff_item(d, tops, 0));
    if tops.n == 0 || top.chars == 0 {
        return None;
    }
    let glyphs = cff_index(d, top.chars)?.n;
    if glyphs == 0 {
        return None;
    }
    let mut out = CffInfo {
        ok: true,
        glyphs: glyphs as u32,
        cid: top.cid,
        names: Vec::new(),
        cids: Vec::new(),
        builtin: Vec::new(),
    };
    if top.cid {
        out.cids = if top.charset <= 2 {
            (0..glyphs as u32).collect()
        } else {
            cff_charset(d, top.charset, glyphs)?
        };
        return Some(out);
    }
    let sids: Vec<u32> = match top.charset {
        0 => (0..glyphs as u32).map(|g| if g <= 228 { g } else { 0xFFFF }).collect(),
        1 | 2 => (0..glyphs as u32).map(|g| if g == 0 { 0 } else { 0xFFFF }).collect(),
        _ => cff_charset(d, top.charset, glyphs)?,
    };
    for sid in sids {
        let i = sid as usize;
        let name = if i < 391 {
            std_string(i as u64)
        } else {
            std::str::from_utf8(cff_item(d, strings, i - 391)).unwrap_or("")
        };
        out.names.push(name.to_string());
    }
    out.builtin = match top.encoding {
        0 => cff_standard(&out.names),
        1 => vec![0u32; 256],
        _ => cff_encoding(d, top.encoding, glyphs)?,
    };
    Some(out)
}

pub fn cff_info(d: &[u8]) -> CffInfo {
    match cff_read(d) {
        Some(c) => c,
        None => CffInfo {
            ok: false,
            glyphs: 0,
            cid: false,
            names: Vec::new(),
            cids: Vec::new(),
            builtin: Vec::new(),
        },
    }
}

impl CffInfo {
    pub fn gid_of_name(&self, name: &str) -> u32 {
        self.names.iter().position(|n| n == name).map_or(0, |g| g as u32)
    }
}

/// Where the charstrings of a font are, and the subroutines they call. Those of a private dictionary are known only
/// in a name-keyed font, which has one for all its glyphs.
#[derive(Clone, Copy)]
pub(crate) struct CffStrings {
    chars: CffIndex,
    local: Option<CffIndex>,
    global: CffIndex,
    charset: usize,
}

pub(crate) fn cff_strings(d: &[u8]) -> Option<CffStrings> {
    if d.len() < 4 || d[0] != 1 {
        return None;
    }
    let fonts = cff_index(d, d[2] as usize)?;
    let tops = cff_index(d, fonts.end)?;
    let strings = cff_index(d, tops.end)?;
    let global = cff_index(d, strings.end)?;
    let top = cff_top(cff_item(d, tops, 0));
    if tops.n == 0 || top.chars == 0 {
        return None;
    }
    let chars = cff_index(d, top.chars)?;
    let (len, at) = top.private;
    let own = cff_top(d.get(at..at.checked_add(len)?).unwrap_or(&[])).subrs;
    let local = if own == 0 || top.cid { None } else { cff_index(d, at + own) };
    Some(CffStrings {
        chars,
        local,
        global,
        charset: top.charset,
    })
}

/// What a glyph that ttf-parser gave nothing for is: one that `cff_pass_over` makes readable, an accented letter, or
/// one that ends as it should and draws nothing.
pub(crate) struct CffSeen {
    pub passed: bool,
    pub accented: bool,
    pub blank: bool,
}

impl CffStrings {
    fn walk<'d>(&self, d: &'d [u8]) -> CffWalk<'d> {
        CffWalk {
            d,
            local: self.local,
            global: self.global,
            stack: Vec::new(),
            stems: 0,
            steps: 0,
            found: Vec::new(),
            seac: None,
            ended: false,
            drew: false,
        }
    }

    pub(crate) fn seen(&self, d: &[u8], gid: u32) -> CffSeen {
        let mut w = self.walk(d);
        let (a, b) = cff_span(d, self.chars, gid as usize);
        w.run(a, b, 0);
        CffSeen {
            passed: !w.found.is_empty(),
            accented: w.seac.is_some(),
            blank: w.ended && !w.drew && w.seac.is_none(),
        }
    }
}

/// A charstring followed as far as finding its operators takes: numbers, calls and the bytes of hint masks.
struct CffWalk<'d> {
    d: &'d [u8],
    local: Option<CffIndex>,
    global: CffIndex,
    stack: Vec<f64>,
    stems: usize,
    steps: u32,
    found: Vec<usize>,
    seac: Option<[f64; 4]>,
    ended: bool,
    drew: bool,
}

impl CffWalk<'_> {
    /// True once the glyph has ended or cannot be followed further, as when a subroutine does not return.
    fn run(&mut self, from: usize, end: usize, depth: u32) -> bool {
        let d = self.d;
        let mut p = from;
        while p < end {
            self.steps += 1;
            if self.steps > 200000 || self.stack.len() > 513 {
                return true;
            }
            let c = d[p] as u32;
            p += 1;
            match c {
                28 => {
                    self.stack.push(cff_u16(d, p) as u16 as i16 as f64);
                    p += 2;
                }
                32..=246 => self.stack.push((c as i32 - 139) as f64),
                247..=250 => {
                    self.stack.push(((c as i32 - 247) * 256 + cff_u8(d, p) as i32 + 108) as f64);
                    p += 1;
                }
                251..=254 => {
                    self.stack.push((0 - (c as i32 - 251) * 256 - cff_u8(d, p) as i32 - 108) as f64);
                    p += 1;
                }
                255 => {
                    self.stack.push(cff_u32(d, p) as i32 as f64 / 65536.0);
                    p += 4;
                }
                10 | 29 => {
                    let Some(subrs) = (if c == 10 { self.local } else { Some(self.global) }) else {
                        return true;
                    };
                    let bias: i64 = if subrs.n < 1240 {
                        107
                    } else if subrs.n < 33900 {
                        1131
                    } else {
                        32768
                    };
                    let Some(top) = self.stack.pop() else { return true };
                    let k = top as i64 + bias;
                    if k < 0 || k as usize >= subrs.n || depth >= 10 {
                        return true;
                    }
                    let (a, b) = cff_span(d, subrs, k as usize);
                    if self.run(a, b, depth + 1) {
                        return true;
                    }
                }
                11 => return false,
                14 => {
                    let n = self.stack.len();
                    if n >= 4 {
                        self.seac = Some([self.stack[n - 4], self.stack[n - 3], self.stack[n - 2], self.stack[n - 1]]);
                    }
                    self.ended = true;
                    return true;
                }
                19 | 20 => {
                    self.stems += self.stack.len() / 2;
                    p += (self.stems + 7) >> 3;
                    self.stack.clear();
                }
                _ => {
                    if matches!(c, 1 | 3 | 18 | 23) {
                        self.stems += self.stack.len() / 2;
                    } else if matches!(c, 5..=8 | 24..=27 | 30 | 31) {
                        self.drew = true;
                    } else if c == 12 {
                        if p < end && (34..=37).contains(&d[p]) {
                            self.drew = true;
                        } else if p < end && self.stack.len() < 2 {
                            self.found.push(p - 1);
                        }
                        p += 1;
                    }
                    self.stack.clear();
                }
            }
        }
        depth != 0
    }
}

/// A glyph made of two others, a letter and an accent set beside it, each called by its code in the standard encoding.
/// Either is 0 when the font has no such glyph.
pub(crate) struct Accented {
    pub glyph: u32,
    pub base: u32,
    pub accent: u32,
    pub by: (f32, f32),
}

/// Makes the charstrings of a font readable to ttf-parser where Blood's font reader reads them anyway, and
/// tells which glyphs are accented letters. An operator of two bytes other than the flexes makes ttf-parser give the
/// glyph up, and Blood's reader pass over it: that is `dotsection`, which fonts made from Type 1 programs keep around
/// the dots of i, of the colon and of the full stop. Each becomes two `hstem`s, which with fewer than two numbers
/// before them do nothing. An accented letter ttf-parser draws with the stems of the letter still counted in the
/// accent, so that the accent's hint masks are read too long; the caller draws the two glyphs one by one instead.
pub(crate) fn cff_pass_over(d: &mut [u8]) -> Vec<Accented> {
    let (found, accented) = cff_passed_over(d).unwrap_or_default();
    for at in found {
        d[at] = 1;
        d[at + 1] = 1;
    }
    accented
}

fn cff_passed_over(d: &[u8]) -> Option<(Vec<usize>, Vec<Accented>)> {
    let strings = cff_strings(d)?;
    let mut w = strings.walk(d);
    let mut seacs: Vec<(usize, [f64; 4])> = Vec::new();
    let mut left = 50 * d.len() as u64 + 10_000;
    for g in 0..strings.chars.n {
        let (a, b) = cff_span(d, strings.chars, g);
        w.stack.clear();
        w.stems = 0;
        w.steps = 0;
        w.run(a, b, 0);
        if let Some(s) = w.seac.take() {
            seacs.push((g, s));
        }
        if w.steps as u64 > left {
            break;
        }
        left -= w.steps as u64;
    }
    let mut accented: Vec<Accented> = Vec::new();
    if !seacs.is_empty() {
        let by_code = cff_standard(&cff_info(d).names);
        let part = |code: f64| -> u32 {
            let code = code as i32;
            let known = (0..=255).contains(&code) && encoding_names(0)[code as usize] != ".notdef";
            if !known || (strings.charset <= 2 && (strings.charset != 0 || code > 228)) {
                0
            } else {
                by_code[code as usize]
            }
        };
        for (g, s) in seacs {
            accented.push(Accented {
                glyph: g as u32,
                base: part(s[2]),
                accent: part(s[3]),
                by: (s[0] as f32, s[1] as f32),
            });
        }
    }
    Some((w.found, accented))
}

pub fn cff_as_otf(d: &[u8], glyphs: u32) -> Vec<u8> {
    let cff_end = 92 + d.len().div_ceil(4) * 4;
    let mut out: Vec<u8> = Vec::with_capacity(cff_end + 104);
    out.extend_from_slice(b"OTTO");
    for v in [5u16, 64, 2, 16] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut at: usize = 92;
    for (tag, size) in [("CFF ", d.len()), ("head", 54), ("hhea", 36), ("hmtx", 4), ("maxp", 6)] {
        out.extend_from_slice(tag.as_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(at as u32).to_be_bytes());
        out.extend_from_slice(&(size as u32).to_be_bytes());
        at += size.div_ceil(4) * 4;
    }
    out.extend_from_slice(d);
    out.resize(cff_end, 0);
    let head = cff_end;
    let hhea = head + 56;
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.resize(head + 12, 0);
    out.extend_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&1000u16.to_be_bytes());
    out.resize(hhea, 0);
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.resize(hhea + 34, 0);
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&1000u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0x0000_5000u32.to_be_bytes());
    out.extend_from_slice(&(glyphs as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::font::{open_face, Loaded};
    use crate::names::{glyph_unicode, AGL};
    use crate::raster::PathBuilder;

    fn t_index(out: &mut Vec<u8>, items: &[Vec<u8>]) {
        out.extend_from_slice(&(items.len() as u16).to_be_bytes());
        if items.is_empty() {
            return;
        }
        out.push(2);
        let mut at: usize = 1;
        out.extend_from_slice(&1u16.to_be_bytes());
        for x in items {
            at += x.len();
            out.extend_from_slice(&(at as u16).to_be_bytes());
        }
        for x in items {
            out.extend_from_slice(x);
        }
    }

    /// Four glyphs, each drawn by `glyph`, whose strings are "foo" (SID 391) and "ba" (392). An empty charset or
    /// encoding leaves the operator at 0.
    pub(crate) fn t_font_of(charset: &[u8], encoding: &[u8], cid: bool, glyph: &[u8]) -> Vec<u8> {
        t_font_with(charset, encoding, cid, [glyph; 4], &[])
    }

    /// The same with a drawing for each glyph and with shared subroutines.
    fn t_font_with(charset: &[u8], encoding: &[u8], cid: bool, glyphs: [&[u8]; 4], shared: &[Vec<u8>]) -> Vec<u8> {
        let top_len: usize = if cid { 23 } else { 18 };
        let mut subrs: Vec<u8> = Vec::new();
        t_index(&mut subrs, shared);
        let base = 4 + 8 + 7 + top_len + 14 + subrs.len();
        let mut top: Vec<u8> = Vec::new();
        if cid {
            top.extend_from_slice(&[139, 139, 139, 12, 30]);
        }
        let places = [
            (15u8, if charset.is_empty() { 0 } else { base }),
            (16, if encoding.is_empty() { 0 } else { base + charset.len() }),
            (17, base + charset.len() + encoding.len()),
        ];
        for (op, at) in places {
            top.push(29);
            top.extend_from_slice(&(at as u32).to_be_bytes());
            top.push(op);
        }
        let mut out: Vec<u8> = vec![1, 0, 4, 2];
        t_index(&mut out, &[b"A".to_vec()]);
        t_index(&mut out, &[top]);
        t_index(&mut out, &[b"foo".to_vec(), b"ba".to_vec()]);
        out.extend_from_slice(&subrs);
        assert!(out.len() == base);
        out.extend_from_slice(charset);
        out.extend_from_slice(encoding);
        t_index(&mut out, &glyphs.map(|g| g.to_vec()));
        out
    }

    fn t_font(charset: &[u8], encoding: &[u8], cid: bool) -> Vec<u8> {
        t_font_of(charset, encoding, cid, &[14])
    }

    fn t_opens(d: &[u8], glyphs: u32) -> bool {
        open_face(cff_as_otf(d, glyphs)).is_some()
    }

    /// The glyph a CFF face calls by the name `code` has in Adobe's standard encoding.
    fn glyph_of_code(l: &Loaded, code: u8) -> u32 {
        l.face().tables().cff.and_then(|c| c.glyph_index(code)).map_or(0, |g| g.0 as u32)
    }

    #[test]
    fn name_tables() {
        assert!(encoding_names(0).len() == 256 && encoding_names(1).len() == 256 && encoding_names(2).len() == 256);
        assert!(encoding_names(0)[174] == "fi");
        assert!(encoding_names(1)[0x92] == "quoteright");
        assert!(encoding_names(1)[0x7F] == "bullet" && encoding_names(1)[0xAD] == "hyphen" && encoding_names(1)[31] == ".notdef");
        assert!(encoding_names(2)[0xDE] == "fi" && encoding_names(2)[0xDB] == "currency" && encoding_names(2)[0xBD] == "Omega");
        assert!(std_string(0) == ".notdef" && std_string(1) == "space" && std_string(390) == "Semibold" && std_string(391).is_empty());
    }

    #[test]
    fn glyph_names_become_code_points() {
        assert!(glyph_unicode("eacute") == 0xE9);
        for pair in AGL.split(' ') {
            let (before, after) = pair.split_once(':').unwrap();
            assert!(format!("{:04X}", glyph_unicode(before)) == after);
        }
        assert!(glyph_unicode("uni20AC") == 0x20AC && glyph_unicode("u1F600") == 0x1F600 && glyph_unicode("u0041") == 0x41);
        for bad in ["", "nosuch", "uni20A", "uni20AC0041", "uniD800", "u110000", "u12", "~", " ", ":"] {
            assert!(glyph_unicode(bad) == 0);
        }
    }

    #[test]
    fn charset_and_encoding_format_0() {
        let d = t_font(&[0, 0, 34, 1, 135, 1, 136], &[0, 3, 65, 200, 66], false);
        let c = cff_info(&d);
        assert!(c.ok && !c.cid && c.glyphs == 4 && c.cids.is_empty());
        assert!(c.names == [".notdef", "A", "foo", "ba"]);
        assert!(c.builtin.len() == 256 && c.builtin[65] == 1 && c.builtin[200] == 2 && c.builtin[66] == 3 && c.builtin[67] == 0);
        assert!(c.gid_of_name("foo") == 2 && c.gid_of_name("zip") == 0);
        assert!(t_opens(&d, c.glyphs));
    }

    #[test]
    fn charset_and_encoding_format_1() {
        let c = cff_info(&t_font(&[1, 0, 34, 1, 1, 135, 0], &[1, 2, 97, 1, 48, 0], false));
        assert!(c.ok && c.names == [".notdef", "A", "B", "foo"]);
        assert!(c.builtin[97] == 1 && c.builtin[98] == 2 && c.builtin[48] == 3 && c.builtin[99] == 0);
    }

    #[test]
    fn charset_format_2_with_the_standard_encoding() {
        let c = cff_info(&t_font(&[2, 0, 34, 0, 2], &[], false));
        assert!(c.ok && c.names == [".notdef", "A", "B", "C"]);
        assert!(c.builtin[65] == 1 && c.builtin[67] == 3 && c.builtin[68] == 0);
    }

    #[test]
    fn predefined_charset() {
        let c = cff_info(&t_font(&[], &[], false));
        assert!(c.ok && c.names == [".notdef", "space", "exclam", "quotedbl"] && c.builtin[33] == 2);
    }

    #[test]
    fn cid_charset() {
        let c = cff_info(&t_font(&[2, 1, 0, 0, 2], &[], true));
        assert!(c.ok && c.cid && c.names.is_empty() && c.builtin.is_empty() && c.cids == [0, 256, 257, 258]);
    }

    #[test]
    fn broken_fonts_are_refused() {
        assert!(!cff_info(&[]).ok);
        assert!(!cff_info(b"this is not a font at all").ok);
        assert!(!cff_info(&[0xFFu8; 64]).ok);
        assert!(!cff_info(&[1u8; 64]).ok);
        let d = t_font(&[1, 0, 34, 1, 1, 135, 0], &[1, 2, 97, 1, 48, 0], false);
        for n in 0..d.len() {
            assert!(!cff_info(&d[0..n]).ok);
        }
        for i in 0..d.len() {
            for b in 0..256usize {
                let mut bad = d.clone();
                bad[i] = b as u8;
                let c = cff_info(&bad);
                assert!(!c.ok || c.names.len() == c.glyphs as usize || c.cid);
            }
        }
    }

    /// The Blood test names a font of macOS; one of this system's stands beside it so that the test runs here too.
    #[test]
    fn a_system_font() {
        for path in [
            "/System/Library/Fonts/Supplemental/STIXGeneral.otf",
            "/usr/share/fonts/opentype/urw-base35/NimbusSans-Regular.otf",
        ] {
            let Ok(file) = std::fs::read(path) else { continue };
            let mut d = &file[0..0];
            for i in 0..cff_u16(&file, 4) as usize {
                let e = 12 + i * 16;
                if cff_u32(&file, e) == 0x43464620 {
                    let at = cff_u32(&file, e + 8) as usize;
                    d = &file[at..at + cff_u32(&file, e + 12) as usize];
                }
            }
            let c = cff_info(d);
            assert!(c.ok && !c.cid && c.names.len() == c.glyphs as usize);
            let a = c.gid_of_name("A");
            assert!(a != 0 && c.builtin[65] == a);
            let f = open_face(cff_as_otf(d, c.glyphs)).unwrap();
            assert!(glyph_of_code(&f, 65) == a && glyph_of_code(&f, 174) == c.gid_of_name("fi"));
        }
    }

    /// What Blood's font reader takes, ttf-parser must take too: the wrapped font opens and draws from its `CFF ` table.
    #[test]
    fn a_bare_cff_wrapped_as_opentype_gives_its_outlines() {
        let square: [u8; 13] = [239, 239, 21, 247, 92, 6, 247, 92, 7, 251, 92, 6, 14];
        let d = t_font_of(&[0, 0, 34, 1, 135, 1, 136], &[0, 3, 65, 200, 66], false, &square);
        let c = cff_info(&d);
        assert!(c.ok && c.glyphs == 4);
        let l = open_face(cff_as_otf(&d, c.glyphs)).unwrap();
        assert!(l.units_per_em() == 1000.0 && l.advance(0) == 1000.0);
        assert!(l.table(b"CFF ") == Some(&d[..]) && l.table(b"glyf").is_none());
        for g in 0..4 {
            let mut pb = PathBuilder::new();
            assert!(l.outline(g, &mut pb));
            let b = pb.finish().unwrap().bounds();
            assert!(b.left() == 100.0 && b.top() == 100.0 && b.right() == 300.0 && b.bottom() == 300.0);
        }
        let mut pb = PathBuilder::new();
        assert!(!l.outline(4, &mut pb) && pb.is_empty());
    }

    /// A glyph that draws nothing is a glyph all the same, as a space is, also when it only moves the pen or has an
    /// operator that means nothing; one that does not end, or is cut, is none.
    #[test]
    fn a_blank_glyph_is_read_and_a_broken_one_is_not() {
        let mut pb = PathBuilder::new();
        for blank in [&[14u8][..], &[239, 14], &[239, 239, 21, 14], &[139, 149, 1, 239, 239, 21, 14], &[0, 14]] {
            let l = open_face(cff_as_otf(&t_font_of(&[], &[], false, blank), 4)).unwrap();
            assert!(l.outline(1, &mut pb) && pb.is_empty());
            assert!(!l.outline(4, &mut pb) && !l.outline(70000, &mut pb) && pb.is_empty());
        }
        for broken in [&[][..], &[239], &[239, 239, 21], &[239, 239, 21, 247, 92, 6], &[239, 28, 14], &[11], &[10, 14]] {
            let l = open_face(cff_as_otf(&t_font_of(&[], &[], false, broken), 4)).unwrap();
            assert!(!l.outline(1, &mut pb) && pb.is_empty());
        }
        let l = open_face(cff_as_otf(&t_font_of(&[], &[], true, &[14]), 4)).unwrap();
        assert!(l.outline(1, &mut pb) && pb.is_empty());
    }

    /// Where ttf-parser gives a glyph up and Blood's font reader does not: `dotsection`, here in the glyph itself and
    /// in a subroutine, and not the bytes of a hint mask that look like it.
    #[test]
    fn a_glyph_with_dotsection_is_drawn() {
        let dotted: [u8; 17] = [239, 239, 21, 12, 0, 247, 92, 6, 247, 92, 7, 12, 0, 251, 92, 6, 14];
        let called: [u8; 15] = [239, 239, 21, 32, 29, 247, 92, 6, 247, 92, 7, 251, 92, 6, 14];
        let mut masked: Vec<u8> = [139u8, 140].repeat(9);
        masked.extend_from_slice(&[18, 19, 12, 0, 239, 239, 21, 247, 92, 6, 247, 92, 7, 251, 92, 6, 14]);
        for (glyph, shared, changed) in [(&dotted[..], vec![], 4), (&called[..], vec![vec![12, 0, 11]], 2), (&masked[..], vec![], 0)] {
            let d = t_font_with(&[], &[], false, [glyph; 4], &shared);
            let mut e = d.clone();
            cff_pass_over(&mut e);
            assert!(e.len() == d.len() && (0..d.len()).filter(|i| d[*i] != e[*i]).count() == changed * (if shared.is_empty() { 4 } else { 1 }));
            let l = open_face(cff_as_otf(&d, 4)).unwrap();
            let mut pb = PathBuilder::new();
            assert!(l.outline(3, &mut pb));
            let b = pb.finish().unwrap().bounds();
            assert!(b.left() == 100.0 && b.top() == 100.0 && b.right() == 300.0 && b.bottom() == 300.0);
        }
        let mut junk = vec![1u8; 64];
        cff_pass_over(&mut junk);
        cff_pass_over(&mut []);
        assert!(junk == [1u8; 64]);
    }

    /// A letter and its accent each with hint masks, whose stems together need a byte more than the accent's alone:
    /// drawn in one go by ttf-parser the accent's mask is read a byte too long.
    #[test]
    fn an_accented_letter_is_drawn_from_its_two_glyphs() {
        let mut letter: Vec<u8> = vec![139];
        letter.extend_from_slice(&[149; 9]);
        letter.extend_from_slice(&[18, 19, 0xF8, 239, 239, 21, 247, 92, 6, 247, 92, 7, 251, 92, 6, 14]);
        let mut accent: Vec<u8> = vec![139];
        accent.extend_from_slice(&[149; 7]);
        accent.extend_from_slice(&[18, 19, 0xF0, 149, 159, 21, 189, 6, 189, 7, 89, 6, 14]);
        let sid = |name: &str| (0..391u64).find(|s| std_string(*s) == name).unwrap() as u8;
        let bounds = |d: &[u8], gid: u32| {
            let l = open_face(cff_as_otf(d, 4)).unwrap();
            let mut pb = PathBuilder::new();
            if !l.outline(gid, &mut pb) {
                return None;
            }
            let b = pb.finish().unwrap().bounds();
            Some((b.left(), b.top(), b.right(), b.bottom()))
        };
        let both: [u8; 8] = [247, 192, 248, 36, 204, 247, 86, 14];
        let d = t_font_with(&[0, 0, sid("A"), 0, sid("acute"), 1, 135], &[], false, [&[14], &letter, &accent, &both], &[]);
        assert!(bounds(&d, 1) == Some((100.0, 100.0, 300.0, 300.0)) && bounds(&d, 2) == Some((10.0, 20.0, 60.0, 70.0)));
        assert!(bounds(&d, 3) == Some((100.0, 100.0, 360.0, 470.0)));
        let d = t_font_with(&[0, 0, sid("A"), 0, sid("grave"), 1, 135], &[], false, [&[14], &letter, &accent, &both], &[]);
        assert!(bounds(&d, 1).is_some() && bounds(&d, 3).is_none());
        let d = t_font_with(&[0, 0, sid("A"), 0, sid("acute"), 1, 135], &[], false, [&[14], &both, &accent, &both], &[]);
        assert!(bounds(&d, 2).is_some() && bounds(&d, 1).is_none() && bounds(&d, 3).is_none());
        let named: [u8; 7] = [247, 192, 248, 36, 171, 172, 14];
        let d = t_font_with(&[], &[], false, [&[14], &letter, &accent, &named], &[]);
        assert!(bounds(&d, 3) == Some((100.0, 100.0, 360.0, 470.0)));
    }
}
