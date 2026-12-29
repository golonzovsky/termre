//! Loading a PDF font: simple, composite and Type 3, with its widths, its encoding and what its codes read as.
use crate::cff::{cff_as_otf, cff_info, cff_pass_over, cff_strings, Accented, CffInfo, CffStrings};
use crate::doc::{bare, Kind, Object, Pdf, R};
use crate::names::{encoding_names, glyph_unicode};
use crate::raster::PathBuilder;
use crate::text::{parse_to_unicode, push_expanded};
use crate::type1::{type1_open, Type1};
use owned_ttf_parser::{AsFaceRef, OwnedFace};
use std::collections::HashMap;
use std::sync::OnceLock;

const MAP_PLAIN: u8 = 0;
const MAP_SYMBOL: u8 = 1;
const MAP_MAC_ROMAN: u8 = 4;
const MAP_ASCII: u8 = 5;

/// Platform and encoding of the character maps a face may be read through, best first; 0xffff is any encoding.
const WANTED: [(u32, u32); 10] = [(3, 10), (0, 6), (0, 4), (3, 1), (0, 3), (0, 2), (0, 1), (0, 0), (1, 0), (1, 0xffff)];

/// Characters above ASCII and the code Mac Roman gives them.
const MAC_ROMAN: [(u16, u8); 128] = [
    (160, 202),
    (161, 193),
    (162, 162),
    (163, 163),
    (165, 180),
    (167, 164),
    (168, 172),
    (169, 169),
    (170, 187),
    (171, 199),
    (172, 194),
    (174, 168),
    (175, 248),
    (176, 161),
    (177, 177),
    (180, 171),
    (181, 181),
    (182, 166),
    (183, 225),
    (184, 252),
    (186, 188),
    (187, 200),
    (191, 192),
    (192, 203),
    (193, 231),
    (194, 229),
    (195, 204),
    (196, 128),
    (197, 129),
    (198, 174),
    (199, 130),
    (200, 233),
    (201, 131),
    (202, 230),
    (203, 232),
    (204, 237),
    (205, 234),
    (206, 235),
    (207, 236),
    (209, 132),
    (210, 241),
    (211, 238),
    (212, 239),
    (213, 205),
    (214, 133),
    (216, 175),
    (217, 244),
    (218, 242),
    (219, 243),
    (220, 134),
    (223, 167),
    (224, 136),
    (225, 135),
    (226, 137),
    (227, 139),
    (228, 138),
    (229, 140),
    (230, 190),
    (231, 141),
    (232, 143),
    (233, 142),
    (234, 144),
    (235, 145),
    (236, 147),
    (237, 146),
    (238, 148),
    (239, 149),
    (241, 150),
    (242, 152),
    (243, 151),
    (244, 153),
    (245, 155),
    (246, 154),
    (247, 214),
    (248, 191),
    (249, 157),
    (250, 156),
    (251, 158),
    (252, 159),
    (255, 216),
    (305, 245),
    (338, 206),
    (339, 207),
    (376, 217),
    (402, 196),
    (710, 246),
    (711, 255),
    (728, 249),
    (729, 250),
    (730, 251),
    (731, 254),
    (732, 247),
    (733, 253),
    (937, 189),
    (960, 185),
    (8211, 208),
    (8212, 209),
    (8216, 212),
    (8217, 213),
    (8218, 226),
    (8220, 210),
    (8221, 211),
    (8222, 227),
    (8224, 160),
    (8225, 224),
    (8226, 165),
    (8230, 201),
    (8240, 228),
    (8249, 220),
    (8250, 221),
    (8260, 218),
    (8364, 219),
    (8482, 170),
    (8706, 182),
    (8710, 198),
    (8719, 184),
    (8721, 183),
    (8730, 195),
    (8734, 176),
    (8747, 186),
    (8776, 197),
    (8800, 173),
    (8804, 178),
    (8805, 179),
    (9674, 215),
    (63743, 240),
    (64257, 222),
    (64258, 223),
];

/// An OpenType, TrueType or wrapped CFF face.
pub struct Loaded {
    face: OwnedFace,
    /// Which subtable of `cmap` characters are looked up in, and how.
    cmap: Option<(u16, u8)>,
    /// How many glyphs `hmtx` gives an advance of their own, how many it covers, and the advance when it covers none.
    long: usize,
    bearings: usize,
    default: u32,
    /// Where a CFF face has its table and its charstrings, and the face mended once a glyph needed it.
    cff: Option<(usize, usize, CffStrings)>,
    mended: OnceLock<Mended>,
}

/// A CFF face after `cff_pass_over`, with its accented letters.
struct Mended {
    face: Option<OwnedFace>,
    accented: Vec<Accented>,
}

fn draw(face: &ttf_parser::Face, gid: u32, by: (f32, f32), pb: &mut PathBuilder) -> bool {
    u16::try_from(gid).is_ok_and(|g| face.outline_glyph(ttf_parser::GlyphId(g), &mut Pen { pb, by, moved: None }).is_some())
}

/// Takes what ttf-parser draws. A contour begins at its first line or curve, so that a glyph that only moves the pen
/// stays empty, as it is to Blood's font reader, and has no dot when stroked.
struct Pen<'p> {
    pb: &'p mut PathBuilder,
    by: (f32, f32),
    moved: Option<(f32, f32)>,
}

impl Pen<'_> {
    fn begin(&mut self) {
        if let Some((x, y)) = self.moved.take() {
            self.pb.move_to(x, y);
        }
    }
}

impl ttf_parser::OutlineBuilder for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.moved = Some((x + self.by.0, y + self.by.1));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.begin();
        self.pb.line_to(x + self.by.0, y + self.by.1);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.begin();
        self.pb.quad_to(x1 + self.by.0, y1 + self.by.1, x + self.by.0, y + self.by.1);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.begin();
        self.pb
            .cubic_to(x1 + self.by.0, y1 + self.by.1, x2 + self.by.0, y2 + self.by.1, x + self.by.0, y + self.by.1);
    }
    fn close(&mut self) {
        if self.moved.is_none() {
            self.pb.close();
        }
    }
}

fn be16(d: &[u8], at: usize) -> u32 {
    match d.get(at..at + 2) {
        Some(b) => (b[0] as u32) << 8 | b[1] as u32,
        None => 0,
    }
}

fn be32(d: &[u8], at: usize) -> u32 {
    be16(d, at) << 16 | be16(d, at + 2)
}

/// The record of a `cmap` table for a platform and encoding, when its subtable lies inside the table.
fn find_subtable(d: &[u8], platform: u32, encoding: u32) -> Option<u16> {
    let mut lo: usize = 0;
    let mut hi = be16(d, 2) as usize;
    while lo < hi {
        let mid = (lo + hi - 1) >> 1;
        let e = 4 + mid * 8;
        let p = be16(d, e);
        let c = be16(d, e + 2);
        if platform < p || (platform == p && encoding != 0xffff && encoding < c) {
            hi = mid;
        } else if platform > p || (encoding != 0xffff && encoding > c) {
            lo = mid + 1;
        } else {
            let at = be32(d, e + 4) as usize;
            return if at != 0 && at < d.len() { Some(mid as u16) } else { None };
        }
    }
    None
}

