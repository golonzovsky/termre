//! The document: its pages, objects and streams, over lopdf's object model.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub use lopdf::{Object, ObjectId};
use lopdf::Dictionary;

/// Something the file lacks or that cannot be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error;

pub type R<T> = Result<T, Error>;

/// A page as the tree lists it, with what it inherits from the nodes above.
pub struct PageInfo {
    pub id: ObjectId,
    pub inh_resources: Option<Object>,
    pub inh_mediabox: Option<Object>,
    pub inh_cropbox: Option<Object>,
    pub inh_rotate: Option<i64>,
}

pub struct Pdf {
    doc: lopdf::Document,
    pub pages: Vec<PageInfo>,
    /// What each colour profile read so far does to its colours, by the object that holds it.
    pub tones: RefCell<HashMap<usize, Vec<i32>>>,
    /// What each tint function sampled so far gives for one ink, by the function's object: the kind of the space
    /// its colours are in, then the 256 colours.
    pub tints: RefCell<HashMap<usize, Vec<u8>>>,
}

#[derive(Clone, Copy)]
pub struct Page<'a> {
    pub obj: &'a Object,
    pub res: Option<&'a Object>,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub rotate: i64,
}

/// What an object is, without what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Null,
    Bool(bool),
    Int,
    Real,
    Name,
    Str,
    Array,
    Dict,
    Stream,
    /// A reference, with its object number.
    Ref(u32),
}

/// A name without the slash some writers keep in front of it.
pub fn bare(s: &str) -> String {
    if s.starts_with('/') {
        s.replace('/', "")
    } else {
        s.to_string()
    }
}

/// The identity of an object, for what is kept about it.
pub fn key(o: &Object) -> usize {
    o as *const Object as usize
}

const MAX_STREAM: usize = 268_435_456;

impl Pdf {
    pub fn open(data: Vec<u8>) -> Option<Pdf> {
        let mut doc = lopdf::Document::load_mem(&data).ok()?;
        if doc.is_encrypted() {
            let _ = doc.decrypt("");
        }
        let mut p = Pdf { doc, pages: Vec::new(), tones: RefCell::new(HashMap::new()), tints: RefCell::new(HashMap::new()) };
        p.pages = p.collect_pages();
        Some(p)
    }

    fn collect_pages(&self) -> Vec<PageInfo> {
        let mut out = Vec::new();
        if let Some(root) = self.catalog() {
            if let Some(pages) = self.raw(root, "Pages") {
                let mut seen = HashSet::new();
                self.walk(pages, &Inherited::default(), 0, &mut seen, &mut out);
            }
        }
        if out.is_empty() {
            for (_, id) in self.doc.get_pages() {
                out.push(PageInfo { id, inh_resources: None, inh_mediabox: None, inh_cropbox: None, inh_rotate: None });
            }
        }
        out
    }

    fn walk(&self, node_ref: &Object, inh: &Inherited, depth: u32, seen: &mut HashSet<ObjectId>, out: &mut Vec<PageInfo>) {
        if depth > 64 || out.len() > 1_000_000 {
            return;
        }
        let id = match node_ref {
            Object::Reference(id) => *id,
            _ => return,
        };
        if !seen.insert(id) {
            return;
        }
        let Some(node) = self.resolve(node_ref) else { return };
        let Some(d) = dict_of(node) else { return };
        let mut here = inh.clone();
        for (k, slot) in [("Resources", 0), ("MediaBox", 1), ("CropBox", 2)] {
            if let Ok(v) = d.get(k.as_bytes()) {
                match slot {
                    0 => here.resources = Some(v.clone()),
                    1 => here.mediabox = Some(v.clone()),
                    _ => here.cropbox = Some(v.clone()),
                }
            }
        }
        if let Ok(r) = d.get(b"Rotate") {
            if let Some(v) = self.resolve(r) {
                here.rotate = Some(self.num(v) as i64);
            }
        }
        let kind = d.get(b"Type").ok().and_then(|t| t.as_name().ok()).unwrap_or(b"");
        let kids = d.get(b"Kids").ok().and_then(|k| self.resolve(k));
        if kind == b"Page" || (kids.is_none() && kind != b"Pages") {
            out.push(PageInfo { id, inh_resources: inh.resources.clone(), inh_mediabox: inh.mediabox.clone(), inh_cropbox: inh.cropbox.clone(), inh_rotate: inh.rotate });
            return;
        }
        if let Some(kids) = kids {
            for kid in self.items(kids) {
                self.walk(kid, &here, depth + 1, seen, out);
            }
        }
    }

