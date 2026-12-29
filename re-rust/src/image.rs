//! Pictures: colour spaces, colour profiles, inks, samples of every depth, stencils, JPEG, and bringing a picture to size.
use crate::ccitt::{ccitt_decode, CcittParams};
use crate::doc::{bare, key, Kind, Object, Pdf, R};
use crate::jbig2::jbig2_decode;
use crate::raster::Color;
use crate::shade::eval_fn;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::{DecoderOptions, JpegScale};
use zune_jpeg::JpegDecoder;

/// kind: 0 gray, 1 rgb, 2 cmyk, 3 indexed, 4 tint (0 is paper), 5 Lab (lightness only).
#[derive(Clone, Debug, Default)]
pub struct Cs {
    pub kind: u8,
    pub n: u64,
    pub base: u8,
    /// The table of an indexed space, in the components of its base; for one ink, what 256 tints of it from none to
    /// full look like, red, green and blue.
    pub lookup: Vec<u8>,
    /// What a colour profile does to the colours, as `icc_tone` gives it; empty when they are sRGB as they stand.
    pub tone: Vec<i32>,
}

/// A decoded picture: a word a pixel, red in the low byte, alpha in the top one and multiplied into the colours.
#[derive(Clone, Debug)]
pub struct Pix {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    /// Whether every alpha is 255.
    pub opaque: bool,
}

pub fn cs_simple(kind: u8) -> Cs {
    let n: u64 = match kind {
        1 | 5 => 3,
        2 => 4,
        _ => 1,
    };
    Cs {
        kind,
        n,
        base: 0,
        lookup: Vec::new(),
        tone: Vec::new(),
    }
}

pub fn cs_by_name(nm: &str) -> i32 {
    match nm {
        "DeviceGray" | "G" | "CalGray" => 0,
        "DeviceRGB" | "RGB" | "CalRGB" => 1,
        "DeviceCMYK" | "CMYK" => 2,
        _ => -1,
    }
}

pub fn colorspace(p: &Pdf, res: Option<&Object>, o: &Object, depth: u64) -> R<Cs> {
    if p.kind(o) == Kind::Name {
        let nm = bare(&p.text(o));
        let k = cs_by_name(&nm);
        if k >= 0 {
            return Ok(cs_simple(k as u8));
        }
        if depth < 4 {
            if let Some(v) = res.and_then(|r| p.get(r, "ColorSpace")).and_then(|d| p.get(d, &nm)) {
                return colorspace(p, res, v, depth + 1);
            }
        }
        return Ok(cs_simple(0));
    }
    let items = p.items(o);
    let Some(head) = items.first().and_then(|h| p.resolve(h)) else {
        return Ok(cs_simple(0));
    };
    let nm = bare(&p.text(head));
    if nm == "ICCBased" && items.len() > 1 {
        if let Some(s) = p.resolve(&items[1]) {
            let n = p.num_of(s, "N", 3.0);
            let mut out = cs_simple(if n == 1.0 {
                0
            } else if n == 4.0 {
                2
            } else {
                1
            });
            if n != 4.0 && p.kind(s) == Kind::Stream {
                let known = p.tones.borrow().get(&key(s)).cloned();
                out.tone = match known {
                    Some(tone) => tone,
                    None => {
                        let tone = icc_tone(&p.stream(s).unwrap_or_default(), out.n);
                        p.tones.borrow_mut().insert(key(s), tone.clone());
                        tone
                    }
                };
            }
            return Ok(out);
        }
    }
    if (nm == "Indexed" || nm == "I") && items.len() >= 4 && depth < 4 {
        let of = match p.resolve(&items[1]) {
            Some(b) => colorspace(p, res, b, depth + 1)?,
            None => cs_simple(1),
        };
        let mut lookup: Vec<u8> = Vec::new();
        if let Some(l) = p.resolve(&items[3]) {
            lookup = if p.kind(l) == Kind::Stream { p.stream(l)? } else { p.bytes(l).to_vec() };
        }
        // The table is in the colours of the profile, and is turned once.
        if of.kind == 0 && of.tone.len() == 256 {
            for v in lookup.iter_mut() {
                *v = of.tone[*v as usize] as u8;
            }
        } else if of.kind == 1 && of.tone.len() == TONE_RGB {
            let mut words: Vec<u32> = lookup.chunks_exact(3).map(|c| c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16).collect();
            tone_words(&of.tone, &mut words);
            for (c, w) in lookup.chunks_exact_mut(3).zip(&words) {
                c[0] = (w & 255) as u8;
                c[1] = ((w >> 8) & 255) as u8;
                c[2] = ((w >> 16) & 255) as u8;
            }
        }
        return Ok(Cs {
            kind: 3,
            n: 1,
            base: of.kind,
            lookup,
            tone: Vec::new(),
        });
    }
    if (nm == "Separation" || nm == "DeviceN") && items.len() > 3 && depth < 4 {
        let mut n: u64 = 1;
        if nm == "DeviceN" {
            if let Some(names) = p.resolve(&items[1]) {
                n = (p.items(names).len() as u64).max(1);
            }
        }
        let mut out = Cs {
            kind: 4,
            n,
            base: 0,
            lookup: Vec::new(),
            tone: Vec::new(),
        };
        let mut alt: u8 = 0;
        if let Some(a) = p.resolve(&items[2]) {
            alt = colorspace(p, res, a, depth + 1)?.kind;
        }
        if n == 1 && alt <= 2 {
            if let Some(f) = p.resolve(&items[3]) {
                if let Some(known) = p.tints.borrow().get(&key(f)) {
                    if known.first() == Some(&alt) {
                        if known.len() == 769 {
                            out.lookup = known[1..].to_vec();
                        }
                        return Ok(out);
                    }
                }
                let need = match alt {
                    1 => 3,
                    2 => 4,
                    _ => 1,
                };
                let mut table: Vec<u8> = Vec::with_capacity(768);
                for i in 0..256u32 {
                    let v = eval_fn(p, f, i as f64 / 255.0, 0)?;
                    if v.len() < need {
                        break;
                    }
                    let w = if alt == 2 {
                        ink_word(ink_part(v[0]), ink_part(v[1]), ink_part(v[2]), ink_part(v[3]))
                    } else if alt == 1 {
                        ink_part(v[0]) | ink_part(v[1]) << 8 | ink_part(v[2]) << 16
                    } else {
                        ink_part(v[0]) * 0x01_0101
                    };
                    table.extend_from_slice(&[(w & 255) as u8, ((w >> 8) & 255) as u8, ((w >> 16) & 255) as u8]);
                }
                let mut kept: Vec<u8> = vec![alt];
                if table.len() == 768 {
                    kept.extend_from_slice(&table);
                    out.lookup = table;
                }
                p.tints.borrow_mut().insert(key(f), kept);
            }
        }
        return Ok(out);
    }
    if nm == "Lab" {
        return Ok(cs_simple(5));
    }
    let k = cs_by_name(&nm);
    Ok(cs_simple(if k >= 0 { k as u8 } else { 0 }))
}

/// How long the tone of a profile of three primaries is: 256 linear values of 4096 for each of red, green and blue,
/// then the matrix that takes them to linear sRGB, times 4096, row by row.
pub const TONE_RGB: usize = 777;

fn be16(d: &[u8], i: u64) -> u32 {
    at_or(d, i) << 8 | at_or(d, i + 1)
}

fn be32(d: &[u8], i: u64) -> u32 {
    be16(d, i) << 16 | be16(d, i + 2)
}

/// A signed number of 16 bits and 16 more of fraction.
fn fixed(d: &[u8], i: u64) -> f64 {
    let v = be32(d, i);
    (if v >= 0x8000_0000 { v as f64 - 4294967296.0 } else { v as f64 }) / 65536.0
}

/// Where the tag named `name` lies in profile `d`, 0 when it has none.
fn icc_tag(d: &[u8], name: &[u8; 4]) -> u64 {
    let count = (be32(d, 128) as usize).min(200);
    for t in 0..count {
        let e = 132 + t * 12;
        if e + 12 > d.len() {
            break;
        }
        if d[e..e + 4] == name[..] {
            let at = be32(d, e as u64 + 4) as u64;
            if at >= 128 && at + 12 <= d.len() as u64 {
                return at;
            }
        }
    }
    0
}

/// The curve at `at` in profile `d` for `x` from 0 to 1: how much light that value stands for.
fn icc_curve(d: &[u8], at: u64, x: f64) -> f64 {
    let kind = be32(d, at);
    if kind == 0x63757276 {
        let count = be32(d, at + 8) as u64;
        if count == 0 {
            return x;
        }
        if count == 1 {
            return x.powf(be16(d, at + 12) as f64 / 256.0);
        }
        let pos = x * (count - 1) as f64;
        let i = (pos as u64).min(count - 2);
        let t = pos - i as f64;
        return (be16(d, at + 12 + i * 2) as f64 * (1.0 - t) + be16(d, at + 14 + i * 2) as f64 * t) / 65535.0;
    }
    if kind == 0x70617261 {
        let form = be16(d, at + 8);
        let g = fixed(d, at + 12);
        if form == 0 {
            return x.powf(g);
        }
        let a = fixed(d, at + 16);
        let b = fixed(d, at + 20);
        let c = if form >= 2 { fixed(d, at + 24) } else { 0.0 };
        let rise = (a * x + b).max(0.0).powf(g);
        if form == 1 {
            return if a * x + b >= 0.0 { rise } else { 0.0 };
        }
        if form == 2 {
            return if a * x + b >= 0.0 { rise + c } else { c };
        }
        let knee = fixed(d, at + 28);
        if form == 3 {
            return if x >= knee { rise } else { c * x };
        }
        if form == 4 {
            return if x >= knee { rise + fixed(d, at + 32) } else { c * x + fixed(d, at + 36) };
        }
    }
    x
}

/// The sRGB value, 0 to 1, that shows `v` of light.
fn srgb_of_light(v: f64) -> f64 {
    if v <= 0.0031308 {
        12.92 * v.max(0.0)
    } else {
        1.055 * v.min(1.0).powf(1.0 / 2.4) - 0.055
    }
}

/// What turns the colours of ICC profile `d` of `n` components into sRGB. For three components made of primaries
/// and their curves, `TONE_RGB` numbers; for grey with a curve, the 256 greys. Empty for any other profile, and for
/// one whose colours are within a level of sRGB already.
pub fn icc_tone(d: &[u8], n: u64) -> Vec<i32> {
    if d.len() < 132 || be32(d, 20) != 0x58595A20 || icc_tag(d, b"A2B0") != 0 {
        return Vec::new();
    }
    if n == 1 {
        let k = icc_tag(d, b"kTRC");
        if be32(d, 16) != 0x47524159 || k == 0 {
            return Vec::new();
        }
        let mut out: Vec<i32> = Vec::with_capacity(256);
        let mut off: i32 = 0;
        for i in 0..256i32 {
            let v = (srgb_of_light(icc_curve(d, k, i as f64 / 255.0)) * 255.0 + 0.5) as i32;
            off = off.max((v - i).abs());
            out.push(v);
        }
        return if off > 1 { out } else { Vec::new() };
    }
    let tags = [
        icc_tag(d, b"rXYZ"),
        icc_tag(d, b"gXYZ"),
        icc_tag(d, b"bXYZ"),
        icc_tag(d, b"rTRC"),
        icc_tag(d, b"gTRC"),
        icc_tag(d, b"bTRC"),
    ];
    if n != 3 || be32(d, 16) != 0x52474220 || tags.contains(&0) {
        return Vec::new();
    }
    let mut out: Vec<i32> = Vec::with_capacity(TONE_RGB);
    for c in 0..3 {
        for i in 0..256u32 {
            out.push((icc_curve(d, tags[3 + c], i as f64 / 255.0).clamp(0.0, 1.0) * 4096.0 + 0.5) as i32);
        }
    }
    // From the profile's connection space, lit by D50, to linear sRGB.
    const BACK: [f64; 9] = [
        3.1338561, -1.6168667, -0.4906146, -0.9787684, 1.9161415, 0.0334540, 0.0719453, -0.2289914, 1.4052427,
    ];
    for row in 0..3 {
        for c in 0..3 {
            let mut sum: f64 = 0.0;
            for k in 0..3 {
                sum += BACK[row * 3 + k] * fixed(d, tags[c] + 8 + k as u64 * 4);
            }
            out.push((sum * 4096.0 + (if sum < 0.0 { -0.5 } else { 0.5 })) as i32);
        }
    }
    // Most profiles say sRGB in their own words.
    let mut probe: Vec<u32> = Vec::with_capacity(125);
    for r in [0u32, 64, 128, 192, 255] {
        for g in [0u32, 64, 128, 192, 255] {
            for b in [0u32, 64, 128, 192, 255] {
                probe.push(r | g << 8 | b << 16);
            }
        }
    }
    let was = probe.clone();
    tone_words(&out, &mut probe);
    for (was, now) in was.iter().zip(&probe) {
        for sh in [0u32, 8, 16] {
            let a = ((was >> sh) & 255) as i32;
            let b = ((now >> sh) & 255) as i32;
            if a - b > 1 || b - a > 1 {
                return out;
            }
        }
    }
    Vec::new()
}

/// One of red, green and blue, in 4096ths of light, that the matrix of `tone` makes of `lit`. The matrix of a
/// profile that is not one may hold anything, so the sum wraps instead of trapping.
#[inline(always)]
fn tone_row(tone: &[i32; TONE_RGB], row: usize, lit: [i32; 3]) -> i32 {
    let m = &tone[768 + row * 3..771 + row * 3];
    let sum = m[0]
        .wrapping_mul(lit[0])
        .wrapping_add(m[1].wrapping_mul(lit[1]))
        .wrapping_add(m[2].wrapping_mul(lit[2]));
    sum.wrapping_add(2048) >> 12
}

/// Turns the red, green and blue of each word of `px` from a profile's colours into sRGB by `tone`; what lies above
/// them in the word stays.
pub fn tone_words(tone: &[i32], px: &mut [u32]) {
    let Ok(tone) = <&[i32; TONE_RGB]>::try_from(tone) else { return };
    let mut show = [0u8; 4097];
    for (i, s) in show.iter_mut().enumerate() {
        *s = (srgb_of_light(i as f64 / 4096.0) * 255.0 + 0.5) as u8;
    }
    let mut last: u32 = 0xffff_ffff;
    let mut made: u32 = 0;
    for p in px.iter_mut() {
        let v = *p & 0x00ff_ffff;
        if v != last {
            last = v;
            let lit = [tone[(v & 255) as usize], tone[256 + ((v >> 8) & 255) as usize], tone[512 + (v >> 16) as usize]];
            made = 0;
            for row in 0..3 {
                made |= (show[tone_row(tone, row, lit).clamp(0, 4096) as usize] as u32) << (row * 8);
            }
        }
        *p = (*p & 0xff00_0000) | made;
    }
}

/// The colour that components `r`, `g` and `b`, each 0 to 1, of a profile stand for.
pub fn tone_color(tone: &[i32], r: f64, g: f64, b: f64) -> u32 {
    let Ok(tone) = <&[i32; TONE_RGB]>::try_from(tone) else {
        return ink_part(r) | ink_part(g) << 8 | ink_part(b) << 16;
    };
    let lit = [tone[ink_part(r) as usize], tone[256 + ink_part(g) as usize], tone[512 + ink_part(b) as usize]];
    let mut made: u32 = 0;
    for row in 0..3 {
        made |= ink_part(srgb_of_light(tone_row(tone, row, lit) as f64 / 4096.0)) << (row * 8);
    }
    made
}