/// The one character map a face is read through: a symbol map before any other, as text shapers choose.
fn find_cmap(d: &[u8], os2: &[u8]) -> Option<(u16, u8)> {
    if let Some(i) = find_subtable(d, 3, 0) {
        let page = if be16(os2, 0) == 0 { be16(os2, 62) & 0xff00 } else { 0 };
        return Some((i, if page == 0 { MAP_SYMBOL } else { MAP_PLAIN }));
    }
    for (platform, encoding) in WANTED {
        if let Some(i) = find_subtable(d, platform, encoding) {
            let how = if platform != 1 {
                MAP_PLAIN
            } else if encoding == 0 {
                MAP_MAC_ROMAN
            } else {
                MAP_ASCII
            };
            return Some((i, how));
        }
    }
    None
}

/// Where a table lies in the file: the first of that name with something in it, as Blood's font reader takes it.
fn table_span(raw: &ttf_parser::RawFace, tag: &[u8; 4]) -> Option<(usize, usize)> {
    let tag = ttf_parser::Tag::from_bytes(tag);
    for r in raw.table_records {
        let from = r.offset as usize;
        if r.tag == tag && from < raw.data.len() {
            let n = (r.length as usize).min(raw.data.len() - from);
            if n != 0 {
                return Some((from, from + n));
            }
        }
    }
    None
}

impl Loaded {
    pub(crate) fn face(&self) -> &ttf_parser::Face<'_> {
        self.face.as_face_ref()
    }

    /// The bytes of a table, cut to what the file holds; none when the face has no such table or an empty one.
    pub fn table(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        let raw = self.face().raw_face();
        let (from, to) = table_span(raw, tag)?;
        Some(&raw.data[from..to])
    }

    pub fn units_per_em(&self) -> f32 {
        self.face().units_per_em() as f32
    }

    /// The glyph of a character in the face's own character map; 0 when it has none.
    pub fn glyph(&self, unicode: u32) -> u32 {
        let Some((index, how)) = self.cmap else { return 0 };
        let Some(sub) = self
            .table(b"cmap")
            .and_then(ttf_parser::cmap::Table::parse)
            .and_then(|t| t.subtables.get(index))
        else {
            return 0;
        };
        let at = |u: u32| sub.glyph_index(u).map_or(0, |g| g.0 as u32);
        if how == MAP_PLAIN {
            return at(unicode);
        }
        if how == MAP_ASCII || how == MAP_MAC_ROMAN {
            let g = if unicode < 128 { at(unicode) } else { 0 };
            if g != 0 || how == MAP_ASCII || unicode < 128 {
                return g;
            }
            return MAC_ROMAN.iter().find(|pair| pair.0 as u32 == unicode).map_or(0, |pair| at(pair.1 as u32));
        }
        let g = at(unicode);
        if g != 0 || unicode > 255 {
            return g;
        }
        at(0xf000 + unicode)
    }

    /// The glyph's advance in the face's units.
    pub fn advance(&self, gid: u32) -> f32 {
        let g = gid as usize;
        if g < self.bearings {
            return be16(self.table(b"hmtx").unwrap_or(&[]), g.min(self.long - 1) * 4) as f32;
        }
        if self.bearings == 0 {
            self.default as f32
        } else {
            0.0
        }
    }

    /// Appends the glyph's outline in the face's units, y up; false, with nothing appended, when it has none.
    /// True also for a glyph with nothing to draw, which appends nothing.
    pub fn outline(&self, gid: u32, pb: &mut PathBuilder) -> bool {
        let mut own = PathBuilder::new();
        if !draw(self.face(), gid, (self.glyf_shift(gid), 0.0), &mut own) {
            own.clear();
            if !self.unread(gid, &mut own) {
                return false;
            }
        }
        if let Some(path) = own.finish() {
            pb.push_path(&path);
        }
        true
    }

    /// A glyph ttf-parser gave nothing for, which it does both for one it cannot read and for one that is blank.
    /// Blood's font reader tells the two apart and reads more: true for a blank glyph, and for one drawn here after
    /// all, from the face made readable or, an accented letter, from its two glyphs, neither of which may be an
    /// accented letter itself.
    fn unread(&self, gid: u32, pb: &mut PathBuilder) -> bool {
        let Some((from, to, strings)) = self.cff else { return self.blank_glyf(gid) };
        let data = self.face().raw_face().data;
        let seen = strings.seen(&data[from..to], gid);
        if !seen.passed && !seen.accented {
            return seen.blank;
        }
        let m = self.mended.get_or_init(|| {
            let mut bytes = data.to_vec();
            let accented = cff_pass_over(&mut bytes[from..to]);
            Mended {
                face: OwnedFace::from_vec(bytes, 0).ok(),
                accented,
            }
        });
        let Some(face) = m.face.as_ref().map(|f| f.as_face_ref()) else { return false };
        let part = |g: u32, by: (f32, f32), pb: &mut PathBuilder| g != 0 && !m.accented.iter().any(|a| a.glyph == g) && draw(face, g, by, pb);
        match m.accented.iter().find(|a| a.glyph == gid) {
            Some(a) => part(a.base, (0.0, 0.0), pb) && part(a.accent, a.by, pb),
            None => draw(face, gid, (0.0, 0.0), pb) || seen.blank,
        }
    }

    /// The bytes of a glyph of a TrueType face, empty when it has no outline; none past the last glyph.
    fn glyf_bytes(&self, gid: u32) -> Option<&[u8]> {
        let (head, loca) = (self.table(b"head")?, self.table(b"loca")?);
        let glyf = self.table(b"glyf").unwrap_or(&[]);
        if be16(head, 50) > 1 || be16(head, 52) > 1 {
            return None;
        }
        let (i, wide) = (gid as usize, be16(head, 50) == 1);
        let count = (loca.len() / if wide { 4 } else { 2 }).max(1) - 1;
        if i >= count.min(be16(self.table(b"maxp").unwrap_or(&[]), 4) as usize) {
            return None;
        }
        let (a, b) = if wide {
            (be32(loca, i * 4) as usize, be32(loca, i * 4 + 4) as usize)
        } else {
            (be16(loca, i * 2) as usize * 2, be16(loca, i * 2 + 2) as usize * 2)
        };
        Some(if a > b || b > glyf.len() { &glyf[0..0] } else { &glyf[a..b] })
    }

    /// Whether a glyph of a TrueType face has nothing to draw: no bytes, no contours, or only other glyphs put together.
    fn blank_glyf(&self, gid: u32) -> bool {
        self.glyf_bytes(gid).is_some_and(|d| be16(d, 0) as u16 as i16 <= 0)
    }

    /// How far to the right of where its points have it a TrueType glyph is drawn: its outline starts at the left
    /// bearing `hmtx` gives it, whatever the points say. Fonts cut down to the glyphs a document uses often have every
    /// outline begin at 0 and tell only in `hmtx` where it belongs; FreeType moves the glyph as a whole, also one put
    /// together from others, and so is it done here.
    fn glyf_shift(&self, gid: u32) -> f32 {
        let Some(d) = self.glyf_bytes(gid).filter(|d| d.len() >= 10) else {
            return 0.0;
        };
        let (g, hmtx) = (gid as usize, self.table(b"hmtx").unwrap_or(&[]));
        let bearing = if g < self.long {
            be16(hmtx, g * 4 + 2)
        } else if g < self.bearings {
            be16(hmtx, self.long * 4 + (g - self.long) * 2)
        } else {
            0
        };
        (bearing as u16 as i16 as i32 - be16(d, 2) as u16 as i16 as i32) as f32
    }
}

