//! Type 1 font programs: the clear part, the encrypted private part, and charstrings run into outlines.
use crate::cff::cff_u32;
use crate::lex::is_ws;
use crate::names::encoding_names;
use crate::raster::PathBuilder;
use std::collections::HashMap;
use tiny_skia::PathSegment;

pub struct Type1 {
    pub ok: bool,
    pub names: Vec<String>,
    pub builtin: Vec<String>,
    index: HashMap<String, usize>,
    chars: Vec<Vec<u8>>,
    subrs: Vec<Vec<u8>>,
    matrix: [f64; 6],
    len_iv: i64,
}

#[derive(Clone, Copy)]
struct T1Tok {
    a: usize,
    b: usize,
}

#[derive(Default)]
struct T1Run {
    stack: Vec<f64>,
    ps: Vec<f64>,
    x: f64,
    y: f64,
    ox: f64,
    oy: f64,
    sbx: f64,
    flex: Vec<f64>,
    in_flex: bool,
    open: bool,
    steps: u64,
    accents: u64,
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex_val(c: u8) -> i32 {
    match c {
        b'0'..=b'9' => c as i32 - 48,
        b'a'..=b'f' => c as i32 - 87,
        b'A'..=b'F' => c as i32 - 55,
        _ => -1,
    }
}

fn t1_decrypt(d: &[u8], key: u32, skip: u64) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(d.len());
    let mut r = key;
    for (i, &b) in d.iter().enumerate() {
        let c = b as u32;
        if i as u64 >= skip {
            out.push((c ^ (r >> 8)) as u8);
        }
        r = ((c + r) * 52845 + 22719) & 0xFFFF;
    }
    out
}

/// The next token, an empty one at the end. A name keeps its slash.
fn t1_next(d: &[u8], at: &mut usize) -> T1Tok {
    let n = d.len();
    while *at < n {
        let c = d[*at];
        let a = *at;
        *at += 1;
        if is_ws(c) {
            continue;
        }
        if c == 37 {
            while *at < n && d[*at] != 10 && d[*at] != 13 {
                *at += 1;
            }
            continue;
        }
        if c == 40 {
            let mut depth: u64 = 1;
            while *at < n && depth > 0 {
                if d[*at] == 92 {
                    *at += 1;
                } else if d[*at] == 40 {
                    depth += 1;
                } else if d[*at] == 41 {
                    depth -= 1;
                }
                *at += 1;
            }
            *at = (*at).min(n);
            continue;
        }
        if c == 47 || !is_delim(c) {
            while *at < n && !is_ws(d[*at]) && !is_delim(d[*at]) {
                *at += 1;
            }
        }
        return T1Tok { a, b: *at };
    }
    T1Tok { a: n, b: n }
}

fn t1_is(d: &[u8], t: T1Tok, s: &str) -> bool {
    d.get(t.a..t.b) == Some(s.as_bytes())
}

fn t1_name(d: &[u8], t: T1Tok) -> Option<String> {
    if t.b <= t.a || d[t.a] != 47 {
        return None;
    }
    Some(std::str::from_utf8(&d[t.a + 1..t.b]).unwrap_or("").to_string())
}

fn t1_int(d: &[u8], t: T1Tok) -> Option<i64> {
    let mut i = t.a;
    let neg = i < t.b && d[i] == 45;
    if neg {
        i += 1;
    }
    if i >= t.b || t.b - i > 12 {
        return None;
    }
    let mut v: i64 = 0;
    let mut radix: i64 = 10;
    while i < t.b {
        if d[i] == 35 && radix == 10 && (2..=16).contains(&v) && i + 1 < t.b {
            radix = v;
            v = 0;
        } else {
            let h = hex_val(d[i]) as i64;
            if h < 0 || h >= radix {
                return None;
            }
            v = v * radix + h;
        }
        i += 1;
    }
    Some(if neg { -v } else { v })
}

fn t1_real(d: &[u8], t: T1Tok) -> Option<f64> {
    std::str::from_utf8(&d[t.a..t.b]).ok()?.parse::<f64>().ok()
}