    pub fn kind(&self, o: &Object) -> Kind {
        match o {
            Object::Null => Kind::Null,
            Object::Boolean(b) => Kind::Bool(*b),
            Object::Integer(_) => Kind::Int,
            Object::Real(_) => Kind::Real,
            Object::Name(_) => Kind::Name,
            Object::String(..) => Kind::Str,
            Object::Array(_) => Kind::Array,
            Object::Dictionary(_) => Kind::Dict,
            Object::Stream(_) => Kind::Stream,
            Object::Reference((num, _)) => Kind::Ref(*num),
        }
    }

    /// `key` of the trailer, resolved.
    pub fn trailer_get(&self, key: &str) -> Option<&Object> {
        self.resolve(self.doc.trailer.get(key.as_bytes()).ok()?)
    }

    pub fn catalog(&self) -> Option<&Object> {
        let root = self.doc.trailer.get(b"Root").ok()?;
        self.resolve(root)
    }

    /// The object numbered `id`, if the file has it.
    pub fn obj(&self, id: ObjectId) -> Option<&Object> {
        self.doc.get_object(id).ok()
    }

    /// What `o` stands for: the object behind a reference, or `o` itself; nothing for null or a missing object.
    pub fn resolve<'a>(&'a self, o: &'a Object) -> Option<&'a Object> {
        let mut cur = o;
        for _ in 0..32 {
            match cur {
                Object::Reference(id) => cur = self.doc.get_object(*id).ok()?,
                Object::Null => return None,
                _ => return Some(cur),
            }
        }
        None
    }

    /// `dict[key]` as written, not resolved; `dict` may be a stream.
    pub fn raw<'a>(&'a self, dict: &'a Object, key: &str) -> Option<&'a Object> {
        dict_of(dict)?.get(key.as_bytes()).ok()
    }

    /// `dict[key]`, resolved.
    pub fn get<'a>(&'a self, dict: &'a Object, key: &str) -> Option<&'a Object> {
        self.resolve(self.raw(dict, key)?)
    }

    /// How many entries `dict` has.
    pub fn entries(&self, dict: &Object) -> usize {
        dict_of(dict).map(|d| d.len()).unwrap_or(0)
    }

    /// What `raw` finds in `dict`, by name. A name that is not plain ASCII is left out: `raw` still finds it.
    pub fn names<'a>(&'a self, dict: &'a Object) -> HashMap<String, &'a Object> {
        let mut out = HashMap::new();
        if let Some(d) = dict_of(dict) {
            for (k, v) in d.iter() {
                if k.iter().all(|b| *b < 128) {
                    if let Ok(name) = std::str::from_utf8(k) {
                        out.entry(name.to_string()).or_insert(v);
                    }
                }
            }
        }
        out
    }

    /// What a dictionary holds, without the names.
    pub fn vals<'a>(&'a self, dict: &'a Object) -> Vec<&'a Object> {
        dict_of(dict).map(|d| d.iter().map(|(_, v)| v).collect()).unwrap_or_default()
    }

    /// The object number behind `dict[key]` when it is a reference, else 0.
    pub fn ref_num(&self, dict: &Object, key: &str) -> u32 {
        match self.raw(dict, key) {
            Some(Object::Reference((num, _))) => *num,
            _ => 0,
        }
    }

    /// The text of a name or a string.
    pub fn text(&self, o: &Object) -> String {
        match o {
            Object::Name(b) => String::from_utf8_lossy(b).into_owned(),
            Object::String(b, _) => String::from_utf8_lossy(b).into_owned(),
            _ => String::new(),
        }
    }

    pub fn num(&self, o: &Object) -> f64 {
        match o {
            Object::Integer(v) => *v as f64,
            Object::Real(v) => *v,
            _ => 0.0,
        }
    }

    /// The items of an array, not resolved.
    pub fn items<'a>(&'a self, o: &'a Object) -> &'a [Object] {
        match o {
            Object::Array(v) => v,
            _ => &[],
        }
    }