pub struct Font<'a> {
    pub loaded: Option<Loaded>,
    pub composite: bool,
    pub units: f32,
    pub gids: Vec<u32>,
    pub widths: Vec<f64>,
    pub cid_w: HashMap<u32, f64>,
    pub dw: f64,
    pub cid_gid: Vec<u32>,
    pub type3: bool,
    pub procs: Vec<Option<&'a Object>>,
    pub matrix: [f64; 6],
    pub res: Option<&'a Object>,
    pub t1: Option<Type1>,
    pub uni: Vec<u32>,
    pub to_uni: HashMap<u32, Vec<u32>>,
    pub name: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    /// The number the glyph cache knows the font by; 0 when its glyphs are drawn as outlines each time.
    pub gface: u32,
}

impl<'a> Font<'a> {
    fn empty() -> Font<'a> {
        Font {
            loaded: None,
            composite: false,
            units: 1000.0,
            gids: Vec::new(),
            widths: Vec::new(),
            cid_w: HashMap::new(),
            dw: 1.0,
            cid_gid: Vec::new(),
            type3: false,
            procs: Vec::new(),
            matrix: [0.001, 0.0, 0.0, 0.001, 0.0, 0.0],
            res: None,
            t1: None,
            uni: Vec::new(),
            to_uni: HashMap::new(),
            name: String::new(),
            bold: false,
            italic: false,
            mono: false,
            gface: 0,
        }
    }

    /// Appends the text character code `code` stands for; U+FFFD when the font does not say.
    pub fn codes(&self, code: u32, out: &mut Vec<u32>) {
        if let Some(v) = self.to_uni.get(&code) {
            for &u in v {
                push_expanded(out, u);
            }
            return;
        }
        let c = (code & 255) as usize;
        if !self.composite && c < self.uni.len() && self.uni[c] != 0 {
            push_expanded(out, self.uni[c]);
            return;
        }
        out.push(0xfffd);
    }

    /// The glyph and the advance in text space for a character code.
    pub fn lookup(&self, code: u32) -> (u32, f64) {
        if self.composite {
            let w = self.cid_w.get(&code).copied().unwrap_or(self.dw);
            let g = if self.cid_gid.is_empty() {
                code
            } else {
                self.cid_gid.get(code as usize).copied().unwrap_or(0)
            };
            return (g, w);
        }
        let c = (code & 255) as usize;
        (self.gids.get(c).copied().unwrap_or(0), self.widths.get(c).copied().unwrap_or(0.0))
    }
}

/// Runs `put` for each name of an encoding's `/Differences` with the code it is given.
fn each_difference(p: &Pdf, diffs: &[Object], mut put: impl FnMut(usize, String)) {
    let mut code: u64 = 0;
    for it in diffs {
        let Some(v) = p.resolve(it) else { continue };
        if p.kind(v) == Kind::Name {
            if code < 256 {
                put(code as usize, bare(&p.text(v)));
            }
            code = code.saturating_add(1);
        } else {
            code = p.num(v) as u64;
        }
    }
}

/// What each code of a simple font reads as, from its encoding's glyph names.
fn unicode_table(p: &Pdf, base: &[&str], own: &[String], diffs: &[Object]) -> Vec<u32> {
    let mut out: Vec<u32> = vec![0; 256];
    for (k, u) in out.iter_mut().enumerate() {
        let name = if base.len() == 256 {
            base[k]
        } else if own.len() == 256 {
            own[k].as_str()
        } else {
            ""
        };
        if !name.is_empty() && name != ".notdef" {
            *u = glyph_unicode(name);
        }
    }
    each_difference(p, diffs, |code, name| out[code] = glyph_unicode(&name));
    out
}

pub(crate) fn open_face(bytes: Vec<u8>) -> Option<Loaded> {
    let face = OwnedFace::from_vec(bytes, 0).ok()?;
    let raw = face.as_face_ref().raw_face();
    let cff = table_span(raw, b"CFF ").and_then(|(from, to)| Some((from, to, cff_strings(&raw.data[from..to])?)));
    let mut l = Loaded {
        face,
        cmap: None,
        long: 0,
        bearings: 0,
        default: 0,
        cff,
        mended: OnceLock::new(),
    };
    l.cmap = find_cmap(l.table(b"cmap").unwrap_or(&[]), l.table(b"OS/2").unwrap_or(&[]));
    let hmtx = l.table(b"hmtx").map_or(0, |m| m.len());
    let long = (be16(l.table(b"hhea").unwrap_or(&[]), 34) as usize).min(hmtx / 4);
    let rest = hmtx - long * 4;
    let mut bearings = (be16(l.table(b"maxp").unwrap_or(&[]), 4) as usize).max(long);
    if (bearings - long) * 2 > rest {
        bearings = long + rest / 2;
    }
    if long == 0 {
        bearings = 0;
    }
    l.long = long;
    l.bearings = bearings;
    l.default = l.face().units_per_em() as u32 / 2;
    Some(l)
}

fn font_file(p: &Pdf, fd: &Object, key: &str) -> R<Vec<u8>> {
    match p.get(fd, key) {
        Some(s) => p.stream(s),
        None => Ok(Vec::new()),
    }
}