/// Reads `<len> RD <bytes>`; `at` stays put when that is not what follows.
fn t1_binary(d: &[u8], at: &mut usize, len_iv: i64) -> Option<Vec<u8>> {
    let mut p = *at;
    let len = t1_int(d, t1_next(d, &mut p))?;
    let rd = t1_next(d, &mut p);
    if len < 0 || rd.b == rd.a || p + 1 + len as usize > d.len() {
        return None;
    }
    let body = &d[p + 1..p + 1 + len as usize];
    *at = p + 1 + len as usize;
    Some(if len_iv < 0 { body.to_vec() } else { t1_decrypt(body, 4330, len_iv as u64) })
}

fn t1_find_eexec(d: &[u8], len1: u64) -> Option<usize> {
    let end = if len1 > 0 && len1 < d.len() as u64 { len1 as usize } else { d.len() };
    let mut i: usize = 0;
    while i + 5 <= end {
        if d[i] == 101 && t1_is(d, T1Tok { a: i, b: i + 5 }, "eexec") && (i == 0 || is_ws(d[i - 1])) && (i + 5 == d.len() || is_ws(d[i + 5])) {
            return Some(i);
        }
        i += 1;
    }
    if end < d.len() {
        t1_find_eexec(d, 0)
    } else {
        None
    }
}

/// `len2` is not needed: reading stops at the end of /CharStrings, so a wrong one does no harm.
pub fn type1_open(d: &[u8], len1: u64, _len2: u64) -> Type1 {
    let mut t = Type1::empty();
    let Some(split) = t1_find_eexec(d, len1) else { return t };
    let clear = &d[0..split];
    let mut at: usize = 0;
    while at < clear.len() {
        let k = t1_next(clear, &mut at);
        if t1_is(clear, k, "/FontMatrix") {
            t.read_matrix(clear, &mut at);
        } else if t1_is(clear, k, "/Encoding") {
            t.read_encoding(clear, &mut at);
        }
    }
    let mut from = split + 5;
    while from < d.len() && is_ws(d[from]) {
        from += 1;
    }
    let mut hex = from + 4 <= d.len();
    for &c in &d[from..(from + 4).min(d.len())] {
        if hex_val(c) < 0 {
            hex = false;
        }
    }
    t.read_private(&t1_private(&d[from..], hex));
    t.ok = !t.names.is_empty();
    t
}

fn t1_private(d: &[u8], hex: bool) -> Vec<u8> {
    if !hex {
        return t1_decrypt(d, 55665, 4);
    }
    let mut raw: Vec<u8> = Vec::new();
    let mut hi: i32 = -1;
    for &c in d {
        let h = hex_val(c);
        if h < 0 {
            continue;
        }
        if hi < 0 {
            hi = h;
        } else {
            raw.push((hi * 16 + h) as u8);
            hi = -1;
        }
    }
    t1_decrypt(&raw, 55665, 4)
}

/// Where a point of the charstring lands in the font's units: what Blood's `gfx.Matrix.css(m).map` does to it.
fn t1_map(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
    if m[1] == 0.0 && m[2] == 0.0 {
        if m[0] == 1.0 && m[3] == 1.0 {
            return (x + m[4], y + m[5]);
        }
        return (x * m[0] + m[4], y * m[3] + m[5]);
    }
    (x * m[0] + y * m[2] + m[4], y * m[3] + x * m[1] + m[5])
}

impl Type1 {
    fn empty() -> Type1 {
        Type1 {
            ok: false,
            names: Vec::new(),
            builtin: vec![String::new(); 256],
            index: HashMap::new(),
            chars: Vec::new(),
            subrs: Vec::new(),
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            len_iv: 4,
        }
    }

    fn read_matrix(&mut self, d: &[u8], at: &mut usize) {
        let mut p = *at;
        t1_next(d, &mut p);
        let mut m: [f64; 6] = [0.0; 6];
        for v in m.iter_mut() {
            let Some(x) = t1_real(d, t1_next(d, &mut p)) else { return };
            *v = x * 1000.0;
        }
        if m[0] * m[3] != m[1] * m[2] {
            self.matrix = m;
        }
        *at = p;
    }