pub fn at_or(d: &[u8], i: u64) -> u32 {
    usize::try_from(i).ok().and_then(|i| d.get(i)).map_or(0, |v| *v as u32)
}

/// What the sixteen full mixtures of inks look like on a screen: the index has 8 for cyan, 4 for magenta, 2 for yellow
/// and 1 for black. Each is red, green and blue in lanes of 21 bits, a quarter above the value and 2040 to the whole,
/// so that a colour a screen cannot show still fits. Inks do not add up the way `1 - c - k` has it; these were fitted
/// to what mupdf makes of them with its CMYK profile, paper and black exactly, and what lies between is mixed from them.
#[rustfmt::skip]
const INKS: [u64; 16] = [
    0x0027D8013EC009F6, 0x000BF8005EE00315, 0x000C540139800AD9, 0x000734005FC002F0,
    0x001A54005CC009A4, 0x0009300037600344, 0x000D0C0069000974, 0x0005740033E0032F,
    0x0025F400F260004F, 0x000D24005660014F, 0x00130C00E62001A9, 0x0007740056A0012A,
    0x001A700074E003AE, 0x000970002B4001BB, 0x000F4C007A8003E9, 0x0006700032E001A8,
];
const INK_LANES: u64 = 0x003F_FC01_FFE0_0FFF;
const INK_HALF: u64 = 0x0002_0000_1000_0080;

#[inline(always)]
fn ink_mix(a: u64, b: u64, t: u64) -> u64 {
    (a.wrapping_mul(256u64.wrapping_sub(t)).wrapping_add(b.wrapping_mul(t)).wrapping_add(INK_HALF) >> 8) & INK_LANES
}

#[inline(always)]
fn ink_byte(u: u64) -> u32 {
    if u < 506 {
        0
    } else {
        ((u - 506) >> 3).min(255) as u32
    }
}

/// How much of the second of two mixtures an ink of 0 to 255 takes, out of 256.
#[inline(always)]
fn ink_share(v: u32) -> u64 {
    v.wrapping_add(v >> 7) as u64
}

#[inline(always)]
fn ink_seen(v: u64) -> u32 {
    ink_byte(v & 0xFFF) | ink_byte((v >> 21) & 0xFFF) << 8 | ink_byte((v >> 42) & 0xFFF) << 16
}

/// Inks of 0 to 255 as a colour without alpha, red in the low byte. Nothing here can overflow: a lane is under 2^12 and
/// a weight at most 256.
pub fn ink_word(c: u32, m: u32, y: u32, k: u32) -> u32 {
    let tk = ink_share(k);
    let ty = ink_share(y);
    let tm = ink_share(m);
    let tc = ink_share(c);
    let a = ink_mix(ink_mix(INKS[0], INKS[1], tk), ink_mix(INKS[2], INKS[3], tk), ty);
    let b = ink_mix(ink_mix(INKS[4], INKS[5], tk), ink_mix(INKS[6], INKS[7], tk), ty);
    let d = ink_mix(ink_mix(INKS[8], INKS[9], tk), ink_mix(INKS[10], INKS[11], tk), ty);
    let e = ink_mix(ink_mix(INKS[12], INKS[13], tk), ink_mix(INKS[14], INKS[15], tk), ty);
    ink_seen(ink_mix(ink_mix(a, b, tm), ink_mix(d, e, tm), tc))
}

type InkTable = [[u64; 8]; 256];

/// For each amount of black, the eight mixtures of the other inks at that black: what `ink_word` works out first,
/// made once for a picture.
fn ink_table() -> Box<InkTable> {
    let mut out: Box<InkTable> = Box::new([[0; 8]; 256]);
    for (k, row) in out.iter_mut().enumerate() {
        let tk = ink_share(k as u32);
        for (j, v) in row.iter_mut().enumerate() {
            *v = ink_mix(INKS[j * 2], INKS[j * 2 + 1], tk);
        }
    }
    out
}

/// `ink_word` with the table of `ink_table`.
#[inline(always)]
fn ink_from(t: &InkTable, c: u32, m: u32, y: u32, k: u32) -> u32 {
    let s = &t[(k & 255) as usize];
    let ty = ink_share(y);
    let tm = ink_share(m);
    let tc = ink_share(c);
    ink_seen(ink_mix(
        ink_mix(ink_mix(s[0], s[1], ty), ink_mix(s[2], s[3], ty), tm),
        ink_mix(ink_mix(s[4], s[5], ty), ink_mix(s[6], s[7], ty), tm),
        tc,
    ))
}

pub fn ink_part(v: f64) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
}

/// Inks of 0 to 1 as a colour: the same as `ink_word` makes of them as bytes, so a fill beside a picture matches it.
pub fn ink_color(c: f64, m: f64, y: f64, k: f64) -> Color {
    let w = ink_word(ink_part(c), ink_part(m), ink_part(y), ink_part(k));
    Color {
        r: (w & 255) as f32 / 255.0,
        g: ((w >> 8) & 255) as f32 / 255.0,
        b: ((w >> 16) & 255) as f32 / 255.0,
        a: 1.0,
    }
}

/// One pixel's colour, packed as blue, green, red from the top byte down to red in the low one.
fn rgb_of(cs: &Cs, comp: &[u32], invert: bool) -> u32 {
    let at = |i: usize| comp.get(i).copied().unwrap_or(0);
    let first = if invert { 255u32.wrapping_sub(at(0)) } else { at(0) };
    if cs.kind == 0 || cs.kind == 5 {
        let seen = if cs.tone.len() == 256 {
            cs.tone[first.min(255) as usize] as u32
        } else {
            first
        };
        return seen | seen << 8 | seen << 16;
    }
    if cs.kind == 1 {
        return at(0) | at(1) << 8 | at(2) << 16;
    }
    if cs.kind == 2 {
        return ink_word(at(0), at(1), at(2), at(3));
    }
    if cs.kind == 3 {
        let i = at(0) as u64;
        let l = &cs.lookup[..];
        if cs.base == 1 {
            return at_or(l, i * 3) | at_or(l, i * 3 + 1) << 8 | at_or(l, i * 3 + 2) << 16;
        }
        if cs.base == 2 {
            return ink_word(at_or(l, i * 4), at_or(l, i * 4 + 1), at_or(l, i * 4 + 2), at_or(l, i * 4 + 3));
        }
        let g = at_or(l, i);
        return g | g << 8 | g << 16;
    }
    if cs.lookup.len() == 768 {
        let i = first.min(255) as usize * 3;
        return cs.lookup[i] as u32 | (cs.lookup[i + 1] as u32) << 8 | (cs.lookup[i + 2] as u32) << 16;
    }
    let m = comp.iter().take(cs.n as usize).copied().max().unwrap_or(0);
    let g = 255u32.wrapping_sub(m);
    g | g << 8 | g << 16
}

/// The 256 colours of one 8-bit component: an indexed space's table, or grey.
fn palette(cs: &Cs, invert: bool) -> [u32; 256] {
    let mut out = [0u32; 256];
    for (i, o) in out.iter_mut().enumerate() {
        let i = i as u32;
        *o = rgb_of(cs, &[i, i, i, i], invert) | 0xff00_0000;
    }
    out
}

/// One row of 8-bit components, as many pixels as `out` holds, as opaque words.
fn row_words(cs: &Cs, pal: &[u32; 256], inks: Option<&InkTable>, d: &[u8], out: &mut [u32]) {
    let n = cs.n as usize;
    if cs.kind == 0 || cs.kind == 3 || cs.kind == 5 || cs.lookup.len() == 768 {
        if n == 1 {
            for (o, s) in out.iter_mut().zip(d) {
                *o = pal[*s as usize];
            }
        } else {
            for (o, s) in out.iter_mut().zip(d.chunks_exact(n)) {
                *o = pal[s[0] as usize];
            }
        }
    } else if cs.kind == 1 {
        for (o, s) in out.iter_mut().zip(d.chunks_exact(3)) {
            *o = s[0] as u32 | (s[1] as u32) << 8 | (s[2] as u32) << 16 | 0xff00_0000;
        }
    } else if cs.kind == 2 {
        let Some(inks) = inks else { return };
        // Flat stretches are common, and mixing inks is not cheap.
        let mut last: u32 = 0;
        let mut made: u32 = 0xffff_ffff;
        for (o, s) in out.iter_mut().zip(d.chunks_exact(4)) {
            let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            if v != last {
                last = v;
                made = ink_from(inks, v & 255, (v >> 8) & 255, (v >> 16) & 255, v >> 24) | 0xff00_0000;
            }
            *o = made;
        }
    } else {
        for (o, s) in out.iter_mut().zip(d.chunks_exact(n)) {
            let m = s.iter().copied().max().unwrap_or(0);
            *o = pal[255 - m as usize];
        }
    }
}

/// One row of pixels of any depth, as many as `out` holds, as opaque words; samples past the end of `d` read as 0.
fn row_words_any(cs: &Cs, bpc: u64, invert: bool, d: &[u8], base: u64, comp: &mut [u32], out: &mut [u32]) {
    let n = cs.n;
    let top: u32 = if bpc < 8 { (1u32 << bpc) - 1 } else { 255 };
    let step: u64 = if bpc == 16 { 2 } else { 1 };
    for (x, o) in out.iter_mut().enumerate() {
        for c in 0..n {
            let i = x as u64 * n + c;
            comp[c as usize] = if bpc >= 8 {
                at_or(d, base.saturating_add(i * step))
            } else {
                let bit = i * bpc;
                let sh = 8u64.saturating_sub(bpc + bit % 8) as u32;
                let raw = (at_or(d, base.saturating_add(bit / 8)) >> sh) & top;
                if cs.kind == 3 {
                    raw
                } else {
                    raw * 255 / top.max(1)
                }
            };
        }
        *o = rgb_of(cs, comp, invert) | 0xff00_0000;
    }
}

/// One row of one-bit pixels of a one-component space, as many as `out` holds, as opaque words.
fn row_words_bits(c0: u32, c1: u32, d: &[u8], out: &mut [u32]) {
    for (to, v) in out.chunks_mut(8).zip(d) {
        for (bit, o) in to.iter_mut().enumerate() {
            *o = if (v >> (7 - bit)) & 1 != 0 { c1 } else { c0 };
        }
    }
}

/// The colours of one component of 2 or 4 bits.
fn small_palette(cs: &Cs, bpc: u64, invert: bool) -> [u32; 16] {
    let top = (1u32 << bpc) - 1;
    let mut out = [0u32; 16];
    for (i, o) in out.iter_mut().enumerate().take(top as usize + 1) {
        let i = i as u32;
        let v = if cs.kind == 3 { i } else { i * 255 / top };
        *o = rgb_of(cs, &[v, v, v, v], invert) | 0xff00_0000;
    }
    out
}

/// One row of pixels of one component of 2 or 4 bits, as many as `out` holds, as opaque words.
fn row_words_small(pal: &[u32; 16], bpc: u64, d: &[u8], out: &mut [u32]) {
    let bpc = bpc as u32;
    let top = (1u32 << bpc) - 1;
    for (to, v) in out.chunks_mut((8 / bpc) as usize).zip(d) {
        for (k, o) in to.iter_mut().enumerate() {
            *o = pal[((*v as u32 >> (8 - bpc * (k as u32 + 1))) & top & 15) as usize];
        }
    }
}

/// `pix`, made of the samples of `cs`, in sRGB: the colours of a profile of three primaries are turned here, after any
/// averaging, and every other space was turned as its samples were read.
pub fn toned(cs: &Cs, mut pix: Pix) -> Pix {
    if cs.kind == 1 && cs.tone.len() == TONE_RGB {
        tone_words(&cs.tone, &mut pix.px);
    }
    pix
}