fn load_composite<'a>(p: &'a Pdf, f: &'a Object, out: &mut Font<'a>) -> R<()> {
    out.composite = true;
    let Some(ds) = p.get(f, "DescendantFonts") else { return Ok(()) };
    let all = p.items(ds);
    if all.is_empty() {
        return Ok(());
    }
    let Some(d0) = p.resolve(&all[0]) else { return Ok(()) };
    out.dw = p.num_of(d0, "DW", 1000.0) / 1000.0;
    if let Some(w) = p.get(d0, "W") {
        let items = p.items(w);
        let mut i: usize = 0;
        while i + 1 < items.len() {
            let Some(a) = p.resolve(&items[i]) else { break };
            let Some(b) = p.resolve(&items[i + 1]) else { break };
            let first = p.num(a) as u32;
            if p.kind(b) == Kind::Array {
                for (k, w1) in p.nums(b).into_iter().enumerate() {
                    let Some(cid) = first.checked_add(k as u32) else { break };
                    out.cid_w.insert(cid, w1 / 1000.0);
                }
                i += 2;
            } else {
                if i + 2 >= items.len() {
                    break;
                }
                let Some(c) = p.resolve(&items[i + 2]) else { break };
                let last = p.num(b) as u32;
                let w1 = p.num(c) / 1000.0;
                let mut k = first;
                while k <= last && k - first < 65536 {
                    out.cid_w.insert(k, w1);
                    let Some(next) = k.checked_add(1) else { break };
                    k = next;
                }
                i += 3;
            }
        }
    }
    if let Some(m) = p.get(d0, "CIDToGIDMap") {
        if p.kind(m) == Kind::Stream {
            let b = p.stream(m)?;
            out.cid_gid.extend(b.chunks_exact(2).map(|pair| pair[0] as u32 * 256 + pair[1] as u32));
        }
    }
    let Some(fd) = p.get(d0, "FontDescriptor") else { return Ok(()) };
    let tt = font_file(p, fd, "FontFile2")?;
    if !tt.is_empty() {
        out.loaded = open_face(tt);
    } else {
        let c = font_file(p, fd, "FontFile3")?;
        if !c.is_empty() {
            let wrapped = is_sfnt(&c);
            let mut info = if wrapped { cff_info(&[]) } else { cff_info(&c) };
            if wrapped {
                out.loaded = open_face(c);
                if let Some(cff) = out.loaded.as_ref().and_then(|l| l.table(b"CFF ")) {
                    info = cff_info(cff);
                }
            } else if info.ok {
                out.units = cff_units(&c);
                out.loaded = open_face(cff_as_otf(&c, info.glyphs));
            }
            if info.ok && info.cid && out.cid_gid.is_empty() {
                let top = info.cids.iter().copied().max().unwrap_or(0) as usize;
                out.cid_gid = vec![0; top + 1];
                for (g, cid) in info.cids.iter().enumerate() {
                    out.cid_gid[*cid as usize] = g as u32;
                }
            }
        }
    }
    if let Some(l) = &out.loaded {
        if out.units == 1000.0 {
            out.units = l.units_per_em();
        }
    }
    Ok(())
}

fn load_simple<'a>(p: &'a Pdf, f: &'a Object, out: &mut Font<'a>) -> R<()> {
    out.gids = vec![0; 256];
    out.widths = vec![0.0; 256];
    let first = p.num_of(f, "FirstChar", 0.0) as usize;
    let mut has_widths = false;
    if let Some(w) = p.get(f, "Widths") {
        let ws = p.nums(w);
        has_widths = !ws.is_empty();
        for (k, w1) in ws.into_iter().enumerate() {
            if first.saturating_add(k) < 256 {
                out.widths[first + k] = w1 / 1000.0;
            }
        }
    }
    let mut base: i32 = -1;
    let mut diffs: &[Object] = &[];
    if let Some(e) = p.get(f, "Encoding") {
        let bn = if p.kind(e) == Kind::Name { p.text(e) } else { p.name_of(e, "BaseEncoding") };
        if bn.contains("WinAnsi") {
            base = 1;
        } else if bn.contains("MacRoman") {
            base = 2;
        } else if bn.contains("Standard") {
            base = 0;
        }
        if let Some(d) = p.get(e, "Differences") {
            diffs = p.items(d);
        }
    }
    let names: &[&str] = if base >= 0 { encoding_names(base as u8) } else { &[] };
    let fd = p.get(f, "FontDescriptor");
    let mut c: Vec<u8> = Vec::new();
    if let Some(d) = fd {
        c = font_file(p, d, "FontFile3")?;
    }
    if c.len() > 4 && !is_sfnt(&c) {
        let info = cff_info(&c);
        if !info.ok {
            return Ok(());
        }
        map_cff(p, &mut out.gids, &info, names, diffs);
        let mut own: Vec<String> = Vec::new();
        if info.builtin.len() == 256 {
            for k in 0..256usize {
                let g = info.builtin[k] as usize;
                own.push(if g != 0 && g < info.names.len() {
                    info.names[g].clone()
                } else {
                    String::new()
                });
            }
        }
        out.uni = unicode_table(p, names, &own, diffs);
        out.units = cff_units(&c);
        out.loaded = open_face(cff_as_otf(&c, info.glyphs));
        return Ok(());
    }
    let mut tt: Vec<u8> = c;
    if tt.is_empty() {
        if let Some(d) = fd {
            tt = font_file(p, d, "FontFile2")?;
        }
    }
    let embedded = !tt.is_empty();
    if !embedded {
        if let Some(d) = fd {
            if let Some(ff) = p.get(d, "FontFile") {
                let t = type1_open(&p.stream(ff)?, p.num_of(ff, "Length1", 0.0) as u64, p.num_of(ff, "Length2", 0.0) as u64);
                if !t.ok {
                    return Ok(());
                }
                for k in 0..256usize {
                    let name = if names.len() == 256 {
                        names[k]
                    } else if t.builtin.len() == 256 {
                        t.builtin[k].as_str()
                    } else {
                        break;
                    };
                    out.gids[k] = (t.index_of(name) + 1) as u32;
                }
                each_difference(p, diffs, |code, name| out.gids[code] = (t.index_of(&name) + 1) as u32);
                out.uni = unicode_table(p, names, &t.builtin, diffs);
                out.t1 = Some(t);
                return Ok(());
            }
        }
        tt = fallback_font(&p.name_of(f, "BaseFont"));
    }
    if tt.is_empty() {
        return Ok(());
    }
    out.loaded = open_face(tt);
    let Some(l) = &out.loaded else { return Ok(()) };
    out.units = l.units_per_em();
    if let Some(cff) = l.table(b"CFF ") {
        let info = cff_info(cff);
        if info.ok && !info.cid {
            map_cff(p, &mut out.gids, &info, names, diffs);
        }
    }
    let mut en: Vec<String> = (if names.len() == 256 { names } else { encoding_names(0) })
        .iter()
        .map(|n| n.to_string())
        .collect();
    each_difference(p, diffs, |code, name| en[code] = name);
    out.uni = en.iter().map(|n| glyph_unicode(n)).collect();
    for k in 0..256usize {
        if out.gids[k] != 0 {
            continue;
        }
        let u = out.uni[k];
        let mut g = if u != 0 { l.glyph(u) } else { 0 };
        if embedded {
            if g == 0 {
                g = l.glyph(0xF000 + k as u32);
            }
            if g == 0 {
                g = l.glyph(k as u32);
            }
        }
        out.gids[k] = g;
        if !has_widths && g != 0 {
            out.widths[k] = (l.advance(g) / out.units) as f64;
        }
    }
    Ok(())
}

fn cff_word(d: &[u8], at: usize, size: usize) -> usize {
    let mut v: usize = 0;
    for k in 0..size {
        v = v * 256 + d.get(at + k).map_or(0, |b| *b as usize);
    }
    v
}

/// The end of the CFF INDEX at `at`, and where its first item starts and ends.
fn cff_first_item(d: &[u8], at: usize) -> (usize, usize, usize) {
    let count = cff_word(d, at, 2);
    if count == 0 {
        return (at + 2, 0, 0);
    }
    let size = cff_word(d, at + 2, 1);
    if size == 0 || size > 4 {
        return (d.len(), 0, 0);
    }
    let data = at + 3 + (count + 1) * size - 1;
    let end = data + cff_word(d, at + 3 + count * size, size);
    (end, data + cff_word(d, at + 3, size), data + cff_word(d, at + 3 + size, size))
}