    fn read_encoding(&mut self, d: &[u8], at: &mut usize) {
        let k = t1_next(d, at);
        if t1_is(d, k, "StandardEncoding") {
            self.builtin = encoding_names(0)
                .iter()
                .map(|n| if *n == ".notdef" { String::new() } else { n.to_string() })
                .collect();
            return;
        }
        let mut codes: Vec<String> = vec![String::new(); 256];
        let array = t1_is(d, k, "[");
        if !array && t1_int(d, k).is_none() {
            return;
        }
        let mut slot: usize = 0;
        while *at < d.len() {
            let k = t1_next(d, at);
            if t1_is(d, k, "def") || t1_is(d, k, "readonly") || t1_is(d, k, "]") {
                break;
            }
            if array {
                if let Some(s) = t1_name(d, k) {
                    if slot < 256 && s != ".notdef" {
                        codes[slot] = s;
                    }
                    slot += 1;
                }
            } else if t1_is(d, k, "dup") {
                let Some(code) = t1_int(d, t1_next(d, at)) else { continue };
                let Some(s) = t1_name(d, t1_next(d, at)) else { continue };
                if (0..256).contains(&code) {
                    codes[code as usize] = if s == ".notdef" { String::new() } else { s };
                }
            }
        }
        self.builtin = codes;
    }

    fn read_subrs(&mut self, d: &[u8], at: &mut usize) {
        let mut p = *at;
        while p < d.len() {
            let k = t1_next(d, &mut p);
            if k.b > k.a && d[k.a] == 47 {
                return;
            }
            if t1_is(d, k, "dup") {
                let Some(i) = t1_int(d, t1_next(d, &mut p)) else { return };
                let Some(code) = t1_binary(d, &mut p, self.len_iv) else { return };
                if !(0..=65535).contains(&i) {
                    return;
                }
                while self.subrs.len() <= i as usize {
                    self.subrs.push(Vec::new());
                }
                self.subrs[i as usize] = code;
            }
            *at = p;
        }
    }

    fn read_chars(&mut self, d: &[u8], at: &mut usize) {
        while *at < d.len() {
            let k = t1_next(d, at);
            if t1_is(d, k, "end") {
                return;
            }
            let Some(name) = t1_name(d, k) else { continue };
            let Some(code) = t1_binary(d, at, self.len_iv) else { continue };
            if !self.index.contains_key(&name) {
                self.index.insert(name.clone(), self.names.len());
            }
            self.names.push(name);
            self.chars.push(code);
        }
    }

    fn read_private(&mut self, d: &[u8]) {
        let mut at: usize = 0;
        while at < d.len() && self.names.is_empty() {
            let k = t1_next(d, &mut at);
            if t1_is(d, k, "/lenIV") {
                let v = t1_int(d, t1_next(d, &mut at)).unwrap_or(4);
                self.len_iv = if v == 65535 { -1 } else { v };
            } else if t1_is(d, k, "/Subrs") && self.subrs.is_empty() {
                if t1_int(d, t1_next(d, &mut at)).is_some() {
                    self.read_subrs(d, &mut at);
                }
            } else if t1_is(d, k, "/CharStrings") {
                if t1_int(d, t1_next(d, &mut at)).is_some() {
                    self.read_chars(d, &mut at);
                }
            }
        }
    }

    pub fn index_of(&self, name: &str) -> i64 {
        match self.index.get(name) {
            Some(i) => *i as i64,
            None => -1,
        }
    }

    /// Appends glyph `i`'s outline in the font's units, y up; false, with nothing appended, when it cannot be drawn.
    pub fn glyph(&self, i: u64, path: &mut PathBuilder) -> bool {
        let mut s = T1Run::default();
        let mut out = PathBuilder::new();
        if !self.draw(i, &mut s, &mut out) {
            return false;
        }
        let Some(out) = out.finish() else { return true };
        let m = self.matrix.map(|v| v as f32);
        let same = m == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let at = |p: tiny_skia::Point| if same { (p.x, p.y) } else { t1_map(m, p.x, p.y) };
        if out.points().iter().any(|p| !at(*p).0.is_finite() || !at(*p).1.is_finite()) {
            return true;
        }
        for seg in out.segments() {
            match seg {
                PathSegment::MoveTo(a) => path.move_to(at(a).0, at(a).1),
                PathSegment::LineTo(a) => path.line_to(at(a).0, at(a).1),
                PathSegment::QuadTo(a, b) => path.quad_to(at(a).0, at(a).1, at(b).0, at(b).1),
                PathSegment::CubicTo(a, b, c) => path.cubic_to(at(a).0, at(a).1, at(b).0, at(b).1, at(c).0, at(c).1),
                PathSegment::Close => path.close(),
            }
        }
        true
    }

