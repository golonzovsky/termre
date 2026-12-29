//! The content stream lexer: one value at a time, straight from the bytes.

#[derive(Clone, Debug, PartialEq)]
pub enum Val<'a> {
    Num(f64),
    Name(&'a str),
    Str(Vec<u8>),
    Arr(Vec<Val<'a>>),
    Op(&'a str),
    /// The names and values of a dictionary, one after the other.
    Dict(Vec<Val<'a>>),
    ArrEnd,
    DictEnd,
    End,
}

impl<'a> Val<'a> {
    pub fn num(&self) -> f64 {
        match self {
            Val::Num(n) => *n,
            _ => 0.0,
        }
    }
}

pub fn is_ws(c: u8) -> bool {
    c == 0 || c == 9 || c == 10 || c == 12 || c == 13 || c == 32
}

fn is_delim(c: u8) -> bool {
    matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex_val(c: u8) -> i32 {
    match c {
        b'0'..=b'9' => (c - b'0') as i32,
        b'a'..=b'f' => (c - b'a') as i32 + 10,
        b'A'..=b'F' => (c - b'A') as i32 + 10,
        _ => -1,
    }
}

pub fn real_at(d: &[u8], at: &mut usize) -> f64 {
    let n = d.len();
    let mut neg = false;
    while *at < n && (d[*at] == b'+' || d[*at] == b'-') {
        if d[*at] == b'-' {
            neg = true;
        }
        *at += 1;
    }
    let mut v: f64 = 0.0;
    while *at < n && d[*at].is_ascii_digit() {
        v = v * 10.0 + (d[*at] - b'0') as f64;
        *at += 1;
    }
    if *at < n && d[*at] == b'.' {
        *at += 1;
        let mut k: f64 = 0.1;
        while *at < n && d[*at].is_ascii_digit() {
            v += (d[*at] - b'0') as f64 * k;
            k *= 0.1;
            *at += 1;
        }
    }
    if neg {
        -v
    } else {
        v
    }
}

fn lit_string(d: &[u8], at: &mut usize) -> Vec<u8> {
    let n = d.len();
    let mut out = Vec::new();
    let mut depth = 1usize;
    *at += 1;
    while *at < n {
        let c = d[*at];
        *at += 1;
        if c == b'\\' {
            if *at >= n {
                break;
            }
            let e = d[*at];
            *at += 1;
            match e {
                b'n' => out.push(10),
                b'r' => out.push(13),
                b't' => out.push(9),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'0'..=b'7' => {
                    let mut v = (e - b'0') as u32;
                    let mut k = 0;
                    while k < 2 && *at < n && (b'0'..=b'7').contains(&d[*at]) {
                        v = v * 8 + (d[*at] - b'0') as u32;
                        *at += 1;
                        k += 1;
                    }
                    out.push((v & 255) as u8);
                }
                13 => {
                    if *at < n && d[*at] == 10 {
                        *at += 1;
                    }
                }
                10 => {}
                _ => out.push(e),
            }
        } else if c == b'(' {
            depth += 1;
            out.push(c);
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                break;
            }
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

fn hex_string(d: &[u8], at: &mut usize) -> Vec<u8> {
    let n = d.len();
    let mut out = Vec::new();
    let mut hi: i32 = -1;
    *at += 1;
    while *at < n {
        let c = d[*at];
        *at += 1;
        if c == b'>' {
            break;
        }
        let h = hex_val(c);
        if h < 0 {
            continue;
        }
        if hi < 0 {
            hi = h;
        } else {
            out.push((hi * 16 + h) as u8);
            hi = -1;
        }
    }
    if hi >= 0 {
        out.push((hi * 16) as u8);
    }
    out
}

fn word(d: &[u8], from: usize, to: usize) -> &str {
    std::str::from_utf8(&d[from..to]).unwrap_or("")
}

pub fn next_val<'a>(d: &'a [u8], at: &mut usize) -> Val<'a> {
    value(d, at, 0)
}

/// Arrays and dictionaries nested deeper than this are read as if they were not nested.
const DEEPEST: u32 = 48;

fn value<'a>(d: &'a [u8], at: &mut usize, depth: u32) -> Val<'a> {
    let n = d.len();
    loop {
        while *at < n && is_ws(d[*at]) {
            *at += 1;
        }
        if *at >= n {
            return Val::End;
        }
        let c = d[*at];
        if c == b'%' {
            while *at < n && d[*at] != 10 && d[*at] != 13 {
                *at += 1;
            }
            continue;
        }
        if c == b'/' {
            let from = *at + 1;
            *at += 1;
            while *at < n && !is_ws(d[*at]) && !is_delim(d[*at]) {
                *at += 1;
            }
            return Val::Name(word(d, from, *at));
        }
        if c == b'(' {
            return Val::Str(lit_string(d, at));
        }
        if c == b'<' {
            if *at + 1 < n && d[*at + 1] == b'<' {
                *at += 2;
                if depth >= DEEPEST {
                    continue;
                }
                let mut items = Vec::new();
                loop {
                    let v = value(d, at, depth + 1);
                    if matches!(v, Val::DictEnd | Val::End) {
                        break;
                    }
                    items.push(v);
                }
                return Val::Dict(items);
            }
            return Val::Str(hex_string(d, at));
        }
        if c == b'[' {
            *at += 1;
            if depth >= DEEPEST {
                continue;
            }
            let mut items = Vec::new();
            loop {
                let v = value(d, at, depth + 1);
                if matches!(v, Val::ArrEnd | Val::End) {
                    break;
                }
                items.push(v);
            }
            return Val::Arr(items);
        }
        if c == b']' {
            *at += 1;
            return Val::ArrEnd;
        }
        if c == b'>' && *at + 1 < n && d[*at + 1] == b'>' {
            *at += 2;
            return Val::DictEnd;
        }
        if c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.' {
            return Val::Num(real_at(d, at));
        }
        if is_delim(c) {
            *at += 1;
            continue;
        }
        let from = *at;
        while *at < n && !is_ws(d[*at]) && !is_delim(d[*at]) {
            *at += 1;
        }
        return Val::Op(word(d, from, *at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(d: &[u8]) -> Vec<Val<'_>> {
        let mut at = 0;
        let mut out = Vec::new();
        loop {
            let v = next_val(d, &mut at);
            if v == Val::End {
                return out;
            }
            out.push(v);
        }
    }

    #[test]
    fn numbers_names_strings_and_operators_come_out_in_order() {
        let got = all(b"1 -2.5 .5 /Name (a\\)b\\101\\\nc) <414> [1 /x] << /K 2 >> Tj % comment\n+3");
        assert_eq!(got[0], Val::Num(1.0));
        assert_eq!(got[1], Val::Num(-2.5));
        assert_eq!(got[2], Val::Num(0.5));
        assert_eq!(got[3], Val::Name("Name"));
        assert_eq!(got[4], Val::Str(b"a)bAc".to_vec()));
        assert_eq!(got[5], Val::Str(vec![0x41, 0x40]));
        assert_eq!(got[6], Val::Arr(vec![Val::Num(1.0), Val::Name("x")]));
        assert_eq!(got[7], Val::Dict(vec![Val::Name("K"), Val::Num(2.0)]));
        assert_eq!(got[8], Val::Op("Tj"));
        assert_eq!(got[9], Val::Num(3.0));
        assert_eq!(got.len(), 10);
    }

    #[test]
    fn nested_parentheses_and_unterminated_input_end_cleanly() {
        assert_eq!(all(b"(a(b)c)"), vec![Val::Str(b"a(b)c".to_vec())]);
        assert_eq!(all(b"(abc"), vec![Val::Str(b"abc".to_vec())]);
        assert_eq!(all(b"[1 2"), vec![Val::Arr(vec![Val::Num(1.0), Val::Num(2.0)])]);
        assert_eq!(all(b"<< /A"), vec![Val::Dict(vec![Val::Name("A")])]);
        assert_eq!(all(b"}{)"), vec![]);
    }

    #[test]
    fn brackets_nested_without_end_do_not_run_out_of_stack() {
        let deep = vec![b'['; 200_000];
        let got = all(&deep);
        assert_eq!(got.len(), 1);
        let mut dicts = Vec::new();
        for _ in 0..100_000 {
            dicts.extend_from_slice(b"<<");
        }
        assert_eq!(all(&dicts).len(), 1);
    }
}