/// Glyph units per em of a bare CFF font, from its FontMatrix; 1000 when it has none.
fn cff_units(d: &[u8]) -> f32 {
    if d.len() < 4 {
        return 1000.0;
    }
    let (names_end, _, _) = cff_first_item(d, d[2] as usize);
    let (_, from, to) = cff_first_item(d, names_end);
    let mut at = from;
    let mut first: f64 = 0.0;
    let mut seen = false;
    while at < to && at < d.len() {
        let b = d[at];
        if b == 30 {
            let mut text = String::new();
            at += 1;
            let mut done = false;
            while !done && at < d.len() {
                for half in 0..2 {
                    let nib = if half == 0 { d[at] >> 4 } else { d[at] & 15 };
                    match nib {
                        0..=9 => text.push((48 + nib) as char),
                        10 => text.push('.'),
                        11 => text.push('E'),
                        12 => text.push_str("E-"),
                        14 => text.push('-'),
                        15 => done = true,
                        _ => {}
                    }
                }
                at += 1;
            }
            if !seen {
                first = text.parse::<f64>().unwrap_or(0.0);
                seen = true;
            }
        } else if b == 28 {
            at += 3;
        } else if b == 29 {
            at += 5;
        } else if (32..=246).contains(&b) {
            at += 1;
        } else if (247..=254).contains(&b) {
            at += 2;
        } else if b == 12 {
            if at + 1 < d.len() && d[at + 1] == 7 && seen && first > 0.0 {
                return (1.0 / first) as f32;
            }
            seen = false;
            at += 2;
        } else {
            seen = false;
            at += 1;
        }
    }
    1000.0
}

fn is_sfnt(d: &[u8]) -> bool {
    if d.len() < 4 {
        return false;
    }
    let m = be32(d, 0);
    m == 0x00010000 || m == 0x4f54544f || m == 0x74727565 || m == 0x74746366
}

fn map_cff(p: &Pdf, gids: &mut [u32], info: &CffInfo, names: &[&str], diffs: &[Object]) {
    if names.len() == 256 {
        for k in 0..256usize {
            gids[k] = info.gid_of_name(names[k]);
        }
    } else if info.builtin.len() == 256 {
        gids[..256].copy_from_slice(&info.builtin);
    }
    each_difference(p, diffs, |code, name| gids[code] = info.gid_of_name(&name));
}

/// A system font standing in for one the file does not carry.
fn fallback_font(name: &str) -> Vec<u8> {
    let bold = name.contains("Bold");
    let slant = name.contains("Italic") || name.contains("Oblique");
    let style = if bold && slant {
        " Bold Italic"
    } else if bold {
        " Bold"
    } else if slant {
        " Italic"
    } else {
        ""
    };
    let lib = if bold && slant {
        "-BoldItalic"
    } else if bold {
        "-Bold"
    } else if slant {
        "-Italic"
    } else {
        "-Regular"
    };
    let mac = "/System/Library/Fonts/Supplemental/";
    let linux = "/usr/share/fonts/truetype/liberation/Liberation";
    let paths: Vec<String> = if name.contains("Symbol") {
        vec!["/System/Library/Fonts/Symbol.ttf".to_string()]
    } else if name.contains("Dingbats") {
        vec!["/System/Library/Fonts/ZapfDingbats.ttf".to_string()]
    } else if name.contains("Courier") || name.contains("Mono") {
        vec![format!("{mac}Courier New{style}.ttf"), format!("{linux}Mono{lib}.ttf")]
    } else if name.contains("Times") || name.contains("Serif") {
        vec![format!("{mac}Times New Roman{style}.ttf"), format!("{linux}Serif{lib}.ttf")]
    } else {
        vec![format!("{mac}Arial{style}.ttf"), format!("{linux}Sans{lib}.ttf")]
    };
    for path in paths {
        let b = std::fs::read(path).unwrap_or_default();
        if !b.is_empty() {
            return b;
        }
    }
    Vec::new()
}

fn load_type3<'a>(p: &'a Pdf, f: &'a Object, out: &mut Font<'a>) {
    out.type3 = true;
    out.gids = vec![0; 256];
    out.widths = vec![0.0; 256];
    out.procs = vec![None; 256];
    out.res = p.get(f, "Resources");
    if let Some(m) = p.get(f, "FontMatrix") {
        let v = p.nums(m);
        if v.len() == 6 {
            out.matrix = [v[0], v[1], v[2], v[3], v[4], v[5]];
        }
    }
    let first = p.num_of(f, "FirstChar", 0.0) as usize;
    if let Some(w) = p.get(f, "Widths") {
        for (k, w1) in p.nums(w).into_iter().enumerate() {
            if first.saturating_add(k) < 256 {
                out.widths[first + k] = w1 * out.matrix[0];
            }
        }
    }
    let Some(procs) = p.get(f, "CharProcs") else { return };
    let Some(e) = p.get(f, "Encoding") else { return };
    let Some(d) = p.get(e, "Differences") else { return };
    out.uni = vec![0; 256];
    each_difference(p, p.items(d), |code, name| {
        out.procs[code] = p.get(procs, &name);
        out.gids[code] = 1;
        out.uni[code] = glyph_unicode(&name);
    });
}