    fn draw(&self, i: u64, s: &mut T1Run, path: &mut PathBuilder) -> bool {
        let Some(code) = usize::try_from(i).ok().and_then(|i| self.chars.get(i)) else {
            return false;
        };
        if self.run(code, s, path, 0).is_none() {
            return false;
        }
        s.finish(path);
        true
    }

    fn seac(&self, s: &mut T1Run, path: &mut PathBuilder, a: [f64; 5]) -> bool {
        if s.accents > 0 {
            return false;
        }
        s.accents = 1;
        let codes = encoding_names(0);
        let sbx = s.sbx;
        for k in 0..2usize {
            let code = a[3 + k];
            if code < 0.0 || code > 255.0 {
                return false;
            }
            let i = self.index_of(codes[code as usize]);
            if i < 0 {
                return false;
            }
            if k == 1 {
                s.ox = sbx + a[1] - a[0];
                s.oy = a[2];
            }
            s.stack.clear();
            s.ps.clear();
            if !self.draw(i as u64, s, path) {
                return false;
            }
        }
        true
    }

    /// True once the glyph has ended, false on return, none on an error.
    fn run(&self, code: &[u8], s: &mut T1Run, path: &mut PathBuilder, depth: u64) -> Option<bool> {
        let mut p: usize = 0;
        while p < code.len() {
            s.steps += 1;
            if s.steps > 200000 || s.stack.len() > 256 {
                return None;
            }
            let c = code[p] as u32;
            p += 1;
            if c >= 32 {
                let more: usize = if c < 247 {
                    0
                } else if c < 255 {
                    1
                } else {
                    4
                };
                if p + more > code.len() {
                    return None;
                }
                let v = if c < 247 {
                    c as i32 - 139
                } else if c < 251 {
                    (c as i32 - 247) * 256 + code[p] as i32 + 108
                } else if c < 255 {
                    0 - (c as i32 - 251) * 256 - code[p] as i32 - 108
                } else {
                    cff_u32(code, p) as i32
                };
                p += more;
                s.stack.push(v as f64);
                continue;
            }
            let mut op = c;
            if c == 12 {
                if p >= code.len() {
                    return None;
                }
                op = 256 + code[p] as u32;
                p += 1;
            }
            let need: usize = match op {
                4 | 6 | 7 | 10 | 22 => 1,
                5 | 13 | 21 | 268 | 272 | 289 => 2,
                30 | 31 | 263 => 4,
                262 => 5,
                8 => 6,
                _ => 0,
            };
            let n = s.stack.len();
            if n < need {
                return None;
            }
            let mut a: [f64; 6] = [0.0; 6];
            a[..need].copy_from_slice(&s.stack[n - need..]);
            let mut keep = false;
            let mut good = true;
            if op == 10 {
                s.stack.truncate(n - 1);
                keep = true;
                if depth >= 10 || a[0] < 0.0 || a[0] >= self.subrs.len() as f64 {
                    return None;
                }
                if self.run(self.subrs.get(a[0] as usize)?, s, path, depth + 1)? {
                    return Some(true);
                }
            } else if op == 11 {
                return Some(false);
            } else if op == 14 {
                return Some(true);
            } else if op == 262 {
                return if self.seac(s, path, [a[0], a[1], a[2], a[3], a[4]]) {
                    Some(true)
                } else {
                    None
                };
            } else if op == 268 {
                if a[1] == 0.0 {
                    return None;
                }
                s.stack.truncate(n - 2);
                s.stack.push(a[0] / a[1]);
                keep = true;
            } else if op == 272 {
                if a[0] < 0.0 {
                    return None;
                }
                s.stack.truncate(n - 2);
                good = s.other(path, a[1] as i64, a[0] as u64);
                keep = true;
            } else if op == 273 {
                let v = s.ps.pop()?;
                s.stack.push(v);
                keep = true;
            } else {
                good = match op {
                    1 | 3 | 15 | 256 | 257 | 258 => true,
                    4 => s.move_by(path, 0.0, a[0]),
                    21 => s.move_by(path, a[0], a[1]),
                    22 => s.move_by(path, a[0], 0.0),
                    5 => s.line_by(path, a[0], a[1]),
                    6 => s.line_by(path, a[0], 0.0),
                    7 => s.line_by(path, 0.0, a[0]),
                    8 => s.curve_by(path, a),
                    30 => s.curve_by(path, [0.0, a[0], a[1], a[2], a[3], 0.0]),
                    31 => s.curve_by(path, [a[0], 0.0, a[1], a[2], 0.0, a[3]]),
                    9 => {
                        s.finish(path);
                        true
                    }
                    13 | 263 => {
                        s.sbx = a[0];
                        s.x = s.ox;
                        s.y = s.oy;
                        s.shift(a[0], if op == 263 { a[1] } else { 0.0 })
                    }
                    // setcurrentpoint: flex already left the point there
                    289 => true,
                    _ => false,
                };
            }
            if !good {
                return None;
            }
            if !keep {
                s.stack.clear();
            }
        }
        Some(false)
    }
}