    pub fn nums(&self, o: &Object) -> Vec<f64> {
        self.items(o).iter().map(|it| self.resolve(it).map(|v| self.num(v)).unwrap_or(0.0)).collect()
    }

    pub fn num_of(&self, dict: &Object, key: &str, or: f64) -> f64 {
        match self.get(dict, key) {
            Some(v) => self.num(v),
            None => or,
        }
    }

    pub fn name_of(&self, dict: &Object, key: &str) -> String {
        match self.get(dict, key) {
            Some(v) => self.text(v),
            None => String::new(),
        }
    }

    /// Whether `dict[key]` is `true`.
    pub fn truth(&self, dict: &Object, key: &str) -> bool {
        matches!(self.get(dict, key), Some(Object::Boolean(true)))
    }

    /// The bytes of a string object.
    pub fn bytes<'a>(&'a self, o: &'a Object) -> &'a [u8] {
        match o {
            Object::String(b, _) => b,
            _ => &[],
        }
    }

    /// The data of a stream as it lies in the file.
    pub fn raw_stream<'a>(&'a self, o: &'a Object) -> &'a [u8] {
        match o {
            Object::Stream(s) => &s.content,
            _ => &[],
        }
    }

    /// The names of a stream's filters, in order.
    pub fn filter_names(&self, o: &Object) -> Vec<String> {
        let Some(f) = self.get(o, "Filter") else { return Vec::new() };
        if let Object::Name(_) = f {
            return vec![bare(&self.text(f))];
        }
        self.items(f).iter().filter_map(|it| self.resolve(it)).map(|v| bare(&self.text(v))).collect()
    }

    /// The parameters of the filter at `i`.
    fn parms_at<'a>(&'a self, o: &'a Object, i: usize) -> Option<&'a Object> {
        let p = self.get(o, "DecodeParms").or_else(|| self.get(o, "DP"))?;
        match p {
            Object::Array(items) => items.get(i).and_then(|v| self.resolve(v)),
            _ => {
                if i == 0 {
                    Some(p)
                } else {
                    None
                }
            }
        }
    }

    /// A stream's data with its standard filters undone; the data of a picture filter (DCT, CCITT, JBIG2, JPX) is
    /// left as it is for the picture decoders. Empty for an object that is not a stream.
    pub fn stream(&self, o: &Object) -> R<Vec<u8>> {
        let Object::Stream(s) = o else { return Ok(Vec::new()) };
        let filters = self.filter_names(o);
        let mut data: Vec<u8> = s.content.clone();
        for (i, f) in filters.iter().enumerate() {
            let parms = self.parms_at(o, i);
            let (pred, colors, bpc, cols, early) = match parms {
                Some(d) => (
                    self.num_of(d, "Predictor", 1.0) as u64,
                    self.num_of(d, "Colors", 1.0) as u64,
                    self.num_of(d, "BitsPerComponent", 8.0) as u64,
                    self.num_of(d, "Columns", 1.0) as u64,
                    self.num_of(d, "EarlyChange", 1.0) != 0.0,
                ),
                None => (1, 1, 8, 1, true),
            };
            data = match f.as_str() {
                "FlateDecode" | "Fl" => unpredict(inflate(&data)?, pred, colors, bpc, cols),
                "LZWDecode" | "LZW" => unpredict(lzw(&data, early)?, pred, colors, bpc, cols),
                "ASCIIHexDecode" | "AHx" => ascii_hex(&data),
                "ASCII85Decode" | "A85" => ascii85(&data),
                "RunLengthDecode" | "RL" => run_length(&data)?,
                "Crypt" => data,
                "DCTDecode" | "DCT" | "CCITTFaxDecode" | "CCF" | "JBIG2Decode" | "JPXDecode" => break,
                _ => return Err(Error),
            };
        }
        Ok(data)
    }