pub fn load_font<'a>(p: &'a Pdf, f: &'a Object) -> R<Font<'a>> {
    let mut out = Font::empty();
    let sub = p.name_of(f, "Subtype");
    if sub.contains("Type0") {
        load_composite(p, f, &mut out)?;
    } else if sub.contains("Type3") {
        load_type3(p, f, &mut out);
    } else {
        load_simple(p, f, &mut out)?;
    }
    let full = bare(&p.name_of(f, "BaseFont"));
    out.name = if full.len() > 7 && full.as_bytes()[6] == 43 {
        full[7..].to_string()
    } else {
        full
    };
    let mut flags: u64 = 0;
    let mut holder: Option<&Object> = Some(f);
    if out.composite {
        if let Some(ds) = p.get(f, "DescendantFonts") {
            let all = p.items(ds);
            if !all.is_empty() {
                holder = p.resolve(&all[0]);
            }
        }
    }
    if let Some(h) = holder {
        if let Some(fd) = p.get(h, "FontDescriptor") {
            flags = p.num_of(fd, "Flags", 0.0) as u64;
        }
    }
    let has = |words: &[&str]| words.iter().any(|w| out.name.contains(w));
    out.bold = has(&["Bold", "Black", "Heavy"]) || (flags & 262144) != 0;
    out.italic = has(&["Italic", "Oblique"]) || (flags & 64) != 0;
    out.mono = has(&["Mono", "Courier", "Consolas", "Menlo", "LetterGothic", "Typewriter", "CMTT", "CMSLTT"]) || (flags & 1) != 0;
    if let Some(tu) = p.get(f, "ToUnicode") {
        if p.kind(tu) == Kind::Stream {
            if let Ok(b) = p.stream(tu) {
                out.to_uni = parse_to_unicode(&b);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cff::tests::t_font_of;
    use crate::doc::tests::{page_pdf_of, page_pdf_with, stream_of};
    use crate::type1::tests::{t1_make, t1_square};

    fn font_of<'a>(p: &'a Pdf, name: &str) -> Font<'a> {
        let page = p.page(0).unwrap();
        let fonts = p.get(page.res.unwrap(), "Font").unwrap();
        load_font(p, p.get(fonts, name).unwrap()).unwrap()
    }

    fn read(f: &Font, code: u32) -> Vec<u32> {
        let mut out = Vec::new();
        f.codes(code, &mut out);
        out
    }

    /// A TrueType file of the tables a face cannot do without, the given character maps (platform, encoding,
    /// subtable) and `hmtx`.
    fn t_face(cmaps: &[(u16, u16, Vec<u8>)], os2: &[u8], hmtx: &[u8], metrics: u16, glyphs: u16) -> Vec<u8> {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&2048u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&metrics.to_be_bytes());
        let mut maxp = 0x0001_0000u32.to_be_bytes().to_vec();
        maxp.extend_from_slice(&glyphs.to_be_bytes());
        let mut cmap = 0u16.to_be_bytes().to_vec();
        cmap.extend_from_slice(&(cmaps.len() as u16).to_be_bytes());
        let mut at = 4 + cmaps.len() * 8;
        for (platform, encoding, sub) in cmaps {
            cmap.extend_from_slice(&platform.to_be_bytes());
            cmap.extend_from_slice(&encoding.to_be_bytes());
            cmap.extend_from_slice(&(at as u32).to_be_bytes());
            at += sub.len();
        }
        for (_, _, sub) in cmaps {
            cmap.extend_from_slice(sub);
        }
        let mut tables: Vec<(&[u8; 4], &[u8])> = vec![
            (b"OS/2", os2),
            (b"cmap", &cmap),
            (b"head", &head),
            (b"hhea", &hhea),
            (b"hmtx", hmtx),
            (b"maxp", &maxp),
        ];
        tables.retain(|t| !t.1.is_empty());
        t_sfnt(&tables)
    }

    /// A font file of tables, which are to come in the order of their names.
    fn t_sfnt(tables: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = 0x0001_0000u32.to_be_bytes().to_vec();
        out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        out.extend_from_slice(&[0; 6]);
        let mut at = 12 + tables.len() * 16;
        for (tag, data) in tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&(at as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            at += data.len().div_ceil(4) * 4;
        }
        for (_, data) in tables {
            out.extend_from_slice(data);
            out.resize(out.len().div_ceil(4) * 4, 0);
        }
        out
    }

    /// A format 4 character map giving `first` and the code after it the glyphs `gid` and `gid + 1`.
    fn t_map4(first: u16, gid: u16) -> Vec<u8> {
        let words = [4, 32, 0, 4, 4, 1, 0, first + 1, 0xFFFF, 0, first, 0xFFFF, gid.wrapping_sub(first), 1, 0, 0];
        words.iter().flat_map(|w: &u16| w.to_be_bytes()).collect()
    }

    /// A format 0 character map with the glyphs of the given codes.
    fn t_map0(pairs: &[(u8, u8)]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 6, 0, 0];
        out.resize(262, 0);
        for (code, gid) in pairs {
            out[6 + *code as usize] = *gid;
        }
        out
    }

    #[test]
    fn a_simple_font_without_a_file_takes_a_system_font_and_keeps_its_own_widths() {
        let to_uni = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap 1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <48> <00580059> endbfchar endcmap end end";
        let pdf = page_pdf_with(
            "100",
            "100",
            "",
            "/Font << /F1 5 0 R /F2 6 0 R >>",
            &[
                "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+Helvetica-Bold /FirstChar 65 /LastChar 67 /Widths [722 667 500] /ToUnicode 7 0 R /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [66 /eacute /fi 200 /Euro /nosuchglyph] >> >>",
                "<< /Type /Font /Subtype /TrueType /BaseFont /Courier-Oblique >>",
                &format!("<< /Length {} >>\nstream\n{}\nendstream", to_uni.len(), to_uni),
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let f = font_of(&p, "F1");
        assert!(!f.composite && !f.type3 && f.t1.is_none() && f.procs.is_empty() && f.res.is_none());
        assert!(f.name == "Helvetica-Bold" && f.bold && !f.italic && !f.mono);
        assert!(f.lookup(65).1 == 0.722 && f.lookup(66).1 == 0.667 && f.lookup(67).1 == 0.5 && f.lookup(64).1 == 0.0 && f.lookup(68).1 == 0.0);
        assert!(f.lookup(65 + 256) == f.lookup(65));
        assert!(read(&f, 65) == [0x41] && read(&f, 66) == [0xE9] && read(&f, 67) == [102, 105] && read(&f, 200) == [0x20AC]);
        assert!(read(&f, 201) == [0xfffd] && read(&f, 31) == [0xfffd] && read(&f, 0x92) == [0x2019] && read(&f, 0x48) == [0x58, 0x59]);
        assert!(f.loaded.is_some() || !std::path::Path::new("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf").exists());
        if let Some(l) = &f.loaded {
            assert!(f.units == l.units_per_em() && f.units >= 16.0);
            assert!(f.lookup(65).0 == l.glyph(0x41) && f.lookup(66).0 == l.glyph(0xE9) && f.lookup(200).0 == l.glyph(0x20AC));
            assert!(f.lookup(65).0 != 0 && f.lookup(66).0 != 0 && f.lookup(66).0 != f.lookup(65).0 && f.lookup(201).0 == 0 && f.lookup(31).0 == 0);
            let mut pb = PathBuilder::new();
            assert!(l.outline(f.lookup(65).0, &mut pb));
            let b = pb.finish().unwrap().bounds();
            assert!(b.width() > f.units / 4.0 && b.height() > f.units / 2.0 && b.top() >= 0.0 && b.bottom() < f.units);
            assert!(!l.outline(70000, &mut PathBuilder::new()));
        }
        let f = font_of(&p, "F2");
        assert!(f.name == "Courier-Oblique" && !f.bold && f.italic && f.mono && f.to_uni.is_empty());
        assert!(read(&f, 0x27) == [0x2019] && read(&f, 0x41) == [0x41] && read(&f, 0x80) == [0xfffd]);
        if let Some(l) = &f.loaded {
            let (a, wide) = f.lookup(0x41);
            assert!(a == l.glyph(0x41) && a != 0 && wide == (l.advance(a) / f.units) as f64);
            assert!(wide > 0.5 && wide < 0.7 && f.lookup(0x69).1 == wide && f.lookup(0x80) == (0, 0.0));
        }
    }

    #[test]
    fn a_type_3_font_keeps_its_procedures_matrix_and_widths() {
        let pdf = page_pdf_with(
            "100",
            "100",
            "",
            "/Font << /F1 5 0 R >>",
            &[
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 10 10] /FontMatrix [0.01 0 0 0.02 1 2] /FirstChar 97 /LastChar 98 /Widths [10 20] /CharProcs << /A 6 0 R /tri 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /A /tri /missing 300 /A] >> /Resources << /ProcSet [/PDF] >> >>",
                "<< /Length 22 >>\nstream\n10 0 d0 0 0 10 10 re f\nendstream",
                "<< /Length 29 >>\nstream\n20 0 d0 0 0 m 10 0 l 5 10 l f\nendstream",
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let f = font_of(&p, "F1");
        assert!(f.type3 && !f.composite && f.loaded.is_none() && f.t1.is_none() && f.res.is_some());
        assert!(f.matrix == [0.01, 0.0, 0.0, 0.02, 1.0, 2.0]);
        assert!(f.procs.len() == 256 && f.procs.iter().filter(|x| x.is_some()).count() == 2);
        assert!(p.stream(f.procs[97].unwrap()).unwrap() == b"10 0 d0 0 0 10 10 re f");
        assert!(p.stream(f.procs[98].unwrap()).unwrap() == b"20 0 d0 0 0 m 10 0 l 5 10 l f");
        assert!(f.procs[99].is_none() && f.lookup(99) == (1, 0.0) && f.lookup(100) == (0, 0.0));
        assert!(f.lookup(97) == (1, 10.0 * 0.01) && f.lookup(98) == (1, 20.0 * 0.01));
        assert!(read(&f, 97) == [0x41] && read(&f, 98) == [0xfffd] && read(&f, 100) == [0xfffd]);
        assert!(f.name.is_empty() && !f.bold && !f.italic && !f.mono);
    }

    #[test]
    fn a_composite_font_reads_both_forms_of_widths_and_its_glyph_map() {
        let pdf = page_pdf_with(
            "100",
            "100",
            "",
            "/Font << /F1 5 0 R /F2 9 0 R >>",
            &[
                "<< /Type /Font /Subtype /Type0 /BaseFont /ABCDEF+Mono-Italic /Encoding /Identity-H /DescendantFonts [6 0 R] >>",
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /ABCDEF+Mono-Italic /DW 750 /W [3 [250 500] 10 12 600 20 [300] 30 31] /FontDescriptor 7 0 R /CIDToGIDMap 8 0 R >>",
                "<< /Type /FontDescriptor /FontName /ABCDEF+Mono-Italic /Flags 262144 >>",
                "<< /Length 6 >>\nstream\n\0\0\0\u{5}\0\u{7}\nendstream",
                "<< /Type /Font /Subtype /Type0 /BaseFont /Plain /Encoding /Identity-H /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /CIDToGIDMap /Identity /W [1 2 100] >>] >>",
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let f = font_of(&p, "F1");
        assert!(f.composite && !f.type3 && f.loaded.is_none() && f.gids.is_empty() && f.widths.is_empty());
        assert!(f.dw == 0.75 && f.cid_w.len() == 6 && f.cid_gid == [0, 5, 7]);
        assert!(f.lookup(3) == (0, 0.25) && f.lookup(4) == (0, 0.5) && f.lookup(5).1 == 0.75);
        assert!(
            f.lookup(10).1 == 0.6
                && f.lookup(11).1 == 0.6
                && f.lookup(12).1 == 0.6
                && f.lookup(13).1 == 0.75
                && f.lookup(20).1 == 0.3
                && f.lookup(30).1 == 0.75
        );
        assert!(f.lookup(1) == (5, 0.75) && f.lookup(2) == (7, 0.75) && f.lookup(0x10003) == (0, 0.75));
        assert!(f.name == "Mono-Italic" && f.bold && f.italic && f.mono && f.units == 1000.0);
        assert!(read(&f, 65) == [0xfffd]);
        let f = font_of(&p, "F2");
        assert!(f.composite && f.dw == 1.0 && f.cid_gid.is_empty() && f.name == "Plain" && !f.bold && !f.italic && !f.mono);
        assert!(f.lookup(1) == (1, 0.1) && f.lookup(2) == (2, 0.1) && f.lookup(3) == (3, 1.0) && f.lookup(70000) == (70000, 1.0));
    }

    #[test]
    fn embedded_cff_and_type_1_programs_are_mapped_by_glyph_name() {
        let square: [u8; 13] = [239, 239, 21, 247, 92, 6, 247, 92, 7, 251, 92, 6, 14];
        let cff = t_font_of(&[0, 0, 34, 1, 135, 1, 136], &[0, 3, 65, 200, 66], false, &square);
        let t1 = t1_make("/Encoding StandardEncoding def", 4, false, &[("A", t1_square(5)), ("acute", t1_square(3))]);
        let pdf = page_pdf_of(
            "100",
            "100",
            b"",
            "/Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >>",
            &[
                b"<< /Type /Font /Subtype /Type1 /BaseFont /C /FontDescriptor << /FontFile3 8 0 R >> /Encoding << /Differences [70 /ba /zip] >> >>".to_vec(),
                b"<< /Type /Font /Subtype /Type1 /BaseFont /C /FontDescriptor << /FontFile3 8 0 R >> /Encoding /WinAnsiEncoding >>".to_vec(),
                b"<< /Type /Font /Subtype /Type1 /BaseFont /T /FontDescriptor << /FontFile 9 0 R >> /Encoding << /Differences [66 /acute /zip] >> >>".to_vec(),
                stream_of("/Subtype /Type1C", &cff),
                stream_of(&format!("/Length1 {} /Length2 0 /Length3 0", t1.len()), &t1),
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let f = font_of(&p, "F1");
        assert!(f.t1.is_none() && f.units == 1000.0 && f.widths == [0.0; 256]);
        assert!(f.lookup(65).0 == 1 && f.lookup(200).0 == 2 && f.lookup(66).0 == 3 && f.lookup(70).0 == 3 && f.lookup(71).0 == 0 && f.lookup(67).0 == 0);
        assert!(read(&f, 65) == [0x41] && read(&f, 70) == [0xfffd] && read(&f, 67) == [0xfffd]);
        let l = f.loaded.as_ref().unwrap();
        let mut pb = PathBuilder::new();
        assert!(l.outline(f.lookup(65).0, &mut pb) && pb.finish().unwrap().bounds().right() == 300.0);
        let f = font_of(&p, "F2");
        assert!(f.loaded.is_some() && f.lookup(65).0 == 1 && f.lookup(200).0 == 0 && f.lookup(66).0 == 0 && read(&f, 66) == [0x42]);
        let f = font_of(&p, "F3");
        assert!(f.loaded.is_none() && f.units == 1000.0);
        assert!(f.lookup(65).0 == 1 && f.lookup(0xC2).0 == 2 && f.lookup(66).0 == 2 && f.lookup(67).0 == 0 && f.lookup(68).0 == 0);
        assert!(read(&f, 65) == [0x41] && read(&f, 66) == [0xB4] && read(&f, 68) == [0x44]);
        let t = f.t1.as_ref().unwrap();
        let mut pb = PathBuilder::new();
        assert!(t.glyph(f.lookup(66).0 as u64 - 1, &mut pb));
        let b = pb.finish().unwrap().bounds();
        assert!(b.left() == 3.0 && b.right() == 13.0 && b.top() == 0.0 && b.bottom() == 10.0);
    }

    /// Blood's font reader looks characters up in one map of the face, chosen once; this is that choice.
    #[test]
    fn a_face_is_read_through_the_character_map_a_shaper_would_choose() {
        let sym = t_map4(0xF041, 1);
        let uni = t_map4(0x41, 5);
        let mac = t_map0(&[(0x41, 2), (0x8E, 3)]);
        let l = open_face(t_face(&[(3, 0, sym.clone())], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 1 && l.glyph(0x42) == 2 && l.glyph(0xF041) == 1 && l.glyph(0x43) == 0 && l.glyph(0x141) == 0);
        let l = open_face(t_face(&[(1, 0, mac.clone()), (3, 0, sym.clone())], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 1 && l.glyph(0xE9) == 0);
        let mut os2 = vec![0u8; 78];
        os2[62] = 0xB1;
        let l = open_face(t_face(&[(3, 0, sym.clone())], &os2, &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 0 && l.glyph(0xF041) == 1);
        os2[1] = 1;
        let l = open_face(t_face(&[(3, 0, sym)], &os2, &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 1);
        let l = open_face(t_face(&[(1, 0, mac.clone())], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 2 && l.glyph(0xE9) == 3 && l.glyph(0x8E) == 0 && l.glyph(0xF041) == 0 && l.glyph(0x42) == 0);
        let l = open_face(t_face(&[(1, 1, mac.clone())], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 2 && l.glyph(0xE9) == 0);
        let l = open_face(t_face(&[(1, 0, mac.clone()), (3, 1, uni.clone())], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 5 && l.glyph(0x42) == 6 && l.glyph(0xE9) == 0 && l.glyph(0xF041) == 0);
        let l = open_face(t_face(&[(0, 3, mac), (3, 1, uni)], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 5);
        let l = open_face(t_face(&[], &[], &[], 0, 9)).unwrap();
        assert!(l.glyph(0x41) == 0 && l.table(b"cmap").map(|c| c.len()) == Some(4) && l.table(b"glyf").is_none());
    }

    /// And these are the advances it reads from a whole and from a cut-off `hmtx`.
    #[test]
    fn advances_come_from_hmtx_as_far_as_it_goes() {
        let hmtx: Vec<u8> = [500u16, 0, 600, 0, 0].iter().flat_map(|w| w.to_be_bytes()).collect();
        let l = open_face(t_face(&[], &[], &hmtx, 2, 4)).unwrap();
        assert!(l.units_per_em() == 2048.0);
        assert!(l.advance(0) == 500.0 && l.advance(1) == 600.0 && l.advance(2) == 600.0 && l.advance(3) == 0.0 && l.advance(70000) == 0.0);
        let l = open_face(t_face(&[], &[], &hmtx[0..6], 2, 4)).unwrap();
        assert!(l.advance(0) == 500.0 && l.advance(1) == 500.0 && l.advance(2) == 0.0);
        let l = open_face(t_face(&[], &[], &[], 2, 4)).unwrap();
        assert!(l.advance(0) == 1024.0 && l.advance(3) == 1024.0);
        assert!(open_face(b"OTTO".to_vec()).is_none() && open_face(Vec::new()).is_none());
    }

    /// ttf-parser gives nothing both for a glyph it cannot read and for one with nothing to draw; only the first is
    /// no glyph. Here: no bytes, a triangle, no contours, another glyph put in place, a glyph cut short.
    #[test]
    fn a_blank_truetype_glyph_is_read_and_a_cut_one_is_not() {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&2048u16.to_be_bytes());
        let mut maxp = 0x0001_0000u32.to_be_bytes().to_vec();
        maxp.extend_from_slice(&5u16.to_be_bytes());
        let mut glyf: Vec<u8> = vec![0, 1, 0, 0, 0, 0, 0, 100, 0, 100, 0, 2, 0, 0, 1, 1, 1];
        glyf.extend_from_slice(&[0, 0, 0, 100, 0xFF, 0x9C, 0, 0, 0, 0, 0, 100, 0]);
        glyf.extend_from_slice(&[0; 10]);
        glyf.extend_from_slice(&[0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0]);
        glyf.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 100, 0, 100]);
        let loca: Vec<u8> = [0u16, 0, 15, 20, 28, 33].iter().flat_map(|w| w.to_be_bytes()).collect();
        let l = open_face(t_sfnt(&[
            (b"glyf", &glyf),
            (b"head", &head),
            (b"hhea", &[0; 36]),
            (b"loca", &loca),
            (b"maxp", &maxp),
        ]))
        .unwrap();
        let mut pb = PathBuilder::new();
        assert!(l.outline(0, &mut pb) && l.outline(2, &mut pb) && l.outline(3, &mut pb) && pb.is_empty());
        assert!(!l.outline(4, &mut pb) && !l.outline(5, &mut pb) && pb.is_empty());
        assert!(l.outline(1, &mut pb));
        let b = pb.finish().unwrap().bounds();
        assert!(b.left() == 0.0 && b.top() == 0.0 && b.right() == 100.0 && b.bottom() == 100.0);
    }

    /// A triangle whose points begin at 0 and whose bearing is 226, the same put 50 to the right in a glyph of its
    /// own, whose bearing is 80, and a triangle beginning at 40 that `hmtx` has no bearing for. The glyph put together
    /// is moved once, by its own bearing, as FreeType moves it.
    #[test]
    fn a_truetype_glyph_starts_at_its_left_bearing() {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&2048u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
        let mut maxp = 0x0001_0000u32.to_be_bytes().to_vec();
        maxp.extend_from_slice(&4u16.to_be_bytes());
        let hmtx: Vec<u8> = [500u16, 0, 600, 226, 80].iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut glyf: Vec<u8> = vec![0, 1, 0, 0, 0, 0, 0, 100, 0, 100, 0, 2, 0, 0, 1, 1, 1];
        glyf.extend_from_slice(&[0, 0, 0, 100, 0xFF, 0x9C, 0, 0, 0, 0, 0, 100, 0]);
        glyf.extend_from_slice(&[0xFF, 0xFF, 0, 50, 0, 0, 0, 150, 0, 100, 0, 2, 0, 1, 50, 0]);
        glyf.extend_from_slice(&[0, 1, 0, 40, 0, 0, 0, 140, 0, 100, 0, 2, 0, 0, 1, 1, 1]);
        glyf.extend_from_slice(&[0, 40, 0, 100, 0xFF, 0x9C, 0, 0, 0, 0, 0, 100, 0]);
        let loca: Vec<u8> = [0u16, 0, 15, 23, 38].iter().flat_map(|w| w.to_be_bytes()).collect();
        let tables: [(&[u8; 4], &[u8]); 6] = [
            (b"glyf", &glyf),
            (b"head", &head),
            (b"hhea", &hhea),
            (b"hmtx", &hmtx),
            (b"loca", &loca),
            (b"maxp", &maxp),
        ];
        let l = open_face(t_sfnt(&tables)).unwrap();
        assert!(l.advance(1) == 600.0 && l.advance(2) == 600.0);
        for (g, left) in [(1, 226.0), (2, 80.0), (3, 0.0)] {
            let mut pb = PathBuilder::new();
            assert!(l.outline(g, &mut pb));
            let b = pb.finish().unwrap().bounds();
            assert!(b.left() == left && b.right() == left + 100.0 && b.top() == 0.0 && b.bottom() == 100.0);
        }
        let mut pb = PathBuilder::new();
        assert!(l.outline(0, &mut pb) && !l.outline(4, &mut pb) && pb.is_empty());
    }
}