impl T1Run {
    fn finish(&mut self, path: &mut PathBuilder) {
        if self.open {
            path.close();
        }
        self.open = false;
    }

    fn shift(&mut self, dx: f64, dy: f64) -> bool {
        self.x += dx;
        self.y += dy;
        self.x > -1.0e6 && self.x < 1.0e6 && self.y > -1.0e6 && self.y < 1.0e6
    }

    fn start(&mut self, path: &mut PathBuilder) {
        if !self.open {
            path.move_to(self.x as f32, self.y as f32);
        }
        self.open = true;
    }

    fn move_by(&mut self, path: &mut PathBuilder, dx: f64, dy: f64) -> bool {
        if !self.in_flex {
            self.finish(path);
        }
        self.shift(dx, dy)
    }

    fn line_by(&mut self, path: &mut PathBuilder, dx: f64, dy: f64) -> bool {
        self.start(path);
        if !self.shift(dx, dy) {
            return false;
        }
        path.line_to(self.x as f32, self.y as f32);
        true
    }

    fn curve_by(&mut self, path: &mut PathBuilder, d: [f64; 6]) -> bool {
        self.start(path);
        let mut p: [f32; 6] = [0.0; 6];
        for k in 0..3usize {
            if !self.shift(d[k * 2], d[k * 2 + 1]) {
                return false;
            }
            p[k * 2] = self.x as f32;
            p[k * 2 + 1] = self.y as f32;
        }
        path.cubic_to(p[0], p[1], p[2], p[3], p[4], p[5]);
        true
    }

    fn other(&mut self, path: &mut PathBuilder, which: i64, args: u64) -> bool {
        let n = self.stack.len();
        if args > n as u64 {
            return false;
        }
        let args = args as usize;
        self.ps.clear();
        if which == 1 {
            self.start(path);
            self.in_flex = true;
            self.flex.clear();
        } else if which == 2 {
            if !self.in_flex || self.flex.len() >= 14 {
                return false;
            }
            self.flex.push(self.x);
            self.flex.push(self.y);
        } else {
            for k in 0..args {
                self.ps.push(self.stack[n - 1 - k]);
            }
            if which == 0 {
                if !self.in_flex || self.flex.len() != 14 || args != 3 {
                    return false;
                }
                for k in [2usize, 8] {
                    let f = &self.flex;
                    path.cubic_to(f[k] as f32, f[k + 1] as f32, f[k + 2] as f32, f[k + 3] as f32, f[k + 4] as f32, f[k + 5] as f32);
                }
                self.in_flex = false;
                self.ps.truncate(2);
            }
        }
        self.stack.truncate(n - args);
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const T1_FX: &str = "/Users/ax/.claude/jobs/89c090ce/tmp/blood/fx/";

    #[derive(Clone, Copy)]
    struct T1Box {
        pts: u64,
        ends: u64,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    }

    /// Verbs and points as numbers: 0 move, 1 line, 2 quad, 3 cubic, 4 close, each followed by its points without the
    /// current one.
    fn dump(p: PathBuilder) -> Vec<f32> {
        let mut o: Vec<f32> = Vec::new();
        let Some(p) = p.finish() else { return o };
        for seg in p.segments() {
            let (verb, pts) = match seg {
                PathSegment::MoveTo(a) => (0.0, vec![a]),
                PathSegment::LineTo(a) => (1.0, vec![a]),
                PathSegment::QuadTo(a, b) => (2.0, vec![a, b]),
                PathSegment::CubicTo(a, b, c) => (3.0, vec![a, b, c]),
                PathSegment::Close => (4.0, vec![]),
            };
            o.push(verb);
            for q in pts {
                o.push(q.x);
                o.push(q.y);
            }
        }
        o
    }

    fn t1_box(p: PathBuilder) -> T1Box {
        let mut b = T1Box {
            pts: 0,
            ends: 0,
            x0: 1.0e9,
            y0: 1.0e9,
            x1: -1.0e9,
            y1: -1.0e9,
        };
        let v = dump(p);
        let mut i: usize = 0;
        while i < v.len() {
            let n: usize = if v[i] == 3.0 {
                3
            } else if v[i] == 4.0 {
                0
            } else {
                1
            };
            if n == 0 {
                b.ends += 1;
            }
            for k in 0..n {
                let x = v[i + 1 + k * 2];
                let y = v[i + 2 + k * 2];
                b.x0 = b.x0.min(x);
                b.x1 = b.x1.max(x);
                b.y0 = b.y0.min(y);
                b.y1 = b.y1.max(y);
            }
            b.pts += n as u64;
            i += 1 + n * 2;
        }
        b
    }

    fn t1_encrypt(d: &[u8], key: u32, lead: usize) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut r = key;
        for i in 0..lead + d.len() {
            let c = (if i < lead { 0 } else { d[i - lead] as u32 }) ^ (r >> 8);
            out.push(c as u8);
            r = ((c + r) * 52845 + 22719) & 0xFFFF;
        }
        out
    }