/// Samples as opaque pixels, averaged over `f` by `f` blocks when `f` is more than 1.
pub fn samples_rgba(cs: &Cs, w: u64, h: u64, bpc: u64, invert: bool, d: &[u8], f: u64) -> Pix {
    let n = cs.n;
    let ow = if f > 1 { w / f } else { w };
    let oh = if f > 1 { h / f } else { h };
    if ow == 0 || oh == 0 {
        if f > 1 {
            return samples_rgba(cs, w, h, bpc, invert, d, 1);
        }
        return Pix {
            w: ow as i32,
            h: oh as i32,
            px: Vec::new(),
            opaque: true,
        };
    }
    let eight = bpc == 8 && n > 0;
    let small = n == 1 && (bpc == 2 || bpc == 4);
    let two = bpc == 1 && n == 1;
    let c0: u32 = if two { rgb_of(cs, &[0], invert) | 0xff00_0000 } else { 0 };
    let c1: u32 = if two {
        rgb_of(cs, &[if cs.kind == 3 { 1 } else { 255 }], invert) | 0xff00_0000
    } else {
        0
    };
    if two && f > 1 {
        return two_rgba(w, h, f, c0, c1, d);
    }
    let pal = if eight && cs.kind != 1 && cs.kind != 2 {
        palette(cs, invert)
    } else {
        [0; 256]
    };
    let few = if small { small_palette(cs, bpc, invert) } else { [0; 16] };
    let inks = (eight && cs.kind == 2).then(ink_table);
    let inks = inks.as_deref();
    let (ow, oh, f) = (ow as usize, oh as usize, f as usize);
    let mut out: Vec<u32> = vec![0xff00_0000; ow * oh];
    let row = (w.saturating_mul(n).saturating_mul(bpc).saturating_add(7) / 8) as usize;
    let mut comp: Vec<u32> = vec![0; n.max(4) as usize];
    if f == 1 {
        for (oy, to) in out.chunks_exact_mut(ow).enumerate() {
            let base = oy.saturating_mul(row);
            match d.get(base..base.saturating_add(row)) {
                Some(line) if eight => row_words(cs, &pal, inks, line, to),
                Some(line) if two => row_words_bits(c0, c1, line, to),
                Some(line) if small => row_words_small(&few, bpc, line, to),
                _ => row_words_any(cs, bpc, invert, d, base as u64, &mut comp, to),
            }
        }
    } else if f > 1 {
        let mut line: Vec<u32> = vec![0; ow * f];
        let mut sums: Vec<u32> = vec![0; ow * 3];
        let full = (f * f) as u32;
        for (oy, to) in out.chunks_exact_mut(ow).enumerate() {
            sums.fill(0);
            for y in oy * f..oy * f + f {
                let base = y.saturating_mul(row);
                match d.get(base..base.saturating_add(row)) {
                    Some(src) if eight => row_words(cs, &pal, inks, src, &mut line),
                    Some(src) if small => row_words_small(&few, bpc, src, &mut line),
                    _ => row_words_any(cs, bpc, invert, d, base as u64, &mut comp, &mut line),
                }
                for (s, block) in sums.chunks_exact_mut(3).zip(line.chunks_exact(f)) {
                    let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                    for v in block {
                        r += v & 255;
                        g += (v >> 8) & 255;
                        b += (v >> 16) & 255;
                    }
                    s[0] += r;
                    s[1] += g;
                    s[2] += b;
                }
            }
            for (o, s) in to.iter_mut().zip(sums.chunks_exact(3)) {
                *o = s[0] / full | (s[1] / full) << 8 | (s[2] / full) << 16 | 0xff00_0000;
            }
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: true,
    }
}

/// The opaque colour `v` seen through alpha `a`.
#[inline(always)]
fn faded(v: u32, a: u32) -> u32 {
    let rb = (v & 0x00ff_00ff) * a + 0x0080_0080;
    let g = ((v >> 8) & 255) * a + 0x80;
    ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff | ((g + (g >> 8)) >> 8) << 8 | a << 24
}

/// `c` as a word without alpha, red in the low byte.
pub fn fill_word(c: Color) -> u32 {
    (c.r * 255.0 + 0.5) as u32 & 255 | ((c.g * 255.0 + 0.5) as u32 & 255) << 8 | ((c.b * 255.0 + 0.5) as u32 & 255) << 16
}

/// A stencil in `fill`: a clear bit is ink unless `invert`.
pub fn mask_rgba(w: u64, h: u64, invert: bool, d: &[u8], fill: Color) -> Pix {
    let mut out: Vec<u32> = vec![0; (w * h) as usize];
    let row = ((w + 7) / 8) as usize;
    let ink = fill_word(fill) | 0xff00_0000;
    let blank: u8 = if invert { 0 } else { 255 };
    for (y, to) in out.chunks_exact_mut((w as usize).max(1)).enumerate() {
        let base = y * row;
        let Some(line) = d.get(base..base + row) else {
            // What is missing reads as clear bits.
            for (x, o) in to.iter_mut().enumerate() {
                if ((at_or(d, (base + x / 8) as u64) >> (7 - x % 8)) & 1 == 0) != invert {
                    *o = ink;
                }
            }
            continue;
        };
        for (to, v) in to.chunks_mut(8).zip(line) {
            if *v == blank {
                continue;
            }
            let on = if invert { *v } else { !*v };
            for (bit, o) in to.iter_mut().enumerate() {
                if (on >> (7 - bit)) & 1 != 0 {
                    *o = ink;
                }
            }
        }
    }
    Pix {
        w: w as i32,
        h: h as i32,
        px: out,
        opaque: false,
    }
}

fn inverted(p: &Pdf, x: &Object) -> bool {
    let Some(d) = p.get(x, "Decode") else { return false };
    let v = p.nums(d);
    v.len() >= 2 && v[0] > v[1]
}

fn flag_of(p: &Pdf, dict: &Object, key: &str, or: bool) -> bool {
    match p.get(dict, key) {
        Some(v) => p.kind(v) == Kind::Bool(true),
        None => or,
    }
}

fn fax_data(p: &Pdf, x: &Object, w: u64, h: u64) -> Vec<u8> {
    let mut parms = CcittParams {
        columns: w,
        rows: h,
        ..Default::default()
    };
    if let Some(d0) = p.get(x, "DecodeParms") {
        let d = if p.kind(d0) == Kind::Array {
            p.items(d0).first().and_then(|it| p.resolve(it)).unwrap_or(d0)
        } else {
            d0
        };
        parms.k = p.num_of(d, "K", 0.0) as i64;
        parms.columns = p.num_of(d, "Columns", 1728.0) as u64;
        parms.rows = p.num_of(d, "Rows", h as f64) as u64;
        parms.black_is_1 = flag_of(p, d, "BlackIs1", false);
        parms.byte_align = flag_of(p, d, "EncodedByteAlign", false);
        parms.end_of_line = flag_of(p, d, "EndOfLine", false);
        parms.end_of_block = flag_of(p, d, "EndOfBlock", true);
    }
    ccitt_decode(p.raw_stream(x), parms)
}

fn jbig2_data(p: &Pdf, x: &Object, w: u64, h: u64) -> R<Vec<u8>> {
    let mut globals: Vec<u8> = Vec::new();
    if let Some(g) = p.get(x, "DecodeParms").and_then(|d| p.get(d, "JBIG2Globals")) {
        globals = p.stream(g)?;
    }
    Ok(jbig2_decode(p.raw_stream(x), &globals, w, h))
}

/// As large a picture as the decoder is let hold: a scan of a whole sheet at 600 dpi is over its usual limit.
const MAX_RASTER_PIXELS: usize = 268_435_456 / 4;

/// A JPEG as its decoder gives it: a word a pixel, opaque red, green and blue for one of one or three components;
/// for one of four, `inks`, the four samples from the first in the low byte, a YCCK file's turned back to inks.
struct Jpeg {
    w: usize,
    h: usize,
    inks: bool,
    ycck: bool,
    px: Vec<u32>,
}

/// JPEG `bytes` decoded whole, or at `scale` of its size, each side rounded up.
fn jpeg_words(bytes: &[u8], scale: Option<JpegScale>) -> Option<Jpeg> {
    let options = DecoderOptions::default().set_max_width(65535).set_max_height(65535);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    dec.decode_headers().ok()?;
    let info = dec.info()?;
    if info.width == 0 || info.height as usize > MAX_RASTER_PIXELS / info.width as usize {
        return None;
    }
    let from = dec.input_colorspace()?;
    let to = match from {
        ColorSpace::Luma => ColorSpace::Luma,
        ColorSpace::YCbCr => ColorSpace::RGBA,
        // Red, green and blue stored as they are: the decoder gives them three to a pixel or not at all.
        ColorSpace::RGB => ColorSpace::RGB,
        ColorSpace::CMYK | ColorSpace::YCCK => ColorSpace::CMYK,
        _ => return None,
    };
    dec.set_options(options.jpeg_set_out_colorspace(to).jpeg_set_scale(scale));
    let (w, h) = dec.output_dimensions()?;
    let px: Vec<u32> = if to == ColorSpace::Luma {
        // A plane of grey and then words is quicker than words from the decoder.
        let mut grey: Vec<u8> = vec![0; w * h];
        dec.decode_into(&mut grey).ok()?;
        grey.iter().map(|g| *g as u32 * 0x01_0101 | 0xff00_0000).collect()
    } else if to == ColorSpace::RGB {
        let mut rgb: Vec<u8> = vec![0; w * h * 3];
        dec.decode_into(&mut rgb).ok()?;
        rgb.chunks_exact(3)
            .map(|c| c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16 | 0xff00_0000)
            .collect()
    } else {
        let mut px: Vec<u32> = vec![0; w * h];
        dec.decode_into(bytemuck::cast_slice_mut(&mut px)).ok()?;
        if cfg!(target_endian = "big") {
            for v in px.iter_mut() {
                *v = u32::from_le(*v);
            }
        }
        px
    };
    Some(Jpeg {
        w,
        h,
        inks: to == ColorSpace::CMYK,
        ycck: from == ColorSpace::YCCK,
        px,
    })
}

/// The picture a JPEG decoded to. One of four components is shown the way readers of plain JPEG files show it, each
/// of the first three samples times the fourth: rounded with a `bias` of 127 as Pillow has it, cut short with 0.
fn jpeg_pix(j: Jpeg, bias: u32) -> Pix {
    let mut px = j.px;
    if j.inks {
        for v in px.iter_mut() {
            let k = *v >> 24;
            *v = ((*v & 255) * k + bias) / 255 | ((((*v >> 8) & 255) * k + bias) / 255) << 8 | ((((*v >> 16) & 255) * k + bias) / 255) << 16 | 0xff00_0000;
        }
    }
    Pix {
        w: j.w as i32,
        h: j.h as i32,
        px,
        opaque: true,
    }
}

pub fn decode_picture(bytes: &[u8]) -> Option<Pix> {
    Some(jpeg_pix(jpeg_words(bytes, None)?, 127))
}

/// The part of its size a JPEG is decoded at when `shrink` of its pixels fall on one drawn pixel.
fn jpeg_scale(shrink: u64) -> Option<JpegScale> {
    if shrink >= 8 {
        Some(JpegScale::Eighth)
    } else if shrink >= 4 {
        Some(JpegScale::Quarter)
    } else if shrink >= 2 {
        Some(JpegScale::Half)
    } else {
        None
    }
}

/// A JPEG decoded at an eighth, quarter or half of its size when it will be drawn at most that large.
fn decode_jpeg(bytes: &[u8], shrink: u64) -> Option<Pix> {
    match jpeg_scale(shrink).and_then(|scale| jpeg_words(bytes, Some(scale))) {
        Some(j) => Some(jpeg_pix(j, 0)),
        None => decode_picture(bytes),
    }
}

/// Adds to `sums` how many bits of one row are set, or clear unless `set`, in each run of `f`; `tail` masks the last
/// byte. `sums` has room for the columns a whole last byte would reach.
fn bit_sums(line: &[u8], f: usize, set: bool, tail: u8, sums: &mut [u32]) {
    let Some(last) = line.len().checked_sub(1) else { return };
    let flip: u8 = if set { 0 } else { 255 };
    let bytes = line.iter().enumerate().map(|(bx, v)| if bx == last { (v ^ flip) & tail } else { v ^ flip });
    if f == 2 {
        for (v, s) in bytes.zip(sums.chunks_exact_mut(4)) {
            if v != 0 {
                let pairs = (v & 0x55) + ((v >> 1) & 0x55);
                s[0] += (pairs >> 6) as u32;
                s[1] += ((pairs >> 4) & 3) as u32;
                s[2] += ((pairs >> 2) & 3) as u32;
                s[3] += (pairs & 3) as u32;
            }
        }
    } else if f == 4 {
        for (v, s) in bytes.zip(sums.chunks_exact_mut(2)) {
            if v != 0 {
                s[0] += (v >> 4).count_ones();
                s[1] += (v & 15).count_ones();
            }
        }
    } else if f == 8 {
        for (v, s) in bytes.zip(sums.iter_mut()) {
            if v != 0 {
                *s += v.count_ones();
            }
        }
    } else {
        // Column and place in it of the first bit of the byte, kept without dividing.
        let mut col: usize = 0;
        let mut rest: usize = 0;
        for v in bytes {
            if v != 0 {
                let mut k = col;
                let mut r = rest;
                for bit in 0..8 {
                    sums[k] += ((v >> (7 - bit)) & 1) as u32;
                    r += 1;
                    if r == f {
                        r = 0;
                        k += 1;
                    }
                }
            }
            rest += 8;
            while rest >= f {
                rest -= f;
                col += 1;
            }
        }
    }
}

/// Which bits of the last byte of a row of `w` one-bit pixels are pixels.
fn tail_mask(w: usize) -> u8 {
    if w % 8 == 0 {
        255
    } else {
        (0xff00u32 >> (w % 8)) as u8
    }
}

/// One-bit samples in two colours, a clear bit `c0` and a set one `c1`, averaged over whole `f` by `f` blocks; bits
/// past the end of `d` read as clear.
fn two_rgba(w: u64, h: u64, f: u64, c0: u32, c1: u32, d: &[u8]) -> Pix {
    let (w, h, f) = (w as usize, h as usize, f as usize);
    let ow = w / f;
    let oh = h / f;
    let row = (w + 7) / 8;
    // The rarer kind of bit is the one counted, so that most bytes are skipped.
    let mut ones: u64 = 0;
    let mut seen: u64 = 0;
    for word in d.chunks_exact(8).step_by((d.len() / 8 / 512).max(1)) {
        ones += u64::from_le_bytes([word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7]]).count_ones() as u64;
        seen += 64;
    }
    let set = ones * 2 <= seen;
    let none = if set { c0 } else { c1 };
    let every = if set { c1 } else { c0 };
    let full = (f * f) as u64;
    let mut shade: Vec<u32> = vec![0xff00_0000; f * f + 1];
    for (k, v) in shade.iter_mut().enumerate() {
        let k = k as u64;
        for sh in [0u32, 8, 16] {
            let mixed = (((none >> sh) & 255) as u64 * (full - k) + ((every >> sh) & 255) as u64 * k) / full;
            *v |= (mixed as u32) << sh;
        }
    }
    let mut sums: Vec<u32> = vec![0; (w + f - 1) / f + 8];
    let mut pad: Vec<u8> = vec![0; row];
    let mut out: Vec<u32> = vec![0; ow * oh];
    let tail = tail_mask(w);
    for (oy, to) in out.chunks_exact_mut(ow.max(1)).enumerate() {
        sums[..ow].fill(0);
        for y in oy * f..oy * f + f {
            let base = y * row;
            match d.get(base..base + row) {
                Some(line) => bit_sums(line, f, set, tail, &mut sums),
                None => {
                    for (i, v) in pad.iter_mut().enumerate() {
                        *v = at_or(d, (base + i) as u64) as u8;
                    }
                    bit_sums(&pad, f, set, tail, &mut sums);
                }
            }
        }
        for (o, s) in to.iter_mut().zip(&sums) {
            *o = shade[*s as usize];
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: true,
    }
}

/// One-bit samples averaged over `f` by `f` blocks: a stencil in `fill` when `mask`, else grey. A clear bit is ink
/// unless `invert`.
pub fn bits_rgba(w: u64, h: u64, f: u64, mask: bool, invert: bool, d: &[u8], fill: Color) -> Pix {
    let (w, h, f) = (w as usize, h as usize, (f as usize).max(1));
    let ow = (w + f - 1) / f;
    let oh = (h + f - 1) / f;
    let row = (w + 7) / 8;
    // Room for the columns a whole last byte would reach.
    let mut sums: Vec<u32> = vec![0; ow + 8];
    let mut out: Vec<u32> = vec![0; ow * oh];
    let full = (f * f) as u32;
    let ink = fill_word(fill);
    let mut shade: Vec<u32> = vec![0; f * f + 1];
    for (k, v) in shade.iter_mut().enumerate() {
        let a = k as u32 * 255 / full;
        *v = if mask { faded(ink, a) } else { (255 - a) * 0x01_0101 | 0xff00_0000 };
    }
    let tail = tail_mask(w);
    for (oy, to) in out.chunks_exact_mut(ow.max(1)).enumerate() {
        sums[..ow].fill(0);
        for y in oy * f..h.min((oy + 1) * f) {
            let base = y * row;
            let Some(line) = d.get(base..base + row) else { break };
            bit_sums(line, f, invert, tail, &mut sums);
        }
        for (o, s) in to.iter_mut().zip(&sums) {
            *o = shade[*s as usize];
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: !mask,
    }
}

/// Where each of `to` pixels starts reading among `from`, and how much of the next one it takes, out of 256.
fn fit_steps(from: u64, to: u64) -> (Vec<u32>, Vec<u32>) {
    let mut at: Vec<u32> = vec![0; to as usize];
    let mut part: Vec<u32> = vec![0; to as usize];
    for (i, (a, p)) in at.iter_mut().zip(part.iter_mut()).enumerate() {
        let pos = (((2 * i as u64 + 1) * from * 128 / to) as i64 - 128).clamp(0, ((from - 1) * 256) as i64) as u64;
        let k = pos >> 8;
        if k + 1 >= from {
            *a = (from - 2) as u32;
            *p = 256;
        } else {
            *a = k as u32;
            *p = (pos & 255) as u32;
        }
    }
    (at, part)
}

/// Whether most of `p` is flat, each pixel the same as the ones after and below it, going by a thousand of them.
fn mostly_flat(p: &Pix) -> bool {
    let w = p.w as usize;
    let src = &p.px[..];
    let end = src.len() - w - 1;
    let mut step = (end / 1024).max(1);
    if step % w == 0 {
        step += 1;
    }
    let mut flat: u64 = 0;
    let mut seen: u64 = 0;
    let mut at: usize = 0;
    while at < end {
        let v = src[at];
        if v == src[at + 1] && v == src[at + w] && v == src[at + w + 1] {
            flat += 1;
        }
        seen += 1;
        at += step;
    }
    flat * 4 >= seen * 3
}

/// `p` at `ow` by `oh` pixels, as drawing it smoothly at that size gives: each pixel weighed from the four around its
/// centre; with `flip`, the last row first. `p` is at least 2 by 2, and one that is not is given back as it is.
pub fn fit_pix(p: &Pix, ow: u64, oh: u64, flip: bool) -> Pix {
    if p.w < 2 || p.h < 2 || p.px.len() < p.w as usize * p.h as usize {
        return p.clone();
    }
    if mostly_flat(p) {
        fit_flat(p, ow, oh, flip)
    } else {
        fit_rows(p, ow, oh, flip)
    }
}

/// `fit_pix` pixel by pixel, which costs nothing where the four are the same. It and `fit_rows` differ by a level or
/// two at most.
fn fit_flat(p: &Pix, ow: u64, oh: u64, flip: bool) -> Pix {
    let w = p.w as usize;
    let (xs, xw) = fit_steps(w as u64, ow);
    let (ys, yw) = fit_steps(p.h as u64, oh);
    let (ow, oh) = (ow as usize, oh as usize);
    let mut out: Vec<u32> = vec![0; ow * oh];
    let src = &p.px[..];
    const LANES: u64 = 0x00ff_00ff_00ff_00ff;
    const HALF: u64 = 0x0080_0080_0080_0080;
    // A pixel's four bytes, each with a byte of room above it.
    let apart = |v: u32| v as u64 & 0x00ff_00ff | (v as u64 & 0xff00_ff00) << 24;
    for (y, to) in out.chunks_exact_mut(ow.max(1)).enumerate() {
        let row = if flip { oh - 1 - y } else { y };
        let from = ys[row] as usize * w;
        let top = &src[from..from + w];
        let low = &src[from + w..from + 2 * w];
        let f = yw[row] as u64;
        for ((o, i), g) in to.iter_mut().zip(&xs).zip(&xw) {
            let i = *i as usize;
            let (b, a) = (top[i + 1], top[i]);
            let (d, c) = (low[i + 1], low[i]);
            if a == b && a == c && a == d {
                *o = a;
                continue;
            }
            let g = *g as u64;
            let up = (apart(a) * (256 - g) + apart(b) * g + HALF) >> 8 & LANES;
            let dn = (apart(c) * (256 - g) + apart(d) * g + HALF) >> 8 & LANES;
            let v = (up * (256 - f) + dn * f + HALF) >> 8 & LANES;
            *o = (v & 0x00ff_00ff | v >> 24 & 0xff00_ff00) as u32;
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: p.opaque,
    }
}

/// `fit_pix` row by row, which costs less where the four differ.
fn fit_rows(p: &Pix, ow: u64, oh: u64, flip: bool) -> Pix {
    let w = p.w as usize;
    let (xs, xw) = fit_steps(w as u64, ow);
    let (ys, yw) = fit_steps(p.h as u64, oh);
    let (ow, oh) = (ow as usize, oh as usize);
    let mut out: Vec<u32> = vec![0; ow * oh];
    let src = &p.px[..];
    const PAIR: u32 = 0x00ff_00ff;
    const HALF: u32 = 0x0080_0080;
    // The two rows around a centre weighed into one, a pixel's first and third byte apart from its second and fourth.
    let mut even: Vec<u32> = vec![0; w];
    let mut odd: Vec<u32> = vec![0; w];
    for (y, to) in out.chunks_exact_mut(ow.max(1)).enumerate() {
        let row = if flip { oh - 1 - y } else { y };
        let from = ys[row] as usize * w;
        let top = &src[from..from + w];
        let low = &src[from + w..from + 2 * w];
        let f = yw[row];
        let e = 256 - f;
        for (((ev, od), a), c) in even.iter_mut().zip(odd.iter_mut()).zip(top).zip(low) {
            *ev = ((a & PAIR) * e + (c & PAIR) * f + HALF) >> 8 & PAIR;
            *od = ((a >> 8 & PAIR) * e + (c >> 8 & PAIR) * f + HALF) >> 8 & PAIR;
        }
        for ((o, i), g) in to.iter_mut().zip(&xs).zip(&xw) {
            let i = *i as usize;
            let g = *g;
            let (e1, e0) = (even[i + 1], even[i]);
            let (o1, o0) = (odd[i + 1], odd[i]);
            *o = ((e0 * (256 - g) + e1 * g + HALF) >> 8 & PAIR) | ((o0 * (256 - g) + o1 * g + HALF) >> 8 & PAIR) << 8;
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: p.opaque,
    }
}

/// `p` averaged over `f` by `f` blocks.
pub fn shrink_pix(p: &Pix, f: u64) -> Pix {
    let w = p.w.max(0) as usize;
    let h = p.h.max(0) as usize;
    let f = f as usize;
    if f < 2 || w < f || h < f || p.px.len() < w * h {
        return p.clone();
    }
    let ow = w / f;
    let oh = h / f;
    let mut out: Vec<u32> = vec![0; ow * oh];
    let src = &p.px[..];
    if f == 2 {
        const PAIR: u32 = 0x00ff_00ff;
        for (oy, to) in out.chunks_exact_mut(ow).enumerate() {
            let top = &src[oy * 2 * w..oy * 2 * w + ow * 2];
            let low = &src[(oy * 2 + 1) * w..(oy * 2 + 1) * w + ow * 2];
            for ((o, t), l) in to.iter_mut().zip(top.chunks_exact(2)).zip(low.chunks_exact(2)) {
                let even = (t[0] & PAIR) + (t[1] & PAIR) + (l[0] & PAIR) + (l[1] & PAIR);
                let odd = (t[0] >> 8 & PAIR) + (t[1] >> 8 & PAIR) + (l[0] >> 8 & PAIR) + (l[1] >> 8 & PAIR);
                *o = (even >> 2 & PAIR) | (odd >> 2 & PAIR) << 8;
            }
        }
        return Pix {
            w: ow as i32,
            h: oh as i32,
            px: out,
            opaque: p.opaque,
        };
    }
    let mut sums: Vec<u32> = vec![0; ow * 4];
    let full = (f * f) as u32;
    for (oy, to) in out.chunks_exact_mut(ow).enumerate() {
        sums.fill(0);
        for y in oy * f..(oy + 1) * f {
            let line = &src[y * w..y * w + ow * f];
            for (s, block) in sums.chunks_exact_mut(4).zip(line.chunks_exact(f)) {
                for v in block {
                    s[0] += v & 255;
                    s[1] += (v >> 8) & 255;
                    s[2] += (v >> 16) & 255;
                    s[3] += v >> 24;
                }
            }
        }
        for (o, s) in to.iter_mut().zip(sums.chunks_exact(4)) {
            *o = s[0] / full | (s[1] / full) << 8 | (s[2] / full) << 16 | (s[3] / full) << 24;
        }
    }
    Pix {
        w: ow as i32,
        h: oh as i32,
        px: out,
        opaque: p.opaque,
    }
}

/// Where the frame header of JPEG `d` lies, when it comes before the first scan and has four components, and the
/// quantization tables before it: of each its number, where its values start and how many bytes they are.
fn jpeg_tables(d: &[u8]) -> Option<(usize, Vec<(usize, usize, usize)>)> {
    let n = d.len();
    let mut at: usize = 2;
    let mut sof: usize = 0;
    let mut tables: Vec<(usize, usize, usize)> = Vec::new();
    while at + 4 <= n && d[at] == 255 {
        let m = d[at + 1];
        let len = d[at + 2] as usize * 256 + d[at + 3] as usize;
        if m == 0xdb {
            let mut q = at + 4;
            while q < at + 2 + len && q < n {
                let size: usize = if (d[q] >> 4) == 0 { 64 } else { 128 };
                tables.push(((d[q] & 15) as usize, q + 1, size));
                q += 1 + size;
            }
        }
        if m == 0xc0 || m == 0xc1 || m == 0xc2 {
            sof = at;
            break;
        }
        if m == 0xda {
            break;
        }
        at += 2 + len;
    }
    if sof == 0 || sof + 22 > n || d[sof + 9] != 4 {
        return None;
    }
    Some((sof, tables))
}

/// `d` with component `only` kept and the others' coefficients zeroed, so they decode to mid grey; `only` 3 keeps the
/// fourth component, anything else keeps the first three.
fn jpeg_isolate(d: &[u8], only: u64) -> Vec<u8> {
    let Some((sof, tables)) = jpeg_tables(d) else { return Vec::new() };
    let table_of = |c: usize| (d[sof + 12 + c * 3] & 3) as usize;
    let mut kept = [false; 4];
    let mut dropped = [false; 4];
    for c in 0..4 {
        if (c == 3) == (only == 3) {
            kept[table_of(c)] = true;
        } else {
            dropped[table_of(c)] = true;
        }
    }
    let free = (0..4).find(|k| !kept[*k] && !dropped[*k]).unwrap_or(4);
    let shared = (0..4).any(|k| kept[k] && dropped[k]);
    if shared && free == 4 {
        return Vec::new();
    }
    let mut out: Vec<u8> = Vec::with_capacity(d.len() + 69);
    out.extend_from_slice(&d[..sof]);
    for (id, from, size) in tables {
        if id < 4 && dropped[id] && !kept[id] {
            out[from.min(sof)..(from + size).min(sof)].fill(0);
        }
    }
    let mut base = sof;
    if shared {
        out.extend_from_slice(&[255, 0xdb, 0, 67, free as u8]);
        out.resize(out.len() + 64, 0);
        base = sof + 69;
    }
    out.extend_from_slice(&d[sof..]);
    if shared {
        for c in 0..4 {
            if (c == 3) != (only == 3) && kept[table_of(c)] {
                out[base + 12 + c * 3] = free as u8;
            }
        }
    }
    out
}

/// A four-component JPEG as PDF means it, by parts: a reader of plain JPEG files only gives the product of each ink
/// with black, so the planes are recovered by decoding twice with the other planes held at mid grey, which costs a
/// bit of precision.
fn cmyk_by_parts(d: &[u8], invert: bool, shrink: u64) -> Option<Pix> {
    let a = jpeg_isolate(d, 0);
    let b = jpeg_isolate(d, 3);
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let mut cmy = decode_jpeg(&a, shrink)?;
    let kk = decode_jpeg(&b, shrink)?;
    if cmy.px.len() != kk.px.len() {
        return None;
    }
    let inks = ink_table();
    let turn: u32 = if invert { 255 } else { 0 };
    for (v, black) in cmy.px.iter_mut().zip(&kk.px) {
        let k = ((black & 255) * 2).min(255) ^ turn;
        let c = ((*v & 255) * 2).min(255) ^ turn;
        let m = (((*v >> 8) & 255) * 2).min(255) ^ turn;
        let y = (((*v >> 16) & 255) * 2).min(255) ^ turn;
        *v = 0xff00_0000 | ink_from(&inks, c, m, y, k);
    }
    Some(cmy)
}

/// A four-component JPEG as PDF means it: the components are inks, not the inverted values a reader of plain JPEG
/// files assumes. The decoder here gives the four planes as they are, so the picture is decoded once, and each sample
/// is then put through what `cmyk_by_parts` does to it, the lost precision too, so that both give the same picture.
/// A file with a quantization table after its frame header, which `jpeg_isolate` does not see, goes by parts.
fn cmyk_picture(d: &[u8], invert: bool, shrink: u64) -> Option<Pix> {
    let (sof, _) = jpeg_tables(d)?;
    if d[sof..].windows(2).any(|m| m == [0xff, 0xdb]) {
        return cmyk_by_parts(d, invert, shrink);
    }
    let reduced = jpeg_scale(shrink).and_then(|scale| jpeg_words(d, Some(scale)));
    let bias: u32 = if reduced.is_some() { 0 } else { 127 };
    let j = match reduced {
        Some(j) => j,
        None => jpeg_words(d, None)?,
    };
    if !j.inks {
        return cmyk_by_parts(d, invert, shrink);
    }
    // Held at mid grey, an ink is 128, and one turned back from YCCK 127.
    let beside: u32 = if j.ycck { 127 } else { 128 };
    let turn: u32 = if invert { 255 } else { 0 };
    let mut ink = [0u8; 256];
    let mut black = [0u8; 256];
    for v in 0..256u32 {
        ink[v as usize] = ((((v * 128 + bias) / 255) * 2).min(255) ^ turn) as u8;
        black[v as usize] = ((((v * beside + bias) / 255) * 2).min(255) ^ turn) as u8;
    }
    let inks = ink_table();
    let mut px = j.px;
    for v in px.iter_mut() {
        let [c, m, y, k] = v.to_le_bytes();
        *v = 0xff00_0000
            | ink_from(
                &inks,
                ink[c as usize] as u32,
                ink[m as usize] as u32,
                ink[y as usize] as u32,
                black[k as usize] as u32,
            );
    }
    Some(Pix {
        w: j.w as i32,
        h: j.h as i32,
        px,
        opaque: true,
    })
}

/// Sets the alpha of opaque `pix` from channel `ch` of `m`, which may have another size.
fn apply_alpha(pix: &mut Pix, m: &Pix, ch: u32) {
    let w = pix.w.max(0) as usize;
    let h = pix.h.max(0) as usize;
    let mw = m.w.max(0) as usize;
    let mh = m.h.max(0) as usize;
    if mw == 0 || mh == 0 {
        return;
    }
    let sh = ch * 8;
    for (y, to) in pix.px.chunks_exact_mut(w.max(1)).enumerate().take(h) {
        let sy = y * mh / h;
        let Some(from) = m.px.get(sy * mw..(sy + 1) * mw) else { break };
        for (x, o) in to.iter_mut().enumerate() {
            *o = faded(*o, (from[x * mw / w] >> sh) & 255);
        }
    }
    pix.opaque = false;
}

fn is_dct(filters: &[String]) -> bool {
    filters.len() == 1 && (filters[0] == "DCTDecode" || filters[0] == "DCT")
}

/// The reduction `load_image` makes of `shrink` for image `x`: a JPEG is decoded at a half, a quarter or an eighth, so
/// the reductions between those give one picture.
pub fn reduction(p: &Pdf, x: &Object, shrink: u64) -> u64 {
    if shrink < 2 || shrink >= 16 || !is_dct(&p.filter_names(x)) {
        return shrink;
    }
    if shrink >= 8 {
        8
    } else if shrink >= 4 {
        4
    } else {
        2
    }
}

/// The picture of image `x`; `shrink` says how many of its pixels fall on one drawn pixel, so less can be kept.
/// `bits`, when not empty, is the decoded stream of `x`, a one-bit picture; and such a picture leaves its own there.
pub fn load_image(p: &Pdf, res: Option<&Object>, x: &Object, fill: Color, depth: u64, shrink: u64, bits: &mut Vec<u8>) -> R<Option<Pix>> {
    let w = p.num_of(x, "Width", 0.0) as u64;
    let h = p.num_of(x, "Height", 0.0) as u64;
    if w == 0 || h == 0 || w.saturating_mul(h) > 100_000_000 {
        return Ok(None);
    }
    let fl = p.filter_names(x);
    let mask = p.truth(x, "ImageMask");
    let pix: Option<Pix>;
    if is_dct(&fl) {
        let cs = match p.get(x, "ColorSpace") {
            Some(c) => Some(colorspace(p, res, c, 0)?),
            None => None,
        };
        let inv = inverted(p, x);
        if cs.as_ref().is_some_and(|cs| cs.kind == 2) {
            pix = cmyk_picture(p.raw_stream(x), inv, shrink);
        } else {
            let mut got = decode_jpeg(p.raw_stream(x), shrink);
            let cs = cs.unwrap_or_else(|| cs_simple(1));
            if let Some(got) = got.as_mut() {
                // One component that is not plain grey: an ink, a table, or grey the other way round.
                if cs.n == 1 && (cs.kind == 3 || cs.kind == 4 || inv || cs.tone.len() == 256) {
                    let pal = palette(&cs, inv);
                    for v in got.px.iter_mut() {
                        *v = pal[(*v & 255) as usize];
                    }
                } else if cs.kind == 1 && cs.tone.len() == TONE_RGB {
                    tone_words(&cs.tone, &mut got.px);
                }
            }
            pix = got;
        }
    } else {
        let fax = fl.len() == 1 && (fl[0] == "CCITTFaxDecode" || fl[0] == "CCF");
        let jb = fl.len() == 1 && fl[0] == "JBIG2Decode";
        if !fax && !jb && !fl.iter().all(|f| f == "FlateDecode" || f == "Fl" || f == "ASCIIHexDecode" || f == "AHx") {
            return Ok(None);
        }
        let data: Vec<u8> = if !bits.is_empty() {
            std::mem::take(bits)
        } else if fax {
            fax_data(p, x, w, h)
        } else if jb {
            jbig2_data(p, x, w, h)?
        } else {
            p.stream(x)?
        };
        if data.is_empty() {
            return Ok(None);
        }
        let inv = inverted(p, x);
        let plain = shrink > 1 && p.get(x, "SMask").is_none() && p.get(x, "Mask").is_none();
        if mask {
            pix = Some(if plain {
                bits_rgba(w, h, shrink, true, inv, &data, fill)
            } else {
                mask_rgba(w, h, inv, &data, fill)
            });
            *bits = data;
            if plain {
                return Ok(pix);
            }
        } else {
            let bpc = p.num_of(x, "BitsPerComponent", 8.0) as u64;
            if !(bpc == 1 || bpc == 2 || bpc == 4 || bpc == 8 || bpc == 16) {
                return Ok(None);
            }
            let cs = match p.get(x, "ColorSpace") {
                Some(c) => colorspace(p, res, c, 0)?,
                None => cs_simple(0),
            };
            let grey = plain && bpc == 1 && cs.kind == 0;
            pix = Some(if grey {
                bits_rgba(w, h, shrink, false, inv, &data, fill)
            } else {
                toned(&cs, samples_rgba(&cs, w, h, bpc, inv, &data, shrink))
            });
            if bpc == 1 {
                *bits = data;
            }
            if grey {
                return Ok(pix);
            }
        }
    }
    let Some(mut out) = pix else { return Ok(None) };
    if depth == 0 && !mask {
        if let Some(s) = p.get(x, "SMask") {
            if let Some(m) = load_image(p, res, s, fill, 1, shrink, &mut Vec::new())? {
                apply_alpha(&mut out, &m, 0);
            }
        } else if let Some(s) = p.get(x, "Mask") {
            if p.kind(s) == Kind::Stream {
                if let Some(m) = load_image(p, res, s, fill, 1, shrink, &mut Vec::new())? {
                    apply_alpha(&mut out, &m, 3);
                }
            }
        }
    }
    // What a scaled decode left over.
    let left = if out.w > 0 { shrink * out.w as u64 / w } else { 1 };
    if left >= 2 {
        return Ok(Some(shrink_pix(&out, left)));
    }
    Ok(Some(out))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::doc::tests::{page_pdf_of, stream_of};
    use crate::raster::BLACK;

    /// Numbers that look random and are the same every time.
    fn noise(n: u64) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(n as usize);
        let mut x: u64 = 12345;
        for _ in 0..n {
            x = (x * 1103515245 + 12345) % 2147483648;
            out.push((x >> 16 & 255) as u8);
        }
        out
    }

    fn bit_at(d: &[u8], row: u64, x: u64, y: u64) -> u32 {
        (d[(y * row + x / 8) as usize] as u32 >> (7 - x % 8)) & 1
    }

    #[test]
    fn one_bit_samples_are_averaged_the_same_in_every_block_size() {
        let w: u64 = 37;
        let h: u64 = 19;
        let row = (w + 7) / 8;
        let mut d = noise(row * h);
        for (i, v) in d.iter_mut().enumerate() {
            if i % 5 == 0 {
                *v = 255;
            } else if i % 7 == 0 {
                *v = 0;
            }
        }
        for f in [2u64, 3, 4, 5, 8, 16] {
            for invert in [false, true] {
                let grey = bits_rgba(w, h, f, false, invert, &d, BLACK);
                let ink = bits_rgba(
                    w,
                    h,
                    f,
                    true,
                    invert,
                    &d,
                    Color {
                        r: 1.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                );
                let ow = (w + f - 1) / f;
                assert!(grey.w as u64 == ow && grey.h as u64 == (h + f - 1) / f && grey.opaque && !ink.opaque);
                for oy in 0..grey.h as u64 {
                    for ox in 0..ow {
                        let mut n: u32 = 0;
                        for y in oy * f..h.min((oy + 1) * f) {
                            for x in ox * f..w.min((ox + 1) * f) {
                                if (bit_at(&d, row, x, y) == 1) == invert {
                                    n += 1;
                                }
                            }
                        }
                        let a = n * 255 / (f * f) as u32;
                        assert_eq!(grey.px[(oy * ow + ox) as usize], (255 - a) * 0x01_0101 | 0xFF00_0000);
                        let got = ink.px[(oy * ow + ox) as usize];
                        assert!(got >> 24 == a && got >> 8 & 0xFFFF == 0 && (got & 255) + 1 >= a && got & 255 <= a);
                    }
                }
            }
        }
    }

    #[test]
    fn a_stencil_at_full_size_has_ink_where_the_bits_say() {
        let w: u64 = 13;
        let h: u64 = 5;
        let row = (w + 7) / 8;
        let d = noise(row * h);
        for invert in [false, true] {
            let m = mask_rgba(
                w,
                h,
                invert,
                &d,
                Color {
                    r: 0.0,
                    g: 1.0,
                    b: 0.0,
                    a: 1.0,
                },
            );
            assert!(!m.opaque && m.px.len() as u64 == w * h);
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        m.px[(y * w + x) as usize],
                        if (bit_at(&d, row, x, y) == 0) != invert { 0xFF00_FF00u32 } else { 0u32 }
                    );
                }
            }
        }
        // A short stream reads as clear bits.
        let short = mask_rgba(8, 2, false, &[0xF0], BLACK);
        assert!(short.px[0] == 0 && short.px[4] == 0xFF00_0000 && short.px[8] == 0xFF00_0000 && short.px[15] == 0xFF00_0000);
    }

    #[test]
    fn samples_of_every_kind_become_the_same_pixels_as_one_at_a_time() {
        let d = noise(4 * 9 * 6);
        let grey = samples_rgba(&cs_simple(0), 9, 6, 8, false, &d, 1);
        let rgb = samples_rgba(&cs_simple(1), 9, 6, 8, false, &d, 1);
        let cmyk = samples_rgba(&cs_simple(2), 9, 6, 8, false, &d, 1);
        let table = noise(3 * 256);
        let pal = samples_rgba(
            &Cs {
                kind: 3,
                n: 1,
                base: 1,
                lookup: table.clone(),
                tone: Vec::new(),
            },
            9,
            6,
            8,
            false,
            &d,
            1,
        );
        for i in 0..54usize {
            let g = d[i] as u32;
            assert_eq!(grey.px[i], g * 0x01_0101 | 0xFF00_0000);
            assert_eq!(
                rgb.px[i],
                d[i * 3] as u32 | (d[i * 3 + 1] as u32) << 8 | (d[i * 3 + 2] as u32) << 16 | 0xFF00_0000
            );
            assert_eq!(
                cmyk.px[i],
                ink_word(d[i * 4] as u32, d[i * 4 + 1] as u32, d[i * 4 + 2] as u32, d[i * 4 + 3] as u32) | 0xFF00_0000
            );
            let t = d[i] as usize * 3;
            assert_eq!(
                pal.px[i],
                table[t] as u32 | (table[t + 1] as u32) << 8 | (table[t + 2] as u32) << 16 | 0xFF00_0000
            );
        }
        let inv = samples_rgba(&cs_simple(0), 9, 6, 8, true, &d, 1);
        assert_eq!(inv.px[7], (255 - d[7] as u32) * 0x01_0101 | 0xFF00_0000);
        // One bit a pixel, rows padded to whole bytes; then four bits.
        let two = samples_rgba(&cs_simple(0), 11, 3, 1, false, &d, 1);
        for y in 0..3u64 {
            for x in 0..11u64 {
                assert_eq!(
                    two.px[(y * 11 + x) as usize],
                    if bit_at(&d, 2, x, y) == 1 { 0xFFFF_FFFFu32 } else { 0xFF00_0000u32 }
                );
            }
        }
        let four = samples_rgba(&cs_simple(0), 3, 2, 4, false, &[0x0F, 0x80, 0x37, 0xC0], 1);
        assert_eq!(four.px, [0xFF00_0000u32, 0xFFFF_FFFF, 0xFF88_8888, 0xFF33_3333, 0xFF77_7777, 0xFFCC_CCCC]);
        // A stream that ends early reads as zeros.
        let cut = samples_rgba(&cs_simple(1), 2, 2, 8, false, &[1, 2, 3, 4, 5, 6, 7], 1);
        assert_eq!(cut.px, [0xFF03_0201u32, 0xFF06_0504, 0xFF00_0007, 0xFF00_0000]);
    }

    #[test]
    fn samples_averaged_in_blocks_leave_out_what_does_not_fill_a_block() {
        let d = noise(3 * 7 * 5);
        let half = samples_rgba(&cs_simple(1), 7, 5, 8, false, &d, 2);
        assert!(half.w == 3 && half.h == 2);
        for oy in 0..2usize {
            for ox in 0..3usize {
                let mut want: u32 = 0xFF00_0000;
                for c in 0..3usize {
                    let mut sum: u32 = 0;
                    for y in oy * 2..oy * 2 + 2 {
                        for x in ox * 2..ox * 2 + 2 {
                            sum += d[(y * 7 + x) * 3 + c] as u32;
                        }
                    }
                    want |= (sum / 4) << (c * 8);
                }
                assert_eq!(half.px[oy * 3 + ox], want);
            }
        }
        let small = shrink_pix(&samples_rgba(&cs_simple(1), 7, 5, 8, false, &d, 1), 2);
        assert!(small.w == 3 && small.h == 2 && small.px == half.px);
    }

    #[test]
    fn samples_of_one_two_and_four_bits_in_blocks_are_the_full_size_pixels_averaged() {
        let d = noise(600);
        let table = noise(3 * 4);
        let listed = || Cs {
            kind: 3,
            n: 1,
            base: 1,
            lookup: table.clone(),
            tone: Vec::new(),
        };
        let spaces = [(cs_simple(0), 1u64), (listed(), 1), (cs_simple(0), 2), (listed(), 2), (cs_simple(0), 4)];
        let w: u64 = 37;
        let h: u64 = 13;
        for (cs, bpc) in &spaces {
            let row = (w * bpc + 7) / 8;
            for invert in [false, true] {
                // Mostly set bits, mostly clear ones, and a stream that ends in the middle of a row.
                for kind in 0..3u64 {
                    let mut data = d[..(if kind == 2 { row * 7 + 2 } else { row * h }) as usize].to_vec();
                    if kind < 2 {
                        for (i, v) in data.iter_mut().enumerate() {
                            if i % 3 != 0 {
                                *v = if kind == 0 { 255 } else { 0 };
                            }
                        }
                    }
                    let full = samples_rgba(cs, w, h, *bpc, invert, &data, 1);
                    for f in [2u64, 3, 4, 5, 8] {
                        let got = samples_rgba(cs, w, h, *bpc, invert, &data, f);
                        let want = shrink_pix(&full, f);
                        assert!(got.w == want.w && got.h == want.h && got.opaque && got.px == want.px);
                    }
                }
            }
        }
        let four = samples_rgba(&listed(), 4, 1, 2, false, &[0x1B], 1);
        for i in 0..4usize {
            assert_eq!(
                four.px[i],
                table[i * 3] as u32 | (table[i * 3 + 1] as u32) << 8 | (table[i * 3 + 2] as u32) << 16 | 0xFF00_0000
            );
        }
    }

    #[test]
    fn a_picture_brought_to_a_size_is_weighed_from_the_four_pixels_around_each_centre() {
        let d = noise(9 * 7 * 4);
        let mut px: Vec<u32> = Vec::new();
        for i in 0..63usize {
            let a = d[i * 4 + 3] as u32;
            px.push(a << 24 | d[i * 4] as u32 * a / 255 | (d[i * 4 + 1] as u32 * a / 255) << 8 | (d[i * 4 + 2] as u32 * a / 255) << 16);
        }
        let p = Pix {
            w: 9,
            h: 7,
            px: px.clone(),
            opaque: false,
        };
        assert!(!mostly_flat(&p));
        for (ow, oh, flat) in [
            (6u64, 5u64, false),
            (9, 7, false),
            (5, 4, false),
            (8, 7, false),
            (9, 4, false),
            (6, 5, true),
            (9, 7, true),
            (5, 4, true),
            (12, 13, true),
            (12, 13, false),
        ] {
            let got = if flat { fit_flat(&p, ow, oh, false) } else { fit_rows(&p, ow, oh, false) };
            assert!(got.w as u64 == ow && got.h as u64 == oh && !got.opaque && got.px.len() as u64 == ow * oh);
            for y in 0..oh {
                let fy = ((y as f64 + 0.5) * 7.0 / oh as f64 - 0.5).clamp(0.0, 6.0);
                let y0 = (fy as u64).min(5);
                let ty = fy - y0 as f64;
                for x in 0..ow {
                    let fx = ((x as f64 + 0.5) * 9.0 / ow as f64 - 0.5).clamp(0.0, 8.0);
                    let x0 = (fx as u64).min(7);
                    let tx = fx - x0 as f64;
                    for c in [0u32, 8, 16, 24] {
                        let v00 = ((px[(y0 * 9 + x0) as usize] >> c) & 255) as f64;
                        let v01 = ((px[(y0 * 9 + x0 + 1) as usize] >> c) & 255) as f64;
                        let v10 = ((px[(y0 * 9 + 9 + x0) as usize] >> c) & 255) as f64;
                        let v11 = ((px[(y0 * 9 + 9 + x0 + 1) as usize] >> c) & 255) as f64;
                        let want = (v00 * (1.0 - tx) + v01 * tx) * (1.0 - ty) + (v10 * (1.0 - tx) + v11 * tx) * ty;
                        assert!((((got.px[(y * ow + x) as usize] >> c) & 255) as f64 - want).abs() <= 3.0);
                    }
                }
            }
        }
        assert!(fit_flat(&p, 9, 7, false).px == px && fit_rows(&p, 9, 7, false).px == px);
        assert!(fit_pix(&p, 6, 5, false).px == fit_rows(&p, 6, 5, false).px && fit_rows(&p, 6, 5, false).px != fit_flat(&p, 6, 5, false).px);
        // Turned over, it has the same rows, the last one first.
        for (up, down) in [
            (fit_flat(&p, 6, 5, false), fit_flat(&p, 6, 5, true)),
            (fit_rows(&p, 6, 5, false), fit_rows(&p, 6, 5, true)),
        ] {
            for y in 0..5usize {
                assert_eq!(down.px[y * 6..y * 6 + 6], up.px[(4 - y) * 6..(4 - y) * 6 + 6]);
            }
        }
        let plain = Pix {
            w: 4,
            h: 4,
            px: vec![0xFF12_3456u32; 16],
            opaque: true,
        };
        for even in [fit_flat(&plain, 3, 2, false), fit_rows(&plain, 3, 2, false)] {
            assert!(even.opaque && even.px.len() == 6);
            for v in even.px {
                assert_eq!(v, 0xFF12_3456u32);
            }
        }
        // A page of ink on paper, with a small photograph, is flat nearly everywhere, and is worked pixel by pixel.
        let mut page: Vec<u32> = vec![0xFFFF_FFFFu32; 64 * 64];
        for y in 20..24usize {
            for x in 8..56usize {
                page[y * 64 + x] = 0xFF00_0000;
            }
        }
        for y in 40..49usize {
            for x in 30..39usize {
                page[y * 64 + x] = 0xFF00_0000 | d[(y - 40) * 9 + x - 30] as u32 * 0x01_0101;
            }
        }
        let sheet = Pix {
            w: 64,
            h: 64,
            px: page,
            opaque: true,
        };
        assert!(mostly_flat(&sheet));
        let one = fit_pix(&sheet, 40, 40, false);
        let other = fit_rows(&sheet, 40, 40, false);
        assert!(one.px == fit_flat(&sheet, 40, 40, false).px && one.px != other.px);
        for i in 0..1600usize {
            for c in [0u32, 8, 16, 24] {
                let u = one.px[i] >> c & 255;
                let v = other.px[i] >> c & 255;
                assert!(u <= v + 2 && v <= u + 2);
            }
        }
        assert!(one.px[0] == 0xFFFF_FFFFu32 && one.px[13 * 40 + 20] == 0xFF00_0000u32);
    }

    #[test]
    fn inks_mix_into_the_colours_a_press_makes_of_them() {
        // Paper and black are exact; black ink alone is not the black of a screen.
        assert_eq!(ink_word(0, 0, 0, 0), 0xFF_FFFFu32);
        assert_eq!(ink_word(0, 0, 0, 255), 35u32 | 31 << 8 | 32 << 16);
        assert_eq!(ink_word(255, 255, 255, 255), 0);
        // Cyan has no red in it and is far from the blue-green `1 - c` would give; a deep blue is dark.
        let cyan = ink_word(255, 0, 0, 0);
        assert!(cyan & 255 == 0 && (cyan >> 8) & 255 > 165 && (cyan >> 8) & 255 < 190 && cyan >> 16 > 230);
        let blue = ink_word(255, 224, 0, 0);
        assert!(blue & 255 < 60 && (blue >> 8) & 255 < 90 && blue >> 16 > 140 && blue >> 16 < 175);
        // More of an ink never makes a lighter colour, and a little ink is a little colour.
        for ink in 0..4u64 {
            let mut before: u32 = 255 * 3;
            for v in 0..256u32 {
                let w = ink_word(
                    if ink == 0 { v } else { 0 },
                    if ink == 1 { v } else { 0 },
                    if ink == 2 { v } else { 0 },
                    if ink == 3 { v } else { 0 },
                );
                let sum = (w & 255) + ((w >> 8) & 255) + (w >> 16);
                assert!(sum <= before && sum + 6 >= before);
                before = sum;
            }
        }
        // The table made for a picture gives what the inks give one at a time.
        let t = ink_table();
        for i in 0..4096u32 {
            let c = (i * 37) & 255;
            let m = (i * 101 + (i >> 4)) & 255;
            let y = (i * 7 + (i >> 8) * 51) & 255;
            let k = if i % 3 == 0 { 0u32 } else { (i * 13) & 255 };
            assert_eq!(ink_from(&t, c, m, y, k), ink_word(c, m, y, k));
        }
        assert!(ink_from(&t, 255, 255, 255, 255) == 0 && ink_from(&t, 0, 0, 0, 0) == 0xFF_FFFFu32);
        // A fill has the colour a picture of the same inks has.
        let c = ink_color(1.0, 0.88, 0.0, 0.0);
        assert_eq!(fill_word(c), blue);
        let grey = ink_color(0.0, 0.0, 0.0, 2.0);
        assert_eq!(fill_word(grey), ink_word(0, 0, 0, 255));
    }

    fn t_be32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_be_bytes());
    }

    fn t_fixed(out: &mut Vec<u8>, v: f64) {
        let whole = (v * 65536.0 + (if v < 0.0 { -0.5 } else { 0.5 })) as i64;
        t_be32(out, (if whole < 0 { whole + 4294967296 } else { whole }) as u32);
    }

    /// A colour of a profile's connection space as a tag.
    fn t_xyz(x: f64, y: f64, z: f64) -> Vec<u8> {
        let mut out: Vec<u8> = b"XYZ ".to_vec();
        t_be32(&mut out, 0);
        for v in [x, y, z] {
            t_fixed(&mut out, v);
        }
        out
    }

    /// A curve as a tag: no numbers is a straight line, one is a power in 256ths, more are a table.
    fn t_curve(points: &[u32]) -> Vec<u8> {
        let mut out: Vec<u8> = b"curv".to_vec();
        t_be32(&mut out, 0);
        t_be32(&mut out, points.len() as u32);
        for v in points {
            out.push((v >> 8) as u8);
            out.push((v & 255) as u8);
        }
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out
    }

    /// The curve sRGB has, as a tag of numbers for a formula.
    fn t_srgb_curve() -> Vec<u8> {
        let mut out: Vec<u8> = b"para".to_vec();
        t_be32(&mut out, 0);
        t_be32(&mut out, 3u32 << 16);
        for v in [2.4f64, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045] {
            t_fixed(&mut out, v);
        }
        out
    }

    /// A profile for colours of kind `space` holding `tags`.
    pub fn t_profile(space: &str, tags: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut out: Vec<u8> = vec![0; 128];
        out[16..20].copy_from_slice(space.as_bytes());
        out[20..24].copy_from_slice(b"XYZ ");
        t_be32(&mut out, tags.len() as u32);
        let mut at = 132 + tags.len() * 12;
        for (name, body) in tags {
            out.extend_from_slice(name.as_bytes());
            t_be32(&mut out, at as u32);
            t_be32(&mut out, body.len() as u32);
            at += body.len();
        }
        for (_, body) in tags {
            out.extend_from_slice(body);
        }
        out
    }

    /// Three primaries, those of sRGB or wider ones, each with `curve`.
    pub fn t_rgb_profile(wide: bool, curve: Vec<u8>) -> Vec<u8> {
        let prim = if wide {
            [0.5151f64, 0.2412, -0.0011, 0.2919, 0.6922, 0.0419, 0.1572, 0.0666, 0.7841]
        } else {
            [
                0.4360747f64,
                0.2225045,
                0.0139322,
                0.3850649,
                0.7168786,
                0.0971045,
                0.1430804,
                0.0606169,
                0.7141733,
            ]
        };
        t_profile(
            "RGB ",
            &[
                ("rXYZ", t_xyz(prim[0], prim[1], prim[2])),
                ("gXYZ", t_xyz(prim[3], prim[4], prim[5])),
                ("bXYZ", t_xyz(prim[6], prim[7], prim[8])),
                ("rTRC", curve.clone()),
                ("gTRC", curve.clone()),
                ("bTRC", curve.clone()),
            ],
        )
    }

    fn t_near(got: u32, r: u32, g: u32, b: u32) -> bool {
        let mut off: u32 = 0;
        for (sh, want) in [(0u32, r), (8u32, g), (16u32, b)] {
            off = off.max(((got >> sh) & 255).abs_diff(want));
        }
        off <= 1
    }

    #[test]
    fn a_profile_of_three_primaries_and_curves_turns_its_colours_into_srgb_and_one_that_is_srgb_turns_nothing() {
        // sRGB in its own words, by formula: nothing to do.
        assert!(icc_tone(&t_rgb_profile(false, t_srgb_curve()), 3).is_empty());
        // Wider primaries with the same curve.
        let wide = icc_tone(&t_rgb_profile(true, t_srgb_curve()), 3);
        assert_eq!(wide.len(), TONE_RGB);
        let mut px: Vec<u32> = vec![0xAB204080u32, 0xAB204080, 0x000000FF, 0x0000FF00, 0x00FFFFFF, 0];
        tone_words(&wide, &mut px);
        assert!(t_near(px[0], 138, 59, 21) && px[0] >> 24 == 0xAB && px[1] == px[0]);
        assert!(px[2] == 0xFF && px[3] == 0xFF00 && px[4] == 0xFFFFFF && px[5] == 0);
        assert!(t_near(tone_color(&wide, 128.0 / 255.0, 64.0 / 255.0, 32.0 / 255.0), 138, 59, 21));
        // The curve as a power and as a table of one step: a straight line.
        let power = icc_tone(&t_rgb_profile(true, t_curve(&[563])), 3);
        assert!(t_near(tone_color(&power, 128.0 / 255.0, 64.0 / 255.0, 32.0 / 255.0), 139, 57, 11) && power[128] == 900);
        // Each primary has its own curve.
        let srgb = [
            0.4360747f64,
            0.2225045,
            0.0139322,
            0.3850649,
            0.7168786,
            0.0971045,
            0.1430804,
            0.0606169,
            0.7141733,
        ];
        let mixed = icc_tone(
            &t_profile(
                "RGB ",
                &[
                    ("rXYZ", t_xyz(srgb[0], srgb[1], srgb[2])),
                    ("gXYZ", t_xyz(srgb[3], srgb[4], srgb[5])),
                    ("bXYZ", t_xyz(srgb[6], srgb[7], srgb[8])),
                    ("rTRC", t_curve(&[])),
                    ("gTRC", t_curve(&[563])),
                    ("bTRC", t_curve(&[768])),
                ],
            ),
            3,
        );
        let mut one: Vec<u32> = vec![0x00808080u32];
        tone_words(&mixed, &mut one);
        assert!(one[0] == 0x006481BCu32 && mixed[128] == 2056 && mixed[256 + 128] == 900 && mixed[512 + 128] == 518);
        // sRGB as the usual profile has it, primaries to four places and a table for the curve: a level off here and there.
        let mut points: Vec<u32> = Vec::new();
        for i in 0..1024u32 {
            let x = i as f64 / 1023.0;
            let light = if x < 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
            points.push((light * 65535.0 + 0.5) as u32);
        }
        let usual = t_profile(
            "RGB ",
            &[
                ("rXYZ", t_xyz(0.4361, 0.2225, 0.0139)),
                ("gXYZ", t_xyz(0.3851, 0.7169, 0.0971)),
                ("bXYZ", t_xyz(0.1431, 0.0606, 0.7141)),
                ("rTRC", t_curve(&points)),
                ("gTRC", t_curve(&points)),
                ("bTRC", t_curve(&points)),
            ],
        );
        assert!(icc_tone(&usual, 3).is_empty());
        let soft = icc_tone(&t_rgb_profile(false, t_curve(&[461])), 3);
        assert!(t_near(tone_color(&soft, 128.0 / 255.0, 64.0 / 255.0, 32.0 / 255.0), 146, 81, 43));
        let line = icc_tone(&t_rgb_profile(false, t_curve(&[])), 3);
        let two = icc_tone(&t_rgb_profile(false, t_curve(&[0, 65535])), 3);
        assert!(line.len() == TONE_RGB && line == two && line[128] == 2056 && line[256 + 255] == 4096);
        // Grey: by a power, and by a table.
        let grey = icc_tone(&t_profile("GRAY", &[("kTRC", t_curve(&[461]))]), 1);
        assert!(grey.len() == 256 && grey[128] == 146 && grey[64] == 81 && grey[0] == 0 && grey[255] == 255);
        let table = icc_tone(&t_profile("GRAY", &[("kTRC", t_curve(&[0, 13107, 65535]))]), 1);
        assert!(table[128] == 124 && table[64] == 89);
        assert!(icc_tone(&t_profile("GRAY", &[("kTRC", t_srgb_curve())]), 1).is_empty());
        // What is not such a profile is left alone: one with a table for whole colours, one cut short, one of another kind.
        let full = t_rgb_profile(true, t_srgb_curve());
        assert!(icc_tone(&full[0..300], 3).is_empty() && icc_tone(&full[0..100], 3).is_empty() && icc_tone(&full, 1).is_empty());
        let wider = [
            ("rXYZ", t_xyz(0.5151, 0.2412, -0.0011)),
            ("gXYZ", t_xyz(0.2919, 0.6922, 0.0419)),
            ("bXYZ", t_xyz(0.1572, 0.0666, 0.7841)),
        ];
        let curves = [("rTRC", t_curve(&[563])), ("gTRC", t_curve(&[563])), ("bTRC", t_curve(&[563]))];
        let lut = t_profile("RGB ", &[&[("A2B0", t_curve(&[]))], &wider[..], &curves[..]].concat());
        assert!(icc_tone(&lut, 3).is_empty());
        let no_blue = t_profile("RGB ", &[&wider[..2], &curves[..]].concat());
        assert!(icc_tone(&no_blue, 3).is_empty());
    }

    #[test]
    fn profile_bytes_that_are_not_a_profile_never_trap() {
        for seed in 0..500u64 {
            let mut d = noise(300 + seed % 500);
            d[20..24].copy_from_slice(b"XYZ ");
            for (at, name) in [
                (132usize, "rXYZ"),
                (144, "gXYZ"),
                (156, "bXYZ"),
                (168, "rTRC"),
                (180, "gTRC"),
                (192, "bTRC"),
                (204, "kTRC"),
            ] {
                d[at..at + 4].copy_from_slice(name.as_bytes());
            }
            for space in ["RGB ", "GRAY"] {
                d[16..20].copy_from_slice(space.as_bytes());
                let tone = icc_tone(&d, if space == "GRAY" { 1 } else { 3 });
                assert!(tone.is_empty() || tone.len() == 256 || tone.len() == TONE_RGB);
                let mut px: Vec<u32> = vec![0x00FFFFFFu32, 0x00123456, 0];
                tone_words(&tone, &mut px);
            }
        }
    }

    #[test]
    fn a_profile_of_noise_with_its_tags_in_place_never_traps() {
        let names = ["rXYZ", "gXYZ", "bXYZ", "rTRC", "gTRC", "bTRC", "kTRC"];
        let mut made = [0u32; 4];
        for seed in 0..500u64 {
            // Seven tags, each somewhere in the noise, the curves of either kind or neither: primaries of any size.
            let mut d = noise(300 + seed);
            d[20..24].copy_from_slice(b"XYZ ");
            d[128..132].copy_from_slice(&7u32.to_be_bytes());
            for (k, name) in names.iter().enumerate() {
                let at = 132 + k * 12;
                let body = 216 + (seed as usize * 13 + k * 29) % (d.len() - 228);
                d[at..at + 4].copy_from_slice(name.as_bytes());
                d[at + 4..at + 8].copy_from_slice(&(body as u32).to_be_bytes());
                if k >= 3 && (seed + k as u64) % 3 > 0 {
                    d[body..body + 4].copy_from_slice(if (seed + k as u64) % 3 == 1 { b"curv" } else { b"para" });
                }
            }
            for space in ["RGB ", "GRAY"] {
                d[16..20].copy_from_slice(space.as_bytes());
                let tone = icc_tone(&d, if space == "GRAY" { 1 } else { 3 });
                assert!(tone.is_empty() || tone.len() == 256 || tone.len() == TONE_RGB);
                made[tone.len() / 256] += 1;
                let mut px: Vec<u32> = vec![0x00FFFFFFu32, 0x00123456, 0];
                tone_words(&tone, &mut px);
                tone_color(&tone, 0.2, 0.9, 1.0);
            }
        }
        assert!(made[1] > 100 && made[3] > 100);
    }

    #[test]
    fn sizes_and_depths_no_picture_should_have_never_trap() {
        let d = noise(64);
        // No pixels at all; blocks of none; a depth that is not one; more inks than four.
        let none = samples_rgba(&cs_simple(1), 0, 5, 8, false, &d, 1);
        assert!(none.w == 0 && none.h == 5 && none.px.is_empty());
        assert!(samples_rgba(&cs_simple(0), 3, 0, 1, false, &d, 4).px.is_empty());
        assert!(bits_rgba(9, 3, 0, true, false, &d, BLACK).px.len() == 27);
        for bpc in [0u64, 3, 5, 6, 7, 12, 16, 40, u64::MAX] {
            for kind in [0u8, 1, 2, 3] {
                assert!(samples_rgba(&cs_simple(kind), 5, 2, bpc, kind == 0, &d, 1).px.len() == 10);
                assert!(samples_rgba(&cs_simple(kind), 5, 2, bpc, false, &d, 2).px.len() == 2);
            }
        }
        let five = Cs {
            kind: 4,
            n: 5,
            base: 0,
            lookup: Vec::new(),
            tone: Vec::new(),
        };
        for bpc in [4u64, 8, 16] {
            assert!(samples_rgba(&five, 2, 2, bpc, false, &d, 1).px.len() == 4 && samples_rgba(&five, 2, 2, bpc, false, &d, 2).px.len() == 1);
        }
        // A picture too small to weigh from is given back as it is, and so is one with fewer pixels than its size says.
        let dot = Pix {
            w: 1,
            h: 3,
            px: vec![1, 2, 3],
            opaque: true,
        };
        assert!(fit_pix(&dot, 4, 4, false).px == dot.px);
        let short = Pix {
            w: 4,
            h: 4,
            px: vec![7; 10],
            opaque: true,
        };
        assert!(fit_pix(&short, 2, 2, false).px == short.px && shrink_pix(&short, 2).px == short.px && shrink_pix(&short, 3).px == short.px);
        let mut over = Pix {
            w: 2,
            h: 2,
            px: vec![0xFFFF_FFFF; 4],
            opaque: true,
        };
        apply_alpha(
            &mut over,
            &Pix {
                w: 3,
                h: 3,
                px: vec![0xFF00_0080; 4],
                opaque: true,
            },
            0,
        );
        assert!(!over.opaque && over.px[0] == 0x8080_8080 && over.px[3] == 0xFFFF_FFFF);
    }

    #[test]
    fn colour_spaces_of_every_kind_are_read_and_a_profile_or_a_tint_is_worked_out_once() {
        let wide = t_rgb_profile(true, t_curve(&[563]));
        let soft = t_profile("GRAY", &[("kTRC", t_curve(&[461]))]);
        let pdf = page_pdf_of(
            "100",
            "100",
            b"",
            "/ColorSpace << /Spot 5 0 R /Deep 10 0 R >>",
            &[
                b"[/Separation /Gold /DeviceCMYK 6 0 R]".to_vec(),
                b"<< /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >>".to_vec(),
                b"[/ICCBased 8 0 R]".to_vec(),
                stream_of("/N 3", &wide),
                b"[/Indexed 7 0 R 1 <808080 FFFFFF>]".to_vec(),
                b"[/ICCBased 11 0 R]".to_vec(),
                stream_of("/N 1", &soft),
                b"[/DeviceN [/Gold /Silver] /DeviceRGB 6 0 R]".to_vec(),
                b"<< /A /Spot /B /DeviceRGB /C /Nothing /D /CMYK /E [/Lab << >>] /F [/ICCBased 14 0 R] /G [/Separation /Gold /DeviceGray 6 0 R] /H /Deep >>"
                    .to_vec(),
                stream_of("/N 4", &wide),
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let res = p.page(0).unwrap().res;
        let obj = |n: u32| p.obj((n, 0)).unwrap();
        let named = |key: &str| colorspace(&p, res, p.get(obj(13), key).unwrap(), 0).unwrap();
        for _ in 0..2 {
            let spot = colorspace(&p, res, obj(5), 0).unwrap();
            assert!(spot.kind == 4 && spot.n == 1 && spot.lookup.len() == 768 && spot.tone.is_empty());
            let full = ink_word(0, 255, 255, 0);
            assert!(spot.lookup[..3] == [255, 255, 255] && spot.lookup[765..] == [full as u8, (full >> 8) as u8, (full >> 16) as u8]);
            assert!(named("A").lookup == spot.lookup);
            let rgb = colorspace(&p, res, obj(7), 0).unwrap();
            assert!(rgb.kind == 1 && rgb.n == 3 && rgb.tone == icc_tone(&wide, 3) && rgb.tone.len() == TONE_RGB);
            // A table of colours is in sRGB already.
            let listed = colorspace(&p, res, obj(9), 0).unwrap();
            let mut first = [0x0080_8080u32];
            tone_words(&rgb.tone, &mut first);
            assert!(listed.kind == 3 && listed.n == 1 && listed.base == 1 && listed.tone.is_empty() && first[0] != 0x0080_8080);
            assert_eq!(listed.lookup, [first[0] as u8, (first[0] >> 8) as u8, (first[0] >> 16) as u8, 255, 255, 255]);
            let grey = named("H");
            assert!(grey.kind == 0 && grey.n == 1 && grey.tone.len() == 256 && grey.tone[128] == 146);
            let two = colorspace(&p, res, obj(12), 0).unwrap();
            assert!(two.kind == 4 && two.n == 2 && two.lookup.is_empty());
            assert!(named("B").kind == 1 && named("C").kind == 0 && named("D").kind == 2 && named("E").kind == 5 && named("E").n == 3);
            // Four components with a profile are inks all the same; one ink over grey is a tint of grey.
            assert!(named("F").kind == 2 && named("F").n == 4 && named("F").tone.is_empty());
            let pale = named("G");
            assert!(pale.kind == 4 && pale.lookup.len() == 768 && pale.lookup[..3] == [0, 0, 0] && pale.lookup[765..] == [0, 0, 0]);
            assert!(p.tones.borrow().len() == 2 && p.tints.borrow().len() == 1);
        }
    }

    /// A grey JPEG of 20 by 12, each pixel `20 + 10 x + 3 y`.
    const GREY: &str = "\
        ffd8ffe000104a46494600010100000100010000ffdb0043000302020302020303030304030304050805050404050a070706080c0a0c0c0b0a0b0b0d0e12100d0e110e0b0b10\
        16101113141515150c0f171816141812141514ffc0000b08000c001401011100ffc4001500010100000000000000000000000000000809ffc4001f1000000505010100000000\
        000000000000000307225104050623331525ffda0008010100003f002c24964e2d80d6492c9c5b01698d593e494d12ad24a42f4b6035924a42f4b602d31aa42fc929a3ffd9";
    /// A colour JPEG of 20 by 12, each pixel `30 + 10 x`, `200 - 8 y - 3 x`, `40 + 6 y + 4 x`, its colour at half the size.
    const RGB: &str = "\
        ffd8ffe000104a46494600010100000100010000ffdb0043000302020302020303030304030304050805050404050a070706080c0a0c0c0b0a0b0b0d0e12100d0e110e0b0b10\
        16101113141515150c0f171816141812141514ffdb00430103040405040509050509140d0b0d1414141414141414141414141414141414141414141414141414141414141414\
        141414141414141414141414141414141414ffc0001108000c001403012200021101031101ffc40017000003010000000000000000000000000000060704ffc4001e10000103\
        040300000000000000000000000003042201062131051323ffc40017010003010000000000000000000000000004050608ffc400201100010302070000000000000000000000\
        03000206040511132122314171ffda000c03010002110311003f00c2c2e4d4c646172ea644f8f7eb62432307eb6240d4717069c25309b58f62b3a372f9d2604d907eb75d2405\
        3b62e0c3a5ac036b1e5b7c5fffd9";
    /// The same colours of 20 by 12 stored as red, green and blue, which Adobe's marker says and the components' names too.
    const RGB_KEPT: &str = "\
        ffd8ffee000e41646f626500640000000000ffdb0043000302020302020303030304030304050805050404050a070706080c0a0c0c0b0a0b0b0d0e12100d0e110e0b0b101610\
        1113141515150c0f171816141812141514ffc0001108000c001403521100471100421100ffc4001800010101010100000000000000000000000708060509ffc4002410000005\
        0304020300000000000000000000040506230722a1023243810335131424ffda000c03520047004200003f0095e9270f41656ea4ee9722726d323647816ad24e1e81fadd49dd\
        2e42ab6991b23c0ad1b5ea7c43126ea4cfaa5c84820c8fcda63c0f1da9270f438ab6ba72e90639b4925acb05ab49387a07eb6ba72e902ab6924b5960ad1b5ea7c43126d74e7c\
        faa40904124b7d6d360fffd9";
    /// Four inks, 16 by 16, in flat blocks of 8: none, all cyan; all black, and 64, 128, 192 and 32. Stored the other
    /// way round, as Photoshop has it, with all four on one table.
    const CMYK: &str = "\
        ffd8ffee000e41646f626500640000000000ffdb0043000101010101010101010101010101010101010101010101010101010101010101010101010101010101010101010101\
        0101010101010101010101010101010101ffc000140800100010044311004d11005911004b1100ffc4001600010101000000000000000000000000000b000affc40014100100\
        000000000000000000000000000000ffda000e0443004d0059004b00003f00dfc37f0dfc37f0007491fe12003b3fe3ff000ff9be1fffd9";
    /// Four inks, 24 by 20, each changing from pixel to pixel, the last three at half the size.
    const CMYK_SUB: &str = "\
        ffd8ffee000e41646f626500640000000000ffdb0043000503040404030504040405050506070c08070707070f0b0b090c110f1212110f111113161c1713141a151111182118\
        1a1d1d1f1f1f13172224221e241c1e1f1effc000140800140018044322004d11005911004b1100ffc400190001010100030000000000000000000000080006050709ffc4002c\
        1000010203030b05000000000000000000000643032341010207041415173553648192a2f025335191a1ffda000e0443004d0059004b00003f0049af5c0febd70402f5c0febd\
        70ddebb78bee3a7b0458e46ef1256feecef9a87f5eb844bd708b5dbc5f70c6476c485e503da856fea57e77e9e802f5c0febd708818e71946fe2f5da0e70458e473b8931224d9\
        97ab50febd70888b38ca37f17aed18c8ed890bca07b50c489a4afccbdf67ffd9";
    /// The same four inks at full size, sent in passes.
    const CMYK_PROG: &str = "\
        ffd8ffee000e41646f626500640000000000ffdb0043000503040404030504040405050506070c08070707070f0b0b090c110f1212110f111113161c1713141a151111182118\
        1a1d1d1f1f1f13172224221e241c1e1f1effc200140800140018044311004d11005911004b1100ffc40017000101010100000000000000000000000006070008ffda000e0443\
        004d0059004b00000001a4d1265449fe72627f9d19e809943134ff0039333fce8cf404fa18b27f9c999fe7463fffc4001510010100000000000000000000000000000004ffda\
        0008014300010502bd7af5ebd7af5ebdffc40017100101010100000000000000000000000000140213ffda0008014d00010502b56ad5ab56baedd76ebb7fffc4001510010100\
        000000000000000000000000000004ffda00080159000105028912244891224489ffc4001810000301010000000000000000000000000003040102ffda0008014b00010502a5\
        c52e29714b8a5c52e29eb4a7ad29eb4fffc4001510010100000000000000000000000000000001ffda0008014300063f02aaaaaaaaafffc40015100101000000000000000000\
        00000000000031ffda0008014d00063f02aaaaaaaaafffc40014100100000000000000000000000000000030ffda0008015900063f021fffc400141001000000000000000000\
        00000000000030ffda0008014b00063f021fffc40014100100000000000000000000000000000030ffda0008014300013f21100003ffc4001410010000000000000000000000\
        0000000030ffda0008014d00013f211fff00927fffc4001510010100000000000000000000000000000041ffda0008015900013f2194a5294a5297ffc4001610010101000000\
        00000000000000000000210031ffda0008014b00013f21d5b56d5b56d5b565b2d96dffda000e0443004d0059004b000000108b89a8cedfffc400141001000000000000000000\
        00000000000030ffda0008014300013f101aaaabffc4001710000301000000000000000000000000000011f020ffda0008014d00013f10a6532994ca653c36ff00ffc4001410\
        0100000000000000000000000000000030ffda0008015900013f101fff00ff00ffc40014100100000000000000000000000000000030ffda0008014b00013f1015555556319f\
        ffd9";

    fn hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks_exact(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }

    /// A sum to tell one run of bytes from another.
    fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
        bytes.fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
    }

    #[test]
    fn a_grey_jpeg_is_decoded_whole_and_at_a_half_a_quarter_and_an_eighth() {
        let d = hex(GREY);
        let full = decode_picture(&d).unwrap();
        assert!(full.w == 20 && full.h == 12 && full.opaque && full.px.len() == 240);
        for y in 0..12u32 {
            for x in 0..20u32 {
                let v = full.px[(y * 20 + x) as usize];
                assert!(v == (v & 255) * 0x01_0101 | 0xFF00_0000 && (v & 255).abs_diff(20 + 10 * x + 3 * y) <= 2);
            }
        }
        // The sums are of what libjpeg makes of the file at each size.
        for (shrink, w, h, sum) in [
            (1u64, 20, 12, 0x005c_4164_e9bf_0d11u64),
            (2, 10, 6, 0xb842_4217_32d7_4559),
            (3, 10, 6, 0xb842_4217_32d7_4559),
            (4, 5, 3, 0xb810_61cc_c3b8_fc6a),
            (7, 5, 3, 0xb810_61cc_c3b8_fc6a),
            (8, 3, 2, 0x5aa5_9026_b78a_4d54),
            (64, 3, 2, 0x5aa5_9026_b78a_4d54),
        ] {
            let got = decode_jpeg(&d, shrink).unwrap();
            assert!(got.w == w && got.h == h && got.opaque && got.px.len() == (w * h) as usize);
            assert!(got.px.iter().all(|v| *v == (v & 255) * 0x01_0101 | 0xFF00_0000));
            assert_eq!(fnv(got.px.iter().map(|v| *v as u8)), sum);
        }
        assert!(decode_jpeg(&d, 1).unwrap().px == full.px);
    }

    #[test]
    fn a_colour_jpeg_is_decoded_whole_and_at_a_half_a_quarter_and_an_eighth() {
        let d = hex(RGB);
        let full = decode_picture(&d).unwrap();
        assert!(full.w == 20 && full.h == 12 && full.opaque && full.px.len() == 240);
        for y in 0..12u32 {
            for x in 0..20u32 {
                let v = full.px[(y * 20 + x) as usize];
                assert!(v >> 24 == 255);
                for (sh, want) in [(0u32, 30 + 10 * x), (8, 200 - 8 * y - 3 * x), (16, 40 + 6 * y + 4 * x)] {
                    assert!(((v >> sh) & 255).abs_diff(want) <= 10);
                }
            }
        }
        for (shrink, w, h, sum) in [
            (1u64, 20, 12, 0xc5a4_9c2c_1a1c_dbdeu64),
            (2, 10, 6, 0xcadd_fac7_e1a2_00f1),
            (3, 10, 6, 0xcadd_fac7_e1a2_00f1),
            (4, 5, 3, 0x4eed_79e6_1741_c3d4),
            (7, 5, 3, 0x4eed_79e6_1741_c3d4),
            (8, 3, 2, 0x3f3b_cef5_440d_0d3f),
            (64, 3, 2, 0x3f3b_cef5_440d_0d3f),
        ] {
            let got = decode_jpeg(&d, shrink).unwrap();
            assert!(got.w == w && got.h == h && got.opaque && got.px.len() == (w * h) as usize && got.px.iter().all(|v| v >> 24 == 255));
            assert_eq!(fnv(got.px.iter().flat_map(|v| v.to_le_bytes().into_iter().take(3))), sum);
        }
    }

    #[test]
    fn a_colour_jpeg_stored_as_red_green_and_blue_is_decoded_as_it_is() {
        let d = hex(RGB_KEPT);
        let full = decode_picture(&d).unwrap();
        assert!(full.w == 20 && full.h == 12 && full.opaque && full.px.len() == 240);
        for y in 0..12u32 {
            for x in 0..20u32 {
                let v = full.px[(y * 20 + x) as usize];
                assert!(v >> 24 == 255);
                for (sh, want) in [(0u32, 30 + 10 * x), (8, 200 - 8 * y - 3 * x), (16, 40 + 6 * y + 4 * x)] {
                    assert!(((v >> sh) & 255).abs_diff(want) <= 2);
                }
            }
        }
        // Without Adobe's marker the names of the components, R, G and B, say the same.
        assert!(d[2..4] == [0xff, 0xee] && d[18..20] == [0xff, 0xdb]);
        let named = [&d[..2], &d[18..]].concat();
        for (shrink, w, h, sum) in [
            (1u64, 20, 12, 0x225b_30fd_d3c2_5fa1u64),
            (2, 10, 6, 0xaabc_36b8_2a4f_3d0c),
            (5, 5, 3, 0x42b8_a580_c913_7d48),
            (8, 3, 2, 0xb79f_da90_69d4_11b0),
        ] {
            let got = decode_jpeg(&d, shrink).unwrap();
            assert!(got.w == w && got.h == h && got.opaque && got.px.len() == (w * h) as usize && got.px.iter().all(|v| v >> 24 == 255));
            assert_eq!(fnv(got.px.iter().flat_map(|v| v.to_le_bytes().into_iter().take(3))), sum);
            assert!(decode_jpeg(&named, shrink).unwrap().px == got.px);
        }
        // Named otherwise, they are luminance and two of colour.
        let mut other = named.clone();
        let sof = other.windows(2).position(|m| m == [0xff, 0xc0]).unwrap();
        let sos = other.windows(2).position(|m| m == [0xff, 0xda]).unwrap();
        for c in 0..3 {
            assert!(other[sof + 10 + c * 3] == b"RGB"[c] && other[sos + 5 + c * 2] == b"RGB"[c]);
            other[sof + 10 + c * 3] = c as u8 + 1;
            other[sos + 5 + c * 2] = c as u8 + 1;
        }
        let turned = decode_picture(&other).unwrap();
        assert!(turned.w == 20 && turned.h == 12 && turned.px != full.px);
    }

    #[test]
    fn a_jpeg_of_four_inks_is_decoded_as_the_inks_a_pdf_means() {
        let d = hex(CMYK);
        // The four planes as the file has them, whole and smaller, by the sums of what libjpeg makes of it.
        for (scale, side, sum) in [
            (None, 16usize, 0x8cb7_6453_6d66_4d25u64),
            (Some(JpegScale::Half), 8, 0xe15e_b55b_bcf9_0e25),
            (Some(JpegScale::Quarter), 4, 0xda7d_dc03_92eb_9185),
            (Some(JpegScale::Eighth), 2, 0x6d5d_4801_82db_ee13),
        ] {
            let raw = jpeg_words(&d, scale).unwrap();
            assert!(raw.w == side && raw.h == side && raw.inks && !raw.ycck && raw.px.len() == side * side);
            assert_eq!(fnv(raw.px.iter().flat_map(|v| v.to_le_bytes())), sum);
        }
        // Read as a plain JPEG file, each of the first three is seen through the fourth.
        let plain = decode_picture(&d).unwrap();
        assert!(plain.w == 16 && plain.h == 16 && plain.opaque);
        assert_eq!(
            [plain.px[0], plain.px[15], plain.px[15 * 16], plain.px[255]],
            [0xFFFF_FFFFu32, 0xFFFF_FF00, 0xFF00_0000, 0xFF37_6FA7]
        );
        // Read as a PDF means it, with `/Decode [1 0 1 0 1 0 1 0]` for a file stored the other way round.
        let inks = |c: u32, m: u32, y: u32, k: u32| ink_word(c, m, y, k) | 0xFF00_0000;
        let full = cmyk_picture(&d, true, 1).unwrap();
        assert!(full.w == 16 && full.h == 16 && full.opaque);
        for y in 0..16usize {
            for x in 0..16usize {
                let want = match (x / 8, y / 8) {
                    (0, 0) => inks(0, 0, 0, 0),
                    (1, 0) => inks(255, 0, 0, 0),
                    (0, 1) => inks(0, 0, 0, 255),
                    _ => inks(63, 127, 191, 31),
                };
                assert_eq!(full.px[y * 16 + x], want);
            }
        }
        for (shrink, side) in [(2u64, 8usize), (3, 8), (4, 4), (8, 2), (40, 2)] {
            let got = cmyk_picture(&d, true, shrink).unwrap();
            assert!(got.w as usize == side && got.h as usize == side && got.opaque && got.px.len() == side * side);
            let corners = [got.px[0], got.px[side - 1], got.px[side * (side - 1)], got.px[side * side - 1]];
            assert_eq!(corners, [inks(0, 0, 0, 0), inks(255, 0, 0, 0), inks(0, 0, 0, 255), inks(65, 129, 193, 33)]);
        }
        // Without the `/Decode`, paper is all four inks.
        let dark = cmyk_picture(&d, false, 1).unwrap();
        assert_eq!(
            [dark.px[0], dark.px[15], dark.px[255]],
            [inks(255, 255, 255, 255), inks(0, 255, 255, 255), inks(192, 128, 64, 224)]
        );
        // What is not a picture of four inks is none.
        assert!(cmyk_picture(&hex(RGB), false, 1).is_none() && cmyk_picture(&hex(GREY), true, 2).is_none() && cmyk_picture(&d[..60], true, 1).is_none());
    }

    /// `d`, a JPEG whose four components share table 0, with a copy of that table as table 1 for the fourth.
    fn own_black_table(d: &[u8]) -> Vec<u8> {
        let (sof, tables) = jpeg_tables(d).unwrap();
        let (id, from, size) = tables[0];
        assert!(id == 0 && size == 64 && tables.len() == 1);
        let mut out = d[..sof].to_vec();
        out.extend_from_slice(&[255, 0xdb, 0, 67, 1]);
        out.extend_from_slice(&d[from..from + 64]);
        out.extend_from_slice(&d[sof..]);
        out[sof + 69 + 21] = 1;
        out
    }

    #[test]
    fn four_inks_decoded_once_are_what_decoding_twice_with_the_others_held_gives() {
        let mut files: Vec<Vec<u8>> = Vec::new();
        for d in [hex(CMYK), hex(CMYK_SUB), hex(CMYK_PROG)] {
            // Inks as they are; luminance and two of colour beside black; no word from Adobe; black with its own table.
            let mut ycck = d.clone();
            assert!(ycck[2..11] == [0xff, 0xee, 0, 14, b'A', b'd', b'o', b'b', b'e'] && ycck[17] == 0);
            ycck[17] = 2;
            let mut bare = d[..2].to_vec();
            bare.extend_from_slice(&d[18..]);
            files.extend([own_black_table(&d), own_black_table(&ycck), ycck, bare, d]);
        }
        for d in &files {
            for shrink in [1u64, 2, 3, 4, 8, 16] {
                for invert in [false, true] {
                    let once = cmyk_picture(d, invert, shrink).unwrap();
                    let twice = cmyk_by_parts(d, invert, shrink).unwrap();
                    assert!(once.w == twice.w && once.h == twice.h && once.opaque && twice.opaque && once.px == twice.px);
                }
            }
        }
        let turned = jpeg_words(&files[2], None).unwrap();
        assert!(turned.inks && turned.ycck && turned.w == 16 && turned.h == 16);
        // The table after the frame header: read by parts, and the same picture.
        let d = hex(CMYK);
        let (sof, tables) = jpeg_tables(&d).unwrap();
        let dqt = tables[0].1 - 5;
        let frame = 2 + d[sof + 2] as usize * 256 + d[sof + 3] as usize;
        let late = [&d[..dqt], &d[sof..sof + frame], &d[dqt..sof], &d[sof + frame..]].concat();
        assert!(late.len() == d.len() && jpeg_tables(&late).unwrap().1.is_empty());
        for shrink in [1u64, 4] {
            assert!(cmyk_picture(&late, true, shrink).unwrap().px == cmyk_picture(&d, true, shrink).unwrap().px);
        }
    }

    #[test]
    fn a_jpeg_in_a_document_is_decoded_no_larger_than_it_is_drawn_and_in_the_colours_of_its_space() {
        let (grey, rgb, cmyk) = (hex(GREY), hex(RGB), hex(CMYK));
        let pdf = page_pdf_of(
            "100",
            "100",
            b"",
            "",
            &[
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
                    &grey,
                ),
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0] /Filter /DCTDecode",
                    &grey,
                ),
                stream_of(
                    "/Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter [/DCTDecode]",
                    &cmyk,
                ),
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCT",
                    &rgb,
                ),
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /SMask 10 0 R",
                    &rgb,
                ),
                stream_of("/Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[255, 0]),
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Mask 12 0 R",
                    &rgb,
                ),
                stream_of("/Subtype /Image /Width 2 /Height 1 /ImageMask true /BitsPerComponent 1", &[0x40]),
                stream_of(
                    "/Subtype /Image /Width 20 /Height 12 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
                    &grey[..100],
                ),
            ],
        );
        let p = Pdf::open(pdf).unwrap();
        let obj = |n: u32| p.obj((n, 0)).unwrap();
        let load = |n: u32, shrink: u64| load_image(&p, None, obj(n), BLACK, 0, shrink, &mut Vec::new()).unwrap();
        for (shrink, of_jpeg) in [(1u64, 1u64), (2, 2), (3, 2), (4, 4), (7, 4), (8, 8), (15, 8), (16, 16), (40, 40)] {
            assert!(reduction(&p, obj(5), shrink) == of_jpeg && reduction(&p, obj(7), shrink) == of_jpeg && reduction(&p, obj(10), shrink) == shrink);
        }
        let whole = decode_picture(&grey).unwrap();
        assert!(load(5, 1).unwrap().px == whole.px);
        let half = load(5, 3).unwrap();
        assert!(half.w == 10 && half.h == 6 && half.px == decode_jpeg(&grey, 2).unwrap().px);
        // Past an eighth, what is left is averaged.
        let dot = load(5, 16).unwrap();
        assert!(dot.w == 1 && dot.h == 1 && dot.opaque && dot.px == shrink_pix(&decode_jpeg(&grey, 8).unwrap(), 2).px);
        let turned = load(6, 1).unwrap();
        for (got, was) in turned.px.iter().zip(&whole.px) {
            assert_eq!(*got, (255 - (was & 255)) * 0x01_0101 | 0xFF00_0000);
        }
        let inks = load(7, 1).unwrap();
        assert!(inks.px == cmyk_picture(&cmyk, true, 1).unwrap().px && inks.px[255] == ink_word(63, 127, 191, 31) | 0xFF00_0000);
        assert!(load(7, 2).unwrap().px == cmyk_picture(&cmyk, true, 2).unwrap().px);
        let colour = decode_picture(&rgb).unwrap();
        assert!(load(8, 1).unwrap().px == colour.px);
        // A soft mask of two pixels, and a stencil of two, each over the whole picture: the right half is not there.
        for n in [9u32, 11] {
            let got = load(n, 1).unwrap();
            assert!(got.w == 20 && got.h == 12 && !got.opaque);
            for y in 0..12usize {
                for x in 0..20usize {
                    assert_eq!(got.px[y * 20 + x], if x < 10 { colour.px[y * 20 + x] } else { 0 });
                }
            }
        }
        assert!(load(13, 1).is_none() && load(13, 8).is_none());
    }

    #[test]
    fn bytes_that_are_not_a_jpeg_never_trap() {
        assert!(decode_picture(&[]).is_none() && decode_picture(b"%PDF-1.4").is_none() && decode_jpeg(&[0xff, 0xd8, 0xff], 8).is_none());
        let mess = noise(700);
        for d in [hex(GREY), hex(RGB), hex(RGB_KEPT), hex(CMYK), hex(CMYK_SUB), hex(CMYK_PROG)] {
            // Cut short at every length; then with a byte of noise at every place.
            for cut in 0..d.len() {
                for shrink in [1u64, 8] {
                    let got = decode_jpeg(&d[..cut], shrink);
                    assert!(got.is_none_or(|pix| pix.px.len() == pix.w as usize * pix.h as usize));
                    let inks = cmyk_picture(&d[..cut], cut % 2 == 0, shrink);
                    assert!(inks.is_none_or(|pix| pix.px.len() == pix.w as usize * pix.h as usize));
                }
                jpeg_isolate(&d[..cut], 0);
                jpeg_isolate(&d[..cut], 3);
            }
            let mut bad = d.clone();
            for at in 2..d.len() {
                bad[at] = mess[at % mess.len()];
                for shrink in [1u64, 2] {
                    let got = decode_jpeg(&bad, shrink);
                    assert!(got.is_none_or(|pix| pix.px.len() == pix.w as usize * pix.h as usize));
                    cmyk_picture(&bad, false, shrink);
                    cmyk_by_parts(&bad, true, shrink);
                }
                bad[at] = d[at];
            }
        }
    }
}