    pub fn page(&self, n: usize) -> R<Page<'_>> {
        let info = self.pages.get(n).ok_or(Error)?;
        let obj = self.obj(info.id).ok_or(Error)?;
        let mut res = self.get(obj, "Resources");
        if res.is_none() {
            res = info.inh_resources.as_ref().and_then(|r| self.resolve(r));
        }
        let media = match self.get(obj, "MediaBox") {
            Some(b) => self.nums(b),
            None => info.inh_mediabox.as_ref().and_then(|b| self.resolve(b)).map(|r| self.nums(r)).unwrap_or_default(),
        };
        let crop = match self.get(obj, "CropBox") {
            Some(b) => self.nums(b),
            None => info.inh_cropbox.as_ref().and_then(|b| self.resolve(b)).map(|r| self.nums(r)).unwrap_or_default(),
        };
        let mut b: Vec<f64> = if media.len() == 4 { media } else { vec![0.0, 0.0, 612.0, 792.0] };
        if crop.len() == 4 {
            b = vec![b[0].max(crop[0]), b[1].max(crop[1]), b[2].min(crop[2]), b[3].min(crop[3])];
        }
        let rotate = match self.get(obj, "Rotate") {
            Some(r) => self.num(r) as i64,
            None => info.inh_rotate.unwrap_or(0),
        };
        Ok(Page { obj, res, x0: b[0], y0: b[1], x1: b[2], y1: b[3], rotate })
    }

    /// The content streams of a page, one after another.
    pub fn contents(&self, page: Page<'_>) -> R<Vec<u8>> {
        let mut out = Vec::new();
        let Some(c) = self.get(page.obj, "Contents") else { return Ok(out) };
        if let Object::Stream(_) = c {
            return self.stream(c);
        }
        for it in self.items(c) {
            if let Some(s) = self.resolve(it) {
                out.extend_from_slice(&self.stream(s)?);
                out.push(10);
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Default)]
struct Inherited {
    resources: Option<Object>,
    mediabox: Option<Object>,
    cropbox: Option<Object>,
    rotate: Option<i64>,
}

/// The dictionary of a dictionary or a stream.
fn dict_of(o: &Object) -> Option<&Dictionary> {
    match o {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Inflates `d`, with a zlib header when `zlib`; what was decoded before the data went wrong, and whether it ended well.
pub fn inflate_prefix(d: &[u8], zlib: bool) -> (Vec<u8>, bool) {
    use miniz_oxide::inflate::core::{decompress, inflate_flags, DecompressorOxide};
    use miniz_oxide::inflate::TINFLStatus;
    let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF | inflate_flags::TINFL_FLAG_IGNORE_ADLER32 | if zlib { inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER } else { 0 };
    let mut out: Vec<u8> = vec![0; d.len().saturating_mul(4).clamp(4096, MAX_STREAM)];
    let mut state = Box::<DecompressorOxide>::default();
    let mut input = d;
    let mut at = 0;
    loop {
        let (status, used, made) = decompress(&mut state, input, &mut out, at, flags);
        at += made;
        match status {
            TINFLStatus::Done => {
                out.truncate(at);
                return (out, true);
            }
            TINFLStatus::HasMoreOutput if used <= input.len() && out.len() < MAX_STREAM => {
                input = &input[used..];
                let larger = out.len().saturating_mul(2).min(MAX_STREAM);
                out.resize(larger, 0);
            }
            _ => {
                out.truncate(at);
                return (out, false);
            }
        }
    }
}

fn inflate(d: &[u8]) -> R<Vec<u8>> {
    let mut at = 0;
    while at < d.len() && crate::lex::is_ws(d[at]) {
        at += 1;
    }
    let d = &d[at..];
    let (out, ok) = inflate_prefix(d, true);
    if ok || !out.is_empty() {
        return Ok(out);
    }
    // Old Acrobat writes a zlib header that declares a smaller window than the data uses.
    if d.len() < 3 {
        return Err(Error);
    }
    let (out, ok) = inflate_prefix(&d[2..], false);
    if ok || !out.is_empty() {
        Ok(out)
    } else {
        Err(Error)
    }
}

fn lzw(d: &[u8], early: bool) -> R<Vec<u8>> {
    let mut dec = if early { weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8) } else { weezl::decode::Decoder::new(weezl::BitOrder::Msb, 8) };
    let mut out = Vec::new();
    let r = dec.into_stream(&mut out).decode_all(d);
    if out.is_empty() && r.status.is_err() {
        return Err(Error);
    }
    Ok(out)
}

fn ascii_hex(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() / 2);
    let mut hi: i32 = -1;
    for &c in d {
        if c == b'>' {
            break;
        }
        let h = match c {
            b'0'..=b'9' => (c - b'0') as i32,
            b'a'..=b'f' => (c - b'a') as i32 + 10,
            b'A'..=b'F' => (c - b'A') as i32 + 10,
            _ => continue,
        };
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

fn ascii85(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() * 4 / 5);
    let mut group = [0u32; 5];
    let mut n = 0;
    let mut at = 0;
    if d.starts_with(b"<~") {
        at = 2;
    }
    while at < d.len() {
        let c = d[at];
        at += 1;
        if c == b'~' {
            break;
        }
        if crate::lex::is_ws(c) {
            continue;
        }
        if c == b'z' && n == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&c) {
            continue;
        }
        group[n] = (c - b'!') as u32;
        n += 1;
        if n == 5 {
            let mut v: u32 = 0;
            for g in group {
                v = v.wrapping_mul(85).wrapping_add(g);
            }
            out.extend_from_slice(&v.to_be_bytes());
            n = 0;
        }
    }
    if n > 0 {
        for k in n..5 {
            group[k] = 84;
        }
        let mut v: u32 = 0;
        for g in group {
            v = v.wrapping_mul(85).wrapping_add(g);
        }
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

fn run_length(d: &[u8]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < d.len() {
        let l = d[at] as usize;
        at += 1;
        if l == 128 {
            break;
        }
        if l < 128 {
            let end = (at + l + 1).min(d.len());
            out.extend_from_slice(&d[at..end]);
            at = end;
        } else {
            if at >= d.len() {
                break;
            }
            out.extend(std::iter::repeat(d[at]).take(257 - l));
            at += 1;
        }
        if out.len() > MAX_STREAM {
            return Err(Error);
        }
    }
    Ok(out)
}

fn paeth(a: u32, b: u32, c: u32) -> u32 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[inline(always)]
fn nearest(a: u8, b: u8, c: u8) -> u8 {
    let (da, db) = (b as i16 - c as i16, a as i16 - c as i16);
    let (pa, pb, pc) = (da.abs(), db.abs(), (da + db).abs());
    let mut out = a;
    let mut least = pa;
    if pb < least {
        least = pb;
        out = b;
    }
    if pc < least {
        out = c;
    }
    out
}

/// One row of filter `ft` undone for samples `N` bytes apart, each byte of a sample on its own so the bytes do not wait
/// for one another.
#[inline(always)]
fn undo_row<const N: usize>(ft: u8, cur: &mut [u8], prev: &[u8]) {
    let mut a = [0u8; N];
    let mut c = [0u8; N];
    for (x, b) in cur.chunks_exact_mut(N).zip(prev.chunks_exact(N)) {
        for k in 0..N {
            let add = match ft {
                1 => a[k],
                3 => ((a[k] as u16 + b[k] as u16) / 2) as u8,
                _ => nearest(a[k], b[k], c[k]),
            };
            let v = x[k].wrapping_add(add);
            x[k] = v;
            a[k] = v;
            c[k] = b[k];
        }
    }
}

pub fn unpredict(mut d: Vec<u8>, pred: u64, colors: u64, bpc: u64, cols: u64) -> Vec<u8> {
    if pred < 2 {
        return d;
    }
    let bpp = ((colors * bpc + 7) / 8).max(1) as usize;
    let row = ((colors * bpc * cols + 7) / 8) as usize;
    if row == 0 {
        return d;
    }
    if pred == 2 {
        if bpc != 8 {
            return d;
        }
        for line in d.chunks_mut(row) {
            for i in bpp..line.len() {
                line[i] = line[i].wrapping_add(line[i - bpp]);
            }
        }
        return d;
    }
    // Each row is moved down over its filter byte and undone where it lands, against the row before it.
    let rows = d.len() / (row + 1);
    let none = vec![0u8; row];
    for y in 0..rows {
        let at = y * (row + 1);
        let ft = d[at];
        let base = y * row;
        d.copy_within(at + 1..at + 1 + row, base);
        let (done, rest) = d.split_at_mut(base);
        let cur = &mut rest[..row];
        let prev: &[u8] = if y > 0 { &done[base - row..] } else { &none };
        let head = bpp.min(row);
        if matches!(ft, 1 | 3 | 4) && row % bpp == 0 && bpp <= 4 {
            match bpp {
                1 => undo_row::<1>(ft, cur, prev),
                2 => undo_row::<2>(ft, cur, prev),
                3 => undo_row::<3>(ft, cur, prev),
                _ => undo_row::<4>(ft, cur, prev),
            }
            continue;
        }
        match ft {
            1 => {
                for i in bpp..row {
                    cur[i] = cur[i].wrapping_add(cur[i - bpp]);
                }
            }
            2 => {
                for (c, p) in cur.iter_mut().zip(prev) {
                    *c = c.wrapping_add(*p);
                }
            }
            3 => {
                for i in 0..head {
                    cur[i] = cur[i].wrapping_add(prev[i] / 2);
                }
                for i in bpp..row {
                    cur[i] = cur[i].wrapping_add(((cur[i - bpp] as u32 + prev[i] as u32) / 2) as u8);
                }
            }
            4 => {
                for i in 0..head {
                    cur[i] = cur[i].wrapping_add(prev[i]);
                }
                for i in bpp..row {
                    cur[i] = cur[i].wrapping_add(paeth(cur[i - bpp] as u32, prev[i] as u32, prev[i - bpp] as u32) as u8);
                }
            }
            _ => {}
        }
    }
    d.truncate(rows * row);
    d
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A stream object holding `data`, with `dict` beside its length.
    pub fn stream_of(dict: &str, data: &[u8]) -> Vec<u8> {
        let mut out = format!("<< {} /Length {} >>\nstream\n", dict, data.len()).into_bytes();
        out.extend_from_slice(data);
        out.extend_from_slice(b"\nendstream");
        out
    }

    /// A PDF of one page, `w` by `h` points, that draws `content`, with the page's `resources`; `more` are objects 5 and up.
    pub fn page_pdf_of(w: &str, h: &str, content: &[u8], resources: &str, more: &[Vec<u8>]) -> Vec<u8> {
        let mut objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents 4 0 R /Resources << {} >> >>", w, h, resources).into_bytes(),
            stream_of("", content),
        ];
        objs.extend(more.iter().cloned());
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for a in at {
            out.extend_from_slice(format!("{:010} 00000 n \n", a).as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", objs.len() + 1, xref).as_bytes());
        out
    }

    pub fn page_pdf_with(w: &str, h: &str, content: &str, resources: &str, more: &[&str]) -> Vec<u8> {
        let rest: Vec<Vec<u8>> = more.iter().map(|m| m.as_bytes().to_vec()).collect();
        page_pdf_of(w, h, content.as_bytes(), resources, &rest)
    }

    pub fn page_pdf(w: &str, h: &str, content: &str) -> Vec<u8> {
        page_pdf_with(w, h, content, "", &[])
    }

    #[test]
    fn a_page_has_its_box_resources_and_contents() {
        let pdf = page_pdf_with("200", "300", "0 0 1 rg 0 0 10 10 re f", "/Font << >>", &[]);
        let p = Pdf::open(pdf).unwrap();
        assert_eq!(p.pages.len(), 1);
        let pg = p.page(0).unwrap();
        assert_eq!((pg.x0, pg.y0, pg.x1, pg.y1, pg.rotate), (0.0, 0.0, 200.0, 300.0, 0));
        assert!(pg.res.is_some());
        assert_eq!(p.contents(pg).unwrap(), b"0 0 1 rg 0 0 10 10 re f");
        assert!(p.page(1).is_err());
    }

    #[test]
    fn standard_filters_are_undone_and_picture_filters_left() {
        let raw = b"hello hello hello hello";
        let z = miniz_oxide::deflate::compress_to_vec_zlib(raw, 6);
        let mut hex = String::new();
        for b in &z {
            hex.push_str(&format!("{:02x}", b));
        }
        hex.push('>');
        let obj = stream_of("/Filter [/ASCIIHexDecode /FlateDecode]", hex.as_bytes());
        let pdf = page_pdf_of("10", "10", b"", "", &[obj.clone(), stream_of("/Filter /DCTDecode", b"\xff\xd8jpeg")]);
        let p = Pdf::open(pdf).unwrap();
        let s = p.obj((5, 0)).unwrap();
        assert_eq!(p.stream(s).unwrap(), raw);
        let j = p.obj((6, 0)).unwrap();
        assert_eq!(p.stream(j).unwrap(), b"\xff\xd8jpeg");
        assert_eq!(p.filter_names(j), vec!["DCTDecode".to_string()]);
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo80~>"), b"Hello World!");
        assert_eq!(run_length(b"\x02abc\xfez\x80").unwrap(), b"abczzz");
    }

    /// The rows undone one sample at a time, to hold the quick way against.
    fn unpredict_plain(d: &[u8], colors: u64, bpc: u64, cols: u64) -> Vec<u8> {
        let bpp = ((colors * bpc + 7) / 8).max(1) as usize;
        let row = ((colors * bpc * cols + 7) / 8) as usize;
        let mut out: Vec<u8> = Vec::new();
        let (mut at, mut y) = (0, 0);
        while at + 1 + row <= d.len() {
            let base = y * row;
            for i in 0..row {
                let x = d[at + 1 + i] as u32;
                let a = if i >= bpp { out[base + i - bpp] as u32 } else { 0 };
                let b = if y > 0 { out[base - row + i] as u32 } else { 0 };
                let c = if y > 0 && i >= bpp { out[base - row + i - bpp] as u32 } else { 0 };
                let v = match d[at] {
                    1 => x + a,
                    2 => x + b,
                    3 => x + (a + b) / 2,
                    4 => x + paeth(a, b, c),
                    _ => x,
                };
                out.push((v & 255) as u8);
            }
            at += 1 + row;
            y += 1;
        }
        out
    }

    #[test]
    fn rows_are_undone_the_same_in_place_as_one_sample_at_a_time() {
        let mut seed = 0x2545f491u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for (colors, bpc, cols) in [(1u64, 8u64, 7u64), (3, 8, 5), (4, 8, 6), (1, 1, 19), (3, 16, 4), (1, 8, 1), (5, 8, 2)] {
            let row = ((colors * bpc * cols + 7) / 8) as usize;
            for rows in [1usize, 2, 9] {
                for cut in [0usize, 3] {
                    let mut d = Vec::new();
                    for _ in 0..rows {
                        d.push((next() % 6) as u8);
                        d.extend((0..row).map(|_| next() as u8));
                    }
                    d.truncate(d.len() - cut.min(d.len()));
                    assert_eq!(unpredict(d.clone(), 15, colors, bpc, cols), unpredict_plain(&d, colors, bpc, cols), "{colors} {bpc} {cols} {rows} {cut}");
                }
            }
        }
    }

    #[test]
    fn predictors_undo_png_and_tiff_rows() {
        let up = unpredict(vec![0, 1, 2, 3, 2, 1, 1, 1], 12, 1, 8, 3);
        assert_eq!(up, vec![1, 2, 3, 2, 3, 4]);
        let sub = unpredict(vec![1, 1, 1, 1, 1, 5, 1, 1], 12, 1, 8, 3);
        assert_eq!(sub, vec![1, 2, 3, 5, 6, 7]);
        let tiff = unpredict(vec![1, 1, 1, 10, 1, 1], 2, 1, 8, 3);
        assert_eq!(tiff, vec![1, 2, 3, 10, 11, 12]);
        let paeth_row = unpredict(vec![0, 1, 2, 3, 4, 1, 1, 1], 12, 1, 8, 3);
        assert_eq!(paeth_row, vec![1, 2, 3, 2, 3, 4]);
    }

    #[test]
    fn a_damaged_flate_stream_gives_what_it_has() {
        let raw: Vec<u8> = (0..4000u32).map(|i| (i % 251) as u8).collect();
        let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        let cut = &z[..z.len() * 2 / 3];
        let got = inflate(cut).unwrap();
        assert!(!got.is_empty() && got.len() < raw.len());
        assert_eq!(&raw[..got.len()], &got[..]);
        let far: Vec<u8> = (0..3000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).chain((0..3000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)).collect();
        let mut small_window = miniz_oxide::deflate::compress_to_vec_zlib(&far, 6);
        small_window[0] = 0x08;
        small_window[1] = 0x1d;
        assert_eq!(inflate(&small_window).unwrap(), far);
    }
}