    fn t1_code(o: &mut Vec<u8>, head: &str, code: &[u8], tail: &str, iv: i64) {
        let c = if iv < 0 { code.to_vec() } else { t1_encrypt(code, 4330, iv as usize) };
        o.extend_from_slice(format!("{} {} -| ", head, c.len()).as_bytes());
        o.extend_from_slice(&c);
        o.extend_from_slice(tail.as_bytes());
    }

    pub(crate) fn t1_make(clear: &str, iv: i64, hex: bool, glyphs: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut p: Vec<u8> = Vec::new();
        p.extend_from_slice(format!("dup /Private 9 dict dup begin % it's (\n/lenIV {} def /Subrs 5 array\n", iv).as_bytes());
        t1_code(&mut p, "dup 0", &[142, 139, 12, 16, 12, 17, 12, 17, 12, 33, 11], " noaccess put\n", iv);
        t1_code(&mut p, "dup 1", &[139, 140, 12, 16, 11], " |\n", iv);
        t1_code(&mut p, "dup 2", &[139, 141, 12, 16, 11], " |\n", iv);
        t1_code(&mut p, "dup 4", &[143, 10], " |\n", iv);
        p.extend_from_slice(b"|-\n2 index /CharStrings 9 dict dup begin\n");
        for (name, code) in glyphs {
            t1_code(&mut p, &format!("/{}", name), code, " |-\n", iv);
        }
        p.extend_from_slice(b"end\nend\n");
        let e = t1_encrypt(&p, 55665, 4);
        let mut o: Vec<u8> = Vec::new();
        o.extend_from_slice(format!("%!FontType1\n{}\ncurrentfile eexec\n", clear).as_bytes());
        if hex {
            for b in e {
                o.extend_from_slice(format!("{:02X}", b).as_bytes());
            }
        } else {
            o.extend_from_slice(&e);
        }
        o
    }

    /// hsbw at `sb`, then a square of side 10 at (sb, 0).
    pub(crate) fn t1_square(sb: u8) -> Vec<u8> {
        vec![139 + sb, 239, 13, 139, 22, 149, 6, 149, 7, 129, 6, 9, 14]
    }

    fn t1_one(code: &[u8]) -> Option<Vec<f32>> {
        let t = type1_open(
            &t1_make("", 4, false, &[("a", code.to_vec()), ("A", t1_square(5)), ("acute", t1_square(3))]),
            0,
            0,
        );
        assert!(t.ok);
        let mut p = PathBuilder::new();
        if t.glyph(0, &mut p) {
            Some(dump(p))
        } else {
            assert!(p.is_empty());
            None
        }
    }

    #[test]
    fn every_fixture_opens_and_draws() {
        let mut fonts: u64 = 0;
        for dir in ["t1a", "t1b", "t1c", "t1d"] {
            let Ok(info) = std::fs::read_to_string(format!("{}{}/INFO.txt", T1_FX, dir)) else {
                return;
            };
            for line in info.lines() {
                let w: Vec<&str> = line.split(' ').collect();
                if w.len() < 4 {
                    continue;
                }
                let d = std::fs::read(format!("{}{}/{}", T1_FX, dir, w[0])).unwrap();
                let t = type1_open(&d, w[2].replace("Length1=", "").parse().unwrap(), w[3].replace("Length2=", "").parse().unwrap());
                assert!(t.ok && !t.names.is_empty() && t.builtin.len() == 256);
                assert!(t.index_of("no such glyph") == -1);
                for i in 0..t.names.len() {
                    let mut p = PathBuilder::new();
                    assert!(t.glyph(i as u64, &mut p));
                    assert!(t.names[i] == ".notdef" || t.names[i] == "space" || t.names[i] == "nbspace" || !p.is_empty());
                    assert!(t.index_of(&t.names[i]) == i as i64);
                }
                if dir == "t1b" {
                    let mut used: u64 = 0;
                    for n in &t.builtin {
                        if !n.is_empty() && t.index_of(n) >= 0 {
                            used += 1;
                        }
                    }
                    assert!(used > 0);
                }
                let n = d.len() as u64;
                for (a, b) in [(0u64, 0u64), (7, 9), (0, n / 2), (n * 2, n * 2)] {
                    assert!(type1_open(&d, a, b).names == t.names);
                }
                fonts += 1;
            }
        }
        assert!(fonts == 39);
    }

    /// Points and bounds from mupdf, which hints and repeats the first point to close a contour.
    #[test]
    fn outlines_match_mupdf() {
        for (file, name, pts, x0, y0, x1, y1) in [
            ("t1b/font0", "alpha", 66u64, 40.985f32, -10.742f32, 601.990f32, 442.383f32),
            ("t1b/font0", "A", 69u64, 34.988, 0.000, 720.993, 715.820),
            ("t1b/font0", "g", 71u64, 14.999, -205.078, 473.999, 442.383),
            ("t1b/font7", "fi", 71u64, 26.993, 0.000, 526.993, 705.078),
            ("t1b/font7", "ampersand", 91u64, 41.992, -22.461, 726.990, 715.820),
            ("t1c/font0", "egrave", 58u64, 31.998, -14.648, 539.993, 734.375),
            ("t1c/font0", "A", 36u64, -18.005, 0.000, 778.000, 737.305),
            ("t1c/font0", "g", 100u64, 29.999, -202.148, 623.001, 537.888),
        ] {
            let Ok(d) = std::fs::read(format!("{}{}.t1", T1_FX, file)) else { return };
            let t = type1_open(&d, 0, 0);
            let mut p = PathBuilder::new();
            assert!(t.glyph(t.index_of(name) as u64, &mut p));
            let b = t1_box(p);
            assert!(b.pts <= pts && b.pts + b.ends >= pts);
            assert!((b.x0 - x0).abs() < 1.0 && (b.y0 - y0).abs() < 1.0 && (b.x1 - x1).abs() < 1.0 && (b.y1 - y1).abs() < 1.0);
        }
    }

    #[test]
    fn encodings_and_matrix() {
        let a = [("A", t1_square(5))];
        let t = type1_open(
            &t1_make(
                "/Encoding StandardEncoding def /FontMatrix [0.0005 0 0 0.002 0.001 0] readonly def",
                4,
                false,
                &a,
            ),
            0,
            0,
        );
        assert!(t.ok && t.builtin[65] == "A" && t.builtin[0].is_empty());
        let mut p = PathBuilder::new();
        assert!(t.glyph(0, &mut p));
        let b = t1_box(p);
        assert!(b.x0 == 3.5 && b.x1 == 8.5 && b.y0 == 0.0 && b.y1 == 20.0);
        let own = "/Notice (a \\) /Encoding StandardEncoding def) def /Encoding 256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 7 /A put\ndup 8#101 /B put dup 300 /C put\nreadonly def";
        for iv in [-1i64, 0, 4] {
            for hex in [false, true] {
                let t = type1_open(&t1_make(own, iv, hex, &a), 0, 0);
                assert!(t.ok && t.names == ["A"] && t.builtin[7] == "A" && t.builtin[65] == "B" && t.builtin[66].is_empty());
                let mut p = PathBuilder::new();
                assert!(t.glyph(0, &mut p) && dump(p) == [0.0, 5.0, 0.0, 1.0, 15.0, 0.0, 1.0, 15.0, 10.0, 1.0, 5.0, 10.0, 4.0]);
            }
        }
    }

    #[test]
    fn flex_becomes_two_curves() {
        let mut code: Vec<u8> = vec![139, 239, 13, 149, 4, 140, 10];
        for (dx, dy) in [(149u8, 139u8), (129, 140), (144, 141), (144, 139), (144, 139), (144, 137), (149, 138)] {
            code.extend_from_slice(&[dx, dy, 21, 141, 10]);
        }
        code.extend_from_slice(&[189, 169, 149, 139, 10, 9, 14]);
        let v = t1_one(&code).unwrap();
        assert!(v == [0.0, 0.0, 10.0, 3.0, 0.0, 11.0, 5.0, 13.0, 10.0, 13.0, 3.0, 15.0, 13.0, 20.0, 11.0, 30.0, 10.0, 4.0]);
    }

    #[test]
    fn seac_places_the_accent() {
        let v = t1_one(&[144, 239, 13, 142, 159, 179, 204, 247, 86, 12, 6]).unwrap();
        assert!(v[0..3] == [0.0, 5.0, 0.0] && v.len() == 26 && v[13..16] == [0.0, 25.0, 40.0]);
        assert!(t1_one(&[144, 239, 13, 142, 159, 179, 204, 139, 12, 6]).is_none());
    }

    #[test]
    fn hint_replacement_unknown_othersubrs_div_and_implicit_close() {
        let code = [
            139, 239, 13, 159, 141, 140, 142, 12, 16, 12, 17, 12, 12, 159, 141, 238, 12, 16, 12, 17, 12, 17, 21, 149, 6, 149, 141, 12, 12, 22, 149, 7, 14,
        ];
        let v = t1_one(&code).unwrap();
        assert!(v == [0.0, 10.0, 20.0, 1.0, 20.0, 20.0, 4.0, 0.0, 25.0, 20.0, 1.0, 25.0, 30.0, 4.0]);
    }

    #[test]
    fn bad_charstrings_are_refused() {
        let bad: [&[u8]; 18] = [
            &[143, 10],
            &[149, 10],
            &[138, 10],
            &[10],
            &[5],
            &[139, 5],
            &[255, 1],
            &[247],
            &[12],
            &[12, 99],
            &[2],
            &[140, 139, 12, 12],
            &[12, 17],
            &[149, 139, 12, 16],
            &[139, 141, 12, 16],
            &[142, 139, 12, 16],
            &[139, 140, 12, 16, 139, 139, 139, 142, 139, 12, 16],
            &[255, 127, 255, 255, 255, 6],
        ];
        for b in bad {
            assert!(t1_one(b).is_none());
        }
        assert!(t1_one(&[139u8; 400]).is_none());
    }

    #[test]
    fn garbage_and_truncation_never_trap() {
        assert!(!type1_open(&[], 0, 0).ok && !type1_open(&[], 5, 5).ok);
        for s in [
            "eexec",
            "eexec ",
            "x eexec abc",
            "currentfile eexec\n0123456789",
            "/Encoding",
            "/FontMatrix [",
            "/Encoding 256 array dup",
            "(((",
            "/Encoding ( \\",
        ] {
            assert!(!type1_open(s.as_bytes(), 0, 0).ok);
        }
        let glyphs = [
            ("a", vec![144, 239, 13, 142, 159, 179, 204, 247, 86, 12, 6]),
            ("A", t1_square(5)),
            ("acute", t1_square(3)),
        ];
        let d = t1_make("/FontMatrix [0.001 0 0 0.001 0 0] def /Encoding 256 array dup 7 /A put def", 4, false, &glyphs);
        for n in 0..d.len() {
            let t = type1_open(&d[0..n], 0, 0);
            for i in 0..=t.names.len() {
                t.glyph(i as u64, &mut PathBuilder::new());
            }
        }
        assert!(!type1_open(&d[0..d.len() / 2], 0, 0).ok);
        for i in 0..d.len() {
            for x in [1u8, 16, 128, 255] {
                let mut bad = d.clone();
                bad[i] ^= x;
                let t = type1_open(&bad, i as u64, x as u64);
                assert!(t.builtin.len() == 256 && !t.glyph(t.names.len() as u64, &mut PathBuilder::new()));
                for g in 0..t.names.len() {
                    t.glyph(g as u64, &mut PathBuilder::new());
                }
            }
        }
    }
}
