//! Draws pages: the content stream interpreter, what it keeps between pages, and the page entry points.
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::ccitt::{ccitt_decode, CcittParams};
use crate::doc::{bare, inflate_prefix, unpredict, Kind, Object, Page, Pdf, R};
use crate::font::{load_font, Font};
use crate::image::{
    at_or, colorspace, cs_by_name, cs_simple, decode_picture, fill_word, fit_pix, ink_color, ink_part, load_image, mask_rgba, reduction, samples_rgba, shrink_pix, tone_color, toned, Cs, Pix,
    TONE_RGB,
};
use crate::lex::{is_ws, next_val, Val};
use crate::raster::{as_rect, css6, is_scale_translate, keeps_rects, map, map_rect, map_vector, BlendMode, Canvas, Color, FRect, GlyphCache, IRect, Img, Ink, Layer, Line, Path, PathBuilder, Transform, BLACK, WHITE};
use crate::shade::{load_shade, Shade};
use crate::text::{build_lines, Ch, Mark, Rect, Style, TextPage};

#[derive(Clone, Copy)]
pub struct GState {
    pub fill: Color,
    pub stroke: Color,
    pub lw: f32,
    pub cap: i32,
    pub join: i32,
    pub miter: f32,
    pub font: i64,
    pub fs: f64,
    pub tc: f64,
    pub tw: f64,
    pub th: f64,
    pub tl: f64,
    pub rise: f64,
    pub tr: i64,
    pub fill_cs: i64,
    pub dash: i64,
    pub fill_pat: i64,
    pub blend: BlendMode,
    pub stroke_cs: i64,
}

impl Default for GState {
    fn default() -> Self {
        GState {
            fill: BLACK,
            stroke: BLACK,
            lw: 1.0,
            cap: 0,
            join: 0,
            miter: 10.0,
            font: -1,
            fs: 0.0,
            tc: 0.0,
            tw: 0.0,
            th: 1.0,
            tl: 0.0,
            rise: 0.0,
            tr: 0,
            fill_cs: -1,
            dash: -1,
            fill_pat: -1,
            blend: BlendMode::SourceOver,
            stroke_cs: -1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub glyphs: u64,
    pub missing: u64,
    pub images: u64,
    pub drawn: u64,
    pub shadings: u64,
    pub fonts_failed: u64,
    pub errors: u64,
    pub tilings: u64,
    pub groups: u64,
    pub masks: u64,
    pub clips: u64,
}

pub const GAP_TILING: u32 = 1;
pub const GAP_SHADING: u32 = 2;
pub const GAP_IMAGE: u32 = 4;
pub const GAP_FONT: u32 = 8;
pub const GAP_ERROR: u32 = 16;
pub const GAP_GROUP: u32 = 32;
pub const GAP_MASK: u32 = 64;
pub const GAP_CLIP: u32 = 128;

impl Stats {
    /// How many times the draw met each thing it cannot draw as the page asks, in the order of the `GAP_` bits.
    pub fn counts(&self) -> [u64; 8] {
        [self.tilings, self.shadings, self.images, self.fonts_failed, self.errors, self.groups, self.masks, self.clips]
    }

    /// What the page asked for and did not get, one `GAP_` bit for each kind; 0 when it was drawn as written.
    pub fn gaps(&self) -> u32 {
        self.counts().iter().enumerate().fold(0, |g, (i, n)| if *n > 0 { g | 1 << i } else { g })
    }
}

/// A picture kept to be drawn again.
#[derive(Clone)]
pub(crate) struct Kept {
    pub(crate) img: Img,
    /// Whether it has every sample of the picture.
    pub(crate) full: bool,
    /// For a stencil, the colour it is painted in, with every alpha bit set; else 0.
    pub(crate) fill: u32,
    /// Whether it was brought to the size it landed on, and then whether its rows were turned over for a landing
    /// upside down. Such a picture serves that landing only.
    pub(crate) sized: bool,
    pub(crate) turned: bool,
}

/// What a picture is made from at another size: the decoded picture as `load_image` gave it, with `fill` as in
/// `Kept`; or, for a picture of one bit a sample, its decoded stream, which is far smaller.
pub(crate) struct Source {
    pub(crate) pix: Pix,
    pub(crate) bits: Vec<u8>,
    pub(crate) fill: u32,
    pub(crate) stamp: u32,
}

impl Source {
    /// What keeping it costs, in pixels.
    fn cost(&self) -> u64 {
        self.pix.w as u64 * self.pix.h as u64 + self.bits.len() as u64 / 4
    }
}

/// What drawing one page of a document leaves behind that the next page can use.
pub struct Cache<'a> {
    fonts: Vec<Font<'a>>,
    font_ids: HashMap<u32, usize>,
    glyph_ids: HashMap<u64, usize>,
    glyph_paths: Vec<Option<Path>>,
    /// By object number.
    pub(crate) images: HashMap<u32, Kept>,
    /// Each picture's number above its image's, oldest first; one kept again leaves its old entry behind.
    image_order: VecDeque<u64>,
    pub(crate) image_px: u64,
    next_image: u32,
    /// The decoded pictures that the newest ones brought to a size were made from, by `source_key`: a draw at
    /// another size starts from these instead of decoding again.
    pub(crate) sources: HashMap<u64, Source>,
    /// Each one's key and stamp, oldest first.
    pub(crate) source_order: VecDeque<(u64, u32)>,
    pub(crate) source_px: u64,
    source_stamp: u32,
    glyphs: GlyphCache,
    /// The memory of a page drawn before, for the next one.
    spare: Vec<u8>,
    /// What the glyphs of Type 3 fonts drawn so far run, unpacked, by `doc::key`, and how many bytes that is.
    programs: HashMap<usize, Rc<Vec<u8>>>,
    program_bytes: usize,
}

/// Unpacked glyph programs kept at once; past it they are all dropped.
const PROGRAM_BYTES: usize = 4 << 20;

/// Pixels of pictures a document keeps ready to draw, and of decoded ones it keeps to make those from: a quarter of
/// a gigabyte together, what mupdf's store holds by default.
pub(crate) const KEPT_PIXELS: u64 = 48_000_000;
pub(crate) const SOURCE_PIXELS: u64 = 16_000_000;

/// The key of object `num` decoded and reduced `by` times, which is at most 64; and with 0 of its decoded stream.
pub(crate) fn source_key(num: u32, by: u64) -> u64 {
    (num as u64) << 8 | by
}

impl<'a> Default for Cache<'a> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Cache<'a> {
    pub fn new() -> Cache<'a> {
        Cache {
            fonts: Vec::new(),
            font_ids: HashMap::new(),
            glyph_ids: HashMap::new(),
            glyph_paths: Vec::new(),
            images: HashMap::new(),
            image_order: VecDeque::new(),
            image_px: 0,
            next_image: 0,
            sources: HashMap::new(),
            source_order: VecDeque::new(),
            source_px: 0,
            source_stamp: 0,
            glyphs: GlyphCache::new(),
            spare: Vec::new(),
            programs: HashMap::new(),
            program_bytes: 0,
        }
    }

    pub fn font_count(&self) -> usize {
        self.fonts.len()
    }

    pub fn glyph_path_count(&self) -> usize {
        self.glyph_paths.len()
    }

    pub fn image_pixels(&self) -> u64 {
        self.image_px
    }

    /// Takes back the memory of a drawn page that is done with, so that the next page is drawn in it.
    pub fn give_back(&mut self, shot: Shot) {
        if shot.px.capacity() <= 256 << 20 {
            self.spare = shot.px;
        }
    }

    /// Lets go of the oldest decoded pictures once they add up to more than `KEPT_PIXELS`.
    pub(crate) fn trim(&mut self) {
        // A book that embeds its fonts anew on every page would otherwise keep them all.
        if self.fonts.len() > 400 {
            *self = Cache::new();
            return;
        }
        while self.image_px > KEPT_PIXELS {
            let Some(entry) = self.image_order.pop_front() else { break };
            let key = (entry >> 32) as u32;
            if self.images.get(&key).is_some_and(|k| k.img.id as u64 == entry & 0xffff_ffff) {
                self.forget(key);
            }
        }
        if self.image_order.len() > self.images.len() * 2 + 256 {
            let images = &self.images;
            self.image_order.retain(|e| images.get(&((e >> 32) as u32)).is_some_and(|k| k.img.id as u64 == e & 0xffff_ffff));
        }
    }

    fn forget(&mut self, key: u32) {
        let Some(k) = self.images.remove(&key) else { return };
        self.image_px -= self.image_px.min(k.img.w as u64 * k.img.h as u64);
    }

    pub(crate) fn image_of(&mut self, pix: Pix) -> Img {
        self.next_image = self.next_image.wrapping_add(1);
        Img { id: self.next_image, w: pix.w, h: pix.h, opaque: pix.opaque, px: Rc::new(pix.px) }
    }

    /// Keeps picture `k` as `num`, in place of the one kept under that number.
    pub(crate) fn keep(&mut self, num: u32, k: Kept) {
        self.forget(num);
        self.image_px += k.img.w as u64 * k.img.h as u64;
        self.image_order.push_back((num as u64) << 32 | k.img.id as u64);
        self.images.insert(num, k);
    }

    /// What is kept as `key`, taken out, when it serves a picture painted in `fill`.
    pub(crate) fn borrow(&mut self, key: u64, fill: u32) -> Option<Source> {
        if !self.sources.get(&key).is_some_and(|s| s.fill == 0 || s.fill == fill) {
            return None;
        }
        let s = self.sources.remove(&key)?;
        self.source_px -= self.source_px.min(s.cost());
        Some(s)
    }

    /// Keeps `src` as `key`, and lets go of the oldest ones past `SOURCE_PIXELS`. A small one is not kept: it is
    /// decoded again in no time.
    pub(crate) fn lend(&mut self, key: u64, mut src: Source) {
        let n = src.cost();
        if !(4096..=SOURCE_PIXELS).contains(&n) {
            return;
        }
        if let Some(old) = self.sources.remove(&key) {
            self.source_px -= self.source_px.min(old.cost());
        }
        self.source_stamp = self.source_stamp.wrapping_add(1);
        self.source_px += n;
        self.source_order.push_back((key, self.source_stamp));
        src.stamp = self.source_stamp;
        self.sources.insert(key, src);
        while self.source_px > SOURCE_PIXELS {
            let Some((old, stamp)) = self.source_order.pop_front() else { break };
            if self.live(old, stamp) {
                if let Some(gone) = self.sources.remove(&old) {
                    self.source_px -= self.source_px.min(gone.cost());
                }
            }
        }
        // One taken out and kept again leaves its old entry behind.
        if self.source_order.len() > self.sources.len() * 2 + 256 {
            for _ in 0..self.source_order.len() {
                let Some((old, stamp)) = self.source_order.pop_front() else { break };
                if self.live(old, stamp) {
                    self.source_order.push_back((old, stamp));
                }
            }
        }
    }

    /// The reduction, below `by`, of the least detailed picture of `num` that is kept with more detail than that.
    pub(crate) fn finer(&self, num: u32, by: u64, fill: u32) -> u64 {
        let mut b = by;
        while b > 1 {
            b -= 1;
            if self.sources.get(&source_key(num, b)).is_some_and(|s| !s.pix.px.is_empty() && (s.fill == 0 || s.fill == fill)) {
                return b;
            }
        }
        0
    }

    fn live(&self, key: u64, stamp: u32) -> bool {
        self.sources.get(&key).is_some_and(|s| s.stamp == stamp)
    }
}

/// Whether a picture that lands on `r`, upside down when `flip`, is to be kept at that size and that way up: one
/// within twice that size either way. One that has that size and is upright is copied as it is.
fn fits(pix: &Pix, r: IRect, flip: bool) -> bool {
    let w = r.width();
    let h = r.height();
    if pix.w < 2 || pix.h < 2 || w < 1 || h < 1 {
        return false;
    }
    if w == pix.w && h == pix.h {
        return flip;
    }
    pix.w as i64 <= w as i64 * 2 + 1 && w as i64 <= pix.w as i64 * 2 + 1 && pix.h as i64 <= h as i64 * 2 + 1 && h as i64 <= pix.h as i64 * 2 + 1 && w as i64 * h as i64 <= 16_000_000
}

/// The whole pixels the unit square lands on, edges moved outwards as mupdf does for images, when `m` only scales
/// and moves it and does not mirror it; and whether it lands upside down.
fn landing(m: &Transform) -> Option<(IRect, bool)> {
    if !is_scale_translate(m) || !(m.sx > 0.0) || !(m.sy < 0.0 || m.sy > 0.0) {
        return None;
    }
    let flip = m.sy > 0.0;
    let top = if flip { m.ty } else { m.ty + m.sy };
    let bottom = if flip { m.ty + m.sy } else { m.ty };
    let l = (m.tx + 0.001).floor();
    let t = (top + 0.001).floor();
    let w = ((m.tx + m.sx - 0.001).ceil() - l).max(1.0);
    let h = ((bottom - 0.001).ceil() - t).max(1.0);
    if !(l > -1.0e6 && l < 1.0e6 && t > -1.0e6 && t < 1.0e6 && w < 1.0e6 && h < 1.0e6) {
        return None;
    }
    Some((IRect { l: l as i32, t: t as i32, r: (l + w) as i32, b: (t + h) as i32 }, flip))
}

/// A soft mask from a graphics state. What is drawn while it holds goes to a layer of its own; when the canvas is
/// back at `count` saves the mask is drawn over that layer and the layer onto the page.
struct Veil<'a> {
    g: &'a Object,
    res: Option<&'a Object>,
    m: Transform,
    luma: bool,
    back: Color,
    count: i32,
}

pub struct Interp<'a, 'c> {
    canvas: Canvas,
    cache: &'c mut Cache<'a>,
    gs: GState,
    stack: Vec<GState>,
    path: PathBuilder,
    clip: u8,
    cx: f32,
    cy: f32,
    tm: [f64; 6],
    tlm: [f64; 6],
    spaces: Vec<Cs>,
    dashes: Vec<Vec<f32>>,
    shades: Vec<Shade>,
    base: Transform,
    phases: Vec<f32>,
    stats: Stats,
    depth: u64,
    draw: bool,
    capture: bool,
    chars: Vec<Ch>,
    cps: Vec<u32>,
    marks: Vec<Mark>,
    run_ids: Vec<u16>,
    run_x: Vec<f32>,
    /// Pictures brought to a size in this draw: one that then lands at another size is kept as it is instead.
    sized: HashSet<u32>,
    veils: Vec<Veil<'a>>,
    /// How many saved states the content stream being run began with: it cannot restore those.
    floor: usize,
    /// Whether drawing goes to the layer of a group that does not stand alone: what blends there should blend with
    /// the page under the group, and finds nothing.
    bare_layer: bool,
    /// How many soft masks were in force when the group being drawn began: they are not its to end.
    group_veils: usize,
}

const ID6: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn mul6(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [a[0] * b[0] + a[1] * b[2], a[0] * b[1] + a[1] * b[3], a[2] * b[0] + a[3] * b[2], a[2] * b[1] + a[3] * b[3], a[4] * b[0] + a[5] * b[2] + b[4], a[4] * b[1] + a[5] * b[3] + b[5]]
}

fn six(v: &[f64]) -> [f64; 6] {
    [v[0], v[1], v[2], v[3], v[4], v[5]]
}

fn arg(args: &[Val], i: usize) -> f64 {
    args.get(i).map(|v| v.num()).unwrap_or(0.0)
}

fn argf(args: &[Val], i: usize) -> f32 {
    arg(args, i) as f32
}

fn gray(v: f64) -> Color {
    let x = v as f32;
    Color { r: x, g: x, b: x, a: 1.0 }
}

fn color_of(args: &[Val], old: Color) -> Color {
    let n = args.len();
    if n > 0 && !matches!(args[n - 1], Val::Num(_)) {
        return old;
    }
    let c = match n {
        1 => gray(arg(args, 0)),
        3 => Color { r: argf(args, 0), g: argf(args, 1), b: argf(args, 2), a: 1.0 },
        4 => ink_color(arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3)),
        _ => old,
    };
    Color { a: old.a, ..c }
}

fn vat(v: &[f64], i: usize) -> f64 {
    v.get(i).copied().unwrap_or(0.0)
}

fn plain(kind: u8, v: &[f64], old: Color) -> Color {
    let c = match kind {
        1 => Color { r: vat(v, 0) as f32, g: vat(v, 1) as f32, b: vat(v, 2) as f32, a: 1.0 },
        2 => ink_color(vat(v, 0), vat(v, 1), vat(v, 2), vat(v, 3)),
        5 => gray(vat(v, 0) / 100.0),
        _ => gray(vat(v, 0)),
    };
    Color { a: old.a, ..c }
}

fn word_color(w: u32, a: f32) -> Color {
    Color { a, r: (w & 255) as f32 / 255.0, g: ((w >> 8) & 255) as f32 / 255.0, b: ((w >> 16) & 255) as f32 / 255.0 }
}

/// The colour of components `v` in colour space `cs`.
pub fn cs_color(cs: &Cs, v: &[f64], old: Color) -> Color {
    if v.is_empty() {
        return old;
    }
    if cs.kind == 3 {
        let i = v[0].max(0.0) as u64;
        let step: u64 = match cs.base {
            1 => 3,
            2 => 4,
            _ => 1,
        };
        let c: Vec<f64> = (0..step).map(|k| at_or(&cs.lookup, i.saturating_mul(step).saturating_add(k)) as f64 / 255.0).collect();
        return plain(cs.base, &c, old);
    }
    if cs.kind == 4 {
        if cs.lookup.len() == 768 {
            let i = ink_part(v[0]) as usize * 3;
            return Color { a: old.a, r: cs.lookup[i] as f32 / 255.0, g: cs.lookup[i + 1] as f32 / 255.0, b: cs.lookup[i + 2] as f32 / 255.0 };
        }
        let m = v.iter().fold(0.0f64, |m, x| if *x > m { *x } else { m });
        return plain(0, &[1.0 - m], old);
    }
    if cs.kind == 1 && cs.tone.len() == TONE_RGB {
        return word_color(tone_color(&cs.tone, vat(v, 0), vat(v, 1), vat(v, 2)), old.a);
    }
    if cs.kind == 0 && cs.tone.len() == 256 {
        return plain(0, &[cs.tone[ink_part(v[0]) as usize] as f64 / 255.0], old);
    }
    plain(cs.kind, v, old)
}

fn space_color(cs: &Cs, args: &[Val], old: Color) -> Color {
    let n = args.len();
    if n == 0 || !matches!(args[n - 1], Val::Num(_)) {
        return old;
    }
    let v: Vec<f64> = args.iter().map(|a| a.num()).collect();
    cs_color(cs, &v, old)
}

/// How much larger a length in a glyph's units is on the page: a line width is given in the page's units, and the
/// glyph is drawn through the text matrix, the font size and the font's units.
fn text_growth(tm: &[f64; 6], fs: f64, th: f64, units: f32) -> f32 {
    if units <= 0.0 {
        return 0.0;
    }
    ((tm[0] * tm[3] - tm[1] * tm[2]) * fs * fs * th).abs().sqrt() as f32 / units
}

/// Appends the outline of glyph `gid` in the font's units, y up; false when the font has none for it.
fn glyph_outline(font: &Font, gid: u32, pb: &mut PathBuilder) -> bool {
    if let Some(t) = &font.t1 {
        return gid != 0 && t.glyph(gid as u64 - 1, pb);
    }
    match &font.loaded {
        Some(l) => l.outline(gid, pb),
        None => false,
    }
}

fn inline_cs(p: &Pdf, res: Option<&Object>, v: &Val) -> R<Cs> {
    match v {
        Val::Name(nm) => {
            let k = cs_by_name(nm);
            if k >= 0 {
                return Ok(cs_simple(k as u8));
            }
            if let Some(c) = res.and_then(|r| p.get(r, "ColorSpace")).and_then(|d| p.get(d, nm)) {
                return colorspace(p, res, c, 0);
            }
            Ok(cs_simple(0))
        }
        Val::Arr(items) => {
            if items.len() >= 4 {
                let base = match &items[1] {
                    Val::Name(b) => cs_by_name(b).max(0) as u8,
                    _ => 1,
                };
                let lookup = match &items[3] {
                    Val::Str(s) => s.clone(),
                    _ => Vec::new(),
                };
                return Ok(Cs { kind: 3, n: 1, base, lookup, tone: Vec::new() });
            }
            Ok(cs_simple(0))
        }
        _ => Ok(cs_simple(0)),
    }
}

/// The blend mode that `BM` in a graphics state names: the first of a list.
fn blend_of(p: &Pdf, v0: &Object) -> BlendMode {
    let v = if p.kind(v0) == Kind::Array { p.items(v0).first().and_then(|it| p.resolve(it)).unwrap_or(v0) } else { v0 };
    match bare(&p.text(v)).as_str() {
        "Multiply" => BlendMode::Multiply,
        "Screen" => BlendMode::Screen,
        "Overlay" => BlendMode::Overlay,
        "Darken" => BlendMode::Darken,
        "Lighten" => BlendMode::Lighten,
        "ColorDodge" => BlendMode::ColorDodge,
        "ColorBurn" => BlendMode::ColorBurn,
        "HardLight" => BlendMode::HardLight,
        "SoftLight" => BlendMode::SoftLight,
        "Difference" => BlendMode::Difference,
        "Exclusion" => BlendMode::Exclusion,
        "Hue" => BlendMode::Hue,
        "Saturation" => BlendMode::Saturation,
        "Color" => BlendMode::Color,
        "Luminosity" => BlendMode::Luminosity,
        _ => BlendMode::SourceOver,
    }
}

/// Whether a graphics state among resources `res` sets a blend mode other than the plain one.
fn blends(p: &Pdf, res: Option<&Object>) -> bool {
    let Some(all) = res.and_then(|r| p.get(r, "ExtGState")) else { return false };
    p.vals(all).into_iter().filter_map(|held| p.resolve(held)).any(|g| p.kind(g) == Kind::Dict && p.get(g, "BM").is_some_and(|v| blend_of(p, v) != BlendMode::SourceOver))
}

/// The number or truth under `key` in the names and values of a dictionary, or `or`.
fn parm(kv: &[Val], key: &str, or: f64) -> f64 {
    for pair in kv.chunks_exact(2) {
        if matches!(pair[0], Val::Name(n) if n == key) {
            return match pair[1] {
                Val::Num(v) => v,
                Val::Op(word) => {
                    if word == "true" {
                        1.0
                    } else {
                        0.0
                    }
                }
                _ => or,
            };
        }
    }
    or
}

fn name_arg<'v>(args: &[Val<'v>], i: usize) -> &'v str {
    match args.get(i) {
        Some(Val::Name(n)) => n,
        _ => "",
    }
}

impl<'a, 'c> Interp<'a, 'c> {
    pub fn new(w: i32, h: i32, cache: &'c mut Cache<'a>) -> Interp<'a, 'c> {
        Interp {
            canvas: Canvas::over(w, h, WHITE, std::mem::take(&mut cache.spare)),
            cache,
            gs: GState::default(),
            stack: Vec::new(),
            path: PathBuilder::new(),
            clip: 0,
            cx: 0.0,
            cy: 0.0,
            tm: ID6,
            tlm: ID6,
            spaces: Vec::new(),
            dashes: Vec::new(),
            shades: Vec::new(),
            base: Transform::identity(),
            phases: Vec::new(),
            stats: Stats::default(),
            depth: 0,
            draw: true,
            capture: false,
            chars: Vec::new(),
            cps: Vec::new(),
            marks: Vec::new(),
            run_ids: Vec::new(),
            run_x: Vec::new(),
            sized: HashSet::new(),
            veils: Vec::new(),
            floor: 0,
            bare_layer: false,
            group_veils: 0,
        }
    }

    /// Records that something other than text was drawn over `r`, given in the current space.
    fn note(&mut self, r: FRect) {
        let d = map_rect(&self.canvas.matrix(), r);
        if d.r - d.l <= 0.0 && d.b - d.t <= 0.0 {
            return;
        }
        self.marks.push(Mark { at: self.chars.len() as u64, rect: Rect { x0: d.l, y0: d.t, x1: d.r, y1: d.b } });
    }

    fn set_space(&mut self, p: &'a Pdf, res: Option<&'a Object>, args: &[Val]) -> R<i64> {
        if args.is_empty() {
            return Ok(-1);
        }
        self.spaces.push(inline_cs(p, res, &args[0])?);
        Ok(self.spaces.len() as i64 - 1)
    }

    /// Clips to `r` with its edges moved out to whole pixels, as mupdf does, so that a clip never softens what is
    /// drawn inside it; false if the matrix turns `r` into something that is not a rectangle.
    fn clip_box(&mut self, r: FRect) -> bool {
        let m = self.canvas.matrix();
        if !keeps_rects(&m) {
            return false;
        }
        let d = map_rect(&m, r);
        let l = (d.l + 0.001).floor();
        let t = (d.t + 0.001).floor();
        let (rr, b) = (l.max((d.r - 0.001).ceil()), t.max((d.b - 0.001).ceil()));
        if !(l > -1.0e7 && t > -1.0e7 && rr < 1.0e7 && b < 1.0e7) {
            return false;
        }
        self.canvas.clip_device(IRect { l: l as i32, t: t as i32, r: rr as i32, b: b as i32 });
        true
    }

    fn stroke(&mut self, path: &Path, color: Color, width: f32) {
        let dash = if self.gs.dash >= 0 { Some((&self.dashes[self.gs.dash as usize][..], self.phases[self.gs.dash as usize])) } else { None };
        let line = Line { width, cap: self.gs.cap, join: self.gs.join, miter: self.gs.miter, dash };
        self.canvas.stroke_path(path, &line, &Ink::solid(color, self.gs.blend));
    }

    fn paint(&mut self, fill0: bool, stroke0: bool, even_odd: bool) {
        let fill = fill0 && self.draw;
        let stroke = stroke0 && self.draw;
        let Some(path) = std::mem::take(&mut self.path).finish() else {
            if self.clip != 0 {
                self.canvas.clip_device(IRect { l: 0, t: 0, r: 0, b: 0 });
                self.clip = 0;
            }
            return;
        };
        if self.capture && (fill0 || stroke0) {
            let white = self.gs.fill.r > 0.98 && self.gs.fill.g > 0.98 && self.gs.fill.b > 0.98;
            if stroke0 || !white {
                let b = path.compute_tight_bounds().unwrap_or(path.bounds());
                self.note(FRect { l: b.left(), t: b.top(), r: b.right(), b: b.bottom() });
            }
        }
        if fill {
            if self.gs.fill_pat >= 0 {
                let s = &self.shades[self.gs.fill_pat as usize];
                let local = match self.canvas.matrix().invert() {
                    Some(inv) => inv.pre_concat(self.base).pre_concat(css6(s.m)),
                    None => Transform::identity(),
                };
                if let Some(sh) = s.shader(local) {
                    self.canvas.draw_path(&path, even_odd, &Ink { color: Color { a: self.gs.fill.a, ..BLACK }, shader: Some(&sh), blend: self.gs.blend });
                }
            } else {
                self.canvas.draw_path(&path, even_odd, &Ink::solid(self.gs.fill, self.gs.blend));
            }
        }
        if stroke {
            self.stroke(&path, self.gs.stroke, self.gs.lw);
        }
        if self.clip != 0 {
            let boxed = match as_rect(&path) {
                Some(r) => self.clip_box(r),
                None => false,
            };
            if !boxed {
                self.canvas.clip_path(&path, self.clip == 2);
            }
            self.clip = 0;
        }
        self.path = path.clear();
    }

    fn set_font(&mut self, p: &'a Pdf, res: Option<&'a Object>, name: &str) -> R<()> {
        self.gs.font = -1;
        let Some(fonts) = res.and_then(|r| p.get(r, "Font")) else { return Ok(()) };
        let num = p.ref_num(fonts, name);
        if num != 0 {
            if let Some(i) = self.cache.font_ids.get(&num) {
                self.gs.font = *i as i64;
                let f = &self.cache.fonts[*i];
                if f.loaded.is_none() && !f.type3 && f.t1.is_none() {
                    self.stats.fonts_failed += 1;
                }
                return Ok(());
            }
        }
        let Some(f) = p.get(fonts, name) else { return Ok(()) };
        let mut font = load_font(p, f)?;
        if font.loaded.is_none() && !font.type3 && font.t1.is_none() {
            self.stats.fonts_failed += 1;
        }
        if font.loaded.is_some() || font.t1.is_some() {
            font.gface = self.cache.fonts.len() as u32 + 1;
        }
        self.cache.fonts.push(font);
        let i = self.cache.fonts.len() - 1;
        if num != 0 {
            self.cache.font_ids.insert(num, i);
        }
        self.gs.font = i as i64;
        Ok(())
    }

    fn glyph_path(&mut self, fi: usize, gid: u32) -> Option<usize> {
        let key = (fi as u64) << 32 | gid as u64;
        if let Some(i) = self.cache.glyph_ids.get(&key) {
            return Some(*i);
        }
        let mut pb = PathBuilder::new();
        if !glyph_outline(&self.cache.fonts[fi], gid, &mut pb) {
            return None;
        }
        self.cache.glyph_paths.push(pb.finish());
        let i = self.cache.glyph_paths.len() - 1;
        self.cache.glyph_ids.insert(key, i);
        Some(i)
    }

    fn show(&mut self, p: &'a Pdf, s: &[u8]) -> R<()> {
        if self.gs.font < 0 {
            return Ok(());
        }
        let fi = self.gs.font as usize;
        let composite = self.cache.fonts[fi].composite;
        let units = self.cache.fonts[fi].units;
        let fs = self.gs.fs;
        let gface = self.cache.fonts[fi].gface;
        let batch = self.draw && gface != 0 && self.gs.tr == 0 && fs > 0.0 && self.gs.th > 0.0 && self.gs.fill_pat < 0 && units > 0.0;
        if self.draw && self.gs.tr >= 4 {
            self.stats.clips += 1;
        }
        let start = self.tm;
        let mut along: f64 = 0.0;
        self.run_ids.clear();
        self.run_x.clear();
        let mut i = 0;
        while i < s.len() {
            let mut code = s[i] as u32;
            i += 1;
            if composite {
                if i >= s.len() {
                    break;
                }
                code = code * 256 + s[i] as u32;
                i += 1;
            }
            let (gid, w) = self.cache.fonts[fi].lookup(code);
            if self.capture {
                // The glyph's own advance, as mupdf measures: character and word spacing then show up as gaps.
                let step = w * fs * self.gs.th;
                let m = self.canvas.matrix().pre_concat(css6(self.tm));
                let o = map(&m, 0.0, self.gs.rise as f32);
                let a = map_vector(&m, step as f32, 0.0);
                let up = map_vector(&m, 0.0, fs as f32);
                let size = (up.0 * up.0 + up.1 * up.1).sqrt();
                self.cps.clear();
                self.cache.fonts[fi].codes(code, &mut self.cps);
                let n = self.cps.len() as f32;
                for (k, u) in self.cps.iter().enumerate() {
                    let t0 = k as f32 / n;
                    let t1 = (k + 1) as f32 / n;
                    self.chars.push(Ch { u: *u, x0: o.0 + a.0 * t0, y0: o.1 + a.1 * t0, x1: o.0 + a.0 * t1, y1: o.1 + a.1 * t1, size, font: fi as u32 });
                }
            }
            if self.cache.fonts[fi].type3 {
                if let Some(Some(proc)) = self.cache.fonts[fi].procs.get((code & 255) as usize).copied() {
                    if self.depth < 8 {
                        let body = match self.cache.programs.get(&crate::doc::key(proc)) {
                            Some(b) => b.clone(),
                            None => {
                                let b = Rc::new(p.stream(proc)?);
                                if self.cache.program_bytes + b.len() > PROGRAM_BYTES {
                                    self.cache.programs.clear();
                                    self.cache.program_bytes = 0;
                                }
                                self.cache.program_bytes += b.len();
                                self.cache.programs.insert(crate::doc::key(proc), b.clone());
                                b
                            }
                        };
                        let fres = self.cache.fonts[fi].res;
                        let matrix = self.cache.fonts[fi].matrix;
                        let saved = self.gs;
                        let tm = self.tm;
                        let tlm = self.tlm;
                        self.canvas.save();
                        self.canvas.concat(css6(self.tm));
                        self.canvas.concat(css6([fs * self.gs.th, 0.0, 0.0, fs, 0.0, self.gs.rise]));
                        self.canvas.concat(css6(matrix));
                        self.depth += 1;
                        let done = self.run(p, fres, &body);
                        self.depth -= 1;
                        self.canvas.restore();
                        self.gs = saved;
                        self.tm = tm;
                        self.tlm = tlm;
                        done?;
                        self.stats.glyphs += 1;
                    }
                }
            } else if batch && gid != 0 && gid < 65536 {
                self.run_ids.push(gid as u16);
                self.run_x.push(along as f32);
                self.stats.glyphs += 1;
            } else if self.draw && self.gs.tr != 3 && self.gs.tr != 7 {
                match self.glyph_path(fi, gid) {
                    Some(gi) => {
                        self.stats.glyphs += 1;
                        if let Some(path) = self.cache.glyph_paths[gi].clone() {
                            let saved = self.canvas.matrix();
                            self.canvas.concat(css6(self.tm));
                            self.canvas.concat(css6([fs * self.gs.th, 0.0, 0.0, fs, 0.0, self.gs.rise]));
                            self.canvas.concat(Transform::from_scale(1.0 / units, 1.0 / units));
                            let tr = self.gs.tr & 3;
                            if tr == 0 || tr == 2 {
                                self.canvas.draw_path(&path, false, &Ink::solid(self.gs.fill, self.gs.blend));
                            }
                            let grow = text_growth(&self.tm, fs, self.gs.th, units);
                            if (tr == 1 || tr == 2) && grow > 0.0 {
                                self.stroke(&path, self.gs.stroke, self.gs.lw / grow);
                            }
                            self.canvas.set_matrix(saved);
                        }
                    }
                    None => self.stats.missing += 1,
                }
            }
            let sp = if !composite && code == 32 { self.gs.tw } else { 0.0 };
            let step = (w * fs + self.gs.tc + sp) * self.gs.th;
            along += step;
            self.tm = mul6([1.0, 0.0, 0.0, 1.0, step, 0.0], self.tm);
        }
        if !self.run_ids.is_empty() {
            let cache = &mut *self.cache;
            let font = &cache.fonts[fi];
            let mut outline = |id: u16, pb: &mut PathBuilder| glyph_outline(font, id as u32, pb);
            self.canvas.draw_glyphs(&mut cache.glyphs, gface, &self.run_ids, &self.run_x, self.gs.rise as f32, css6(start), ((fs * self.gs.th) as f32, fs as f32), units, self.gs.fill, self.gs.blend, &mut outline);
        }
        Ok(())
    }

    fn next_line(&mut self, tx: f64, ty: f64) {
        self.tlm = mul6([1.0, 0.0, 0.0, 1.0, tx, ty], self.tlm);
        self.tm = self.tlm;
    }

    fn xobject(&mut self, p: &'a Pdf, res: Option<&'a Object>, name: &str) -> R<()> {
        let Some(xs) = res.and_then(|r| p.get(r, "XObject")) else { return Ok(()) };
        let Some(held) = p.raw(xs, name) else { return Ok(()) };
        let Some(x) = p.resolve(held) else { return Ok(()) };
        if p.name_of(x, "Subtype").contains("Form") {
            return self.form(p, res, x);
        }
        if self.capture {
            self.note(FRect::xywh(0.0, 0.0, 1.0, 1.0));
        }
        if !self.draw {
            return Ok(());
        }
        let num = match p.kind(held) {
            Kind::Ref(n) => n,
            _ => 0,
        };
        let m = self.canvas.matrix();
        let sw = p.num_of(x, "Width", 1.0);
        let sh = p.num_of(x, "Height", 1.0);
        let landed = landing(&m);
        let land = landed.map(|(r, _)| r);
        let flip = landed.is_some_and(|(_, f)| f);
        let (dw, dh) = match land {
            Some(r) => (r.width() as f64, r.height() as f64),
            None => {
                let across = map_vector(&m, 1.0, 0.0);
                let down = map_vector(&m, 0.0, 1.0);
                (((across.0 * across.0 + across.1 * across.1).sqrt() as f64).max(1.0), ((down.0 * down.0 + down.1 * down.1).sqrt() as f64).max(1.0))
            }
        };
        let shrink = ((sw / dw).min(sh / dh).max(0.0) as u64).clamp(1, 64);
        let fill = fill_word(self.gs.fill) | 0xff00_0000;
        // A picture that is upside down and was not turned over is drawn through the matrix.
        let plain = if flip { None } else { land };
        if num != 0 {
            if let Some(k) = self.cache.images.get(&num) {
                if k.fill == 0 || k.fill == fill {
                    if k.sized {
                        if k.turned == flip && k.img.w as f64 == dw && k.img.h as f64 == dh && land.is_some() {
                            let img = k.img.clone();
                            self.place(&img, land);
                            return Ok(());
                        }
                    } else if k.full || (k.img.w as f64 >= dw.floor() && k.img.h as f64 >= dh.floor()) {
                        let img = k.img.clone();
                        self.place(&img, plain);
                        return Ok(());
                    }
                }
            }
        }
        let by = reduction(p, x, shrink);
        // Made from what is kept when that can be: the picture decoded like this, a one-bit picture's decoded
        // stream, or a more detailed picture, averaged when it has twice the detail or more.
        let mut from = by;
        let mut decoded: Option<Pix> = None;
        let mut bits: Vec<u8> = Vec::new();
        if num != 0 {
            if let Some(s) = self.cache.borrow(source_key(num, by), fill) {
                decoded = Some(s.pix);
            } else if let Some(s) = self.cache.borrow(source_key(num, 0), 0) {
                bits = s.bits;
            } else {
                let b = self.cache.finer(num, by, fill);
                if b > 0 && by / b < 2 {
                    if let Some(s) = self.cache.borrow(source_key(num, b), fill) {
                        decoded = Some(s.pix);
                        from = b;
                    }
                } else if b > 0 {
                    if let Some(s) = self.cache.sources.get(&source_key(num, b)) {
                        decoded = Some(shrink_pix(&s.pix, by / b));
                    }
                }
            }
        }
        if decoded.is_none() {
            decoded = load_image(p, res, x, self.gs.fill, 0, by, &mut bits)?;
            if num != 0 {
                self.cache.lend(source_key(num, 0), Source { pix: Pix { w: 0, h: 0, px: Vec::new(), opaque: true }, bits, fill: 0, stamp: 0 });
            }
        }
        let Some(got) = decoded else {
            self.stats.images += 1;
            return Ok(());
        };
        let stencil = p.truth(x, "ImageMask");
        // Kept at the size it lands on, it is copied from then on.
        let sized = match land {
            Some(r) => fits(&got, r, flip) && !(num != 0 && self.sized.contains(&num)),
            None => false,
        };
        let kept_fill = if stencil { fill } else { 0 };
        if sized {
            let img = self.cache.image_of(fit_pix(&got, dw as u64, dh as u64, flip));
            if num != 0 {
                self.cache.keep(num, Kept { img: img.clone(), full: false, fill: kept_fill, sized: true, turned: flip });
                self.cache.lend(source_key(num, from), Source { pix: got, bits: Vec::new(), fill: kept_fill, stamp: 0 });
                self.sized.insert(num);
            }
            self.place(&img, land);
        } else {
            let img = self.cache.image_of(got);
            if num != 0 {
                let full = img.w as f64 >= sw && img.h as f64 >= sh;
                self.cache.keep(num, Kept { img: img.clone(), full, fill: kept_fill, sized: false, turned: false });
            }
            self.place(&img, plain);
        }
        Ok(())
    }

    fn form(&mut self, p: &'a Pdf, res: Option<&'a Object>, x: &'a Object) -> R<()> {
        if self.depth > 12 {
            return Ok(());
        }
        let body = p.stream(x)?;
        let inner = p.get(x, "Resources").or(res);
        let m = p.get(x, "Matrix").map(|v| p.nums(v)).unwrap_or_default();
        let b = p.get(x, "BBox").map(|v| p.nums(v)).unwrap_or_default();
        let saved = self.gs;
        // A transparency group is one picture: the opacity and blend mode it is painted with apply to it as a
        // whole, and what blends inside one that stands alone blends with the group only.
        let mut group = false;
        let mut layer = false;
        let bare_layer = self.bare_layer;
        let group_veils = self.group_veils;
        if self.draw {
            if let Some(g) = p.get(x, "Group") {
                if p.kind(g) == Kind::Dict {
                    group = true;
                    self.group_veils = self.veils.len();
                    let painted = saved.fill.a < 1.0 || saved.blend != BlendMode::SourceOver;
                    let alone = p.truth(g, "I");
                    layer = painted || (alone && blends(p, inner));
                    self.bare_layer = layer && !alone;
                    if p.truth(g, "K") {
                        self.stats.groups += 1;
                    }
                }
            }
        }
        let floor = self.floor;
        let count = self.canvas.save();
        if m.len() == 6 {
            self.canvas.concat(css6(six(&m)));
        }
        if b.len() == 4 {
            let r0 = FRect::xywh(b[0] as f32, b[1] as f32, (b[2] - b[0]) as f32, (b[3] - b[1]) as f32);
            if !self.clip_box(r0) {
                self.canvas.clip_rect(r0);
            }
        }
        if layer {
            self.canvas.save_layer(None, Layer::Over(saved.fill.a, saved.blend));
        }
        if group {
            self.gs.fill.a = 1.0;
            self.gs.stroke.a = 1.0;
            self.gs.blend = BlendMode::SourceOver;
        }
        self.floor = self.stack.len();
        self.depth += 1;
        let done = self.run(p, inner, &body);
        self.depth -= 1;
        self.stack.truncate(self.floor);
        self.floor = floor;
        self.bare_layer = bare_layer;
        self.group_veils = group_veils;
        self.canvas.restore_to(count);
        self.gs = saved;
        done
    }

    /// Begins soft mask `v`, the `SMask` of a graphics state.
    fn veil(&mut self, p: &'a Pdf, res: Option<&'a Object>, v: &'a Object) {
        let Some(g) = p.get(v, "G") else { return };
        if p.kind(g) != Kind::Stream {
            return;
        }
        let luma = !p.name_of(v, "S").contains("Alpha");
        if p.get(v, "TR").is_some_and(|t| p.kind(t) != Kind::Name) {
            self.stats.masks += 1;
        }
        let mut back = BLACK;
        if luma {
            if let Some(bc) = p.get(v, "BC") {
                let c = p.nums(bc);
                back = plain(if c.len() == 4 { 2 } else if c.len() == 3 { 1 } else { 0 }, &c, BLACK);
            }
        }
        // Outside the group the mask is the backdrop's lightness, or nothing: when that hides everything the layer
        // need be no larger than the group.
        let mut bounds = None;
        if !luma || back.r + back.g + back.b < 0.004 {
            if let Some(bb) = p.get(g, "BBox") {
                let v4 = p.nums(bb);
                let mut m = ID6;
                if let Some(mv) = p.get(g, "Matrix") {
                    let v6 = p.nums(mv);
                    if v6.len() == 6 {
                        m = six(&v6);
                    }
                }
                if v4.len() == 4 {
                    let r0 = FRect { l: v4[0].min(v4[2]) as f32, t: v4[1].min(v4[3]) as f32, r: v4[0].max(v4[2]) as f32, b: v4[1].max(v4[3]) as f32 };
                    bounds = Some(map_rect(&css6(m), r0));
                }
            }
        }
        self.canvas.save_layer(bounds, Layer::Over(1.0, BlendMode::SourceOver));
        self.veils.push(Veil { g, res, m: self.canvas.matrix(), luma, back, count: self.canvas.save_count() });
    }

    /// Ends the newest soft mask: its group is drawn in the space the mask was set in, and what was drawn under the
    /// mask keeps as much as the group is light there, or opaque for a mask of the other kind.
    fn unveil(&mut self, p: &'a Pdf) {
        let Some(v) = self.veils.pop() else { return };
        self.canvas.save_layer(None, Layer::Keep { luma: v.luma });
        let saved = self.gs;
        let tm = self.tm;
        let tlm = self.tlm;
        self.gs = GState::default();
        self.canvas.set_matrix(v.m);
        if v.luma && v.back.r + v.back.g + v.back.b >= 0.004 {
            self.canvas.draw_paint(&Ink::solid(v.back, BlendMode::SourceOver));
        }
        if self.form(p, v.res, v.g).is_err() {
            self.stats.errors += 1;
        }
        self.gs = saved;
        self.tm = tm;
        self.tlm = tlm;
        self.canvas.restore();
        self.canvas.restore();
    }

    /// Ends the soft masks that began at this depth of saves.
    fn unveil_here(&mut self, p: &'a Pdf) {
        while self.veils.last().is_some_and(|v| v.count == self.canvas.save_count()) {
            self.unveil(p);
        }
    }

    fn shading(&mut self, p: &'a Pdf, res: Option<&'a Object>, name: &str) -> R<()> {
        let Some(sh) = res.and_then(|r| p.get(r, "Shading")).and_then(|all| p.get(all, name)) else { return Ok(()) };
        match load_shade(p, res, sh)? {
            Some(s) => {
                if let Some(shader) = s.shader(Transform::identity()) {
                    self.canvas.draw_paint(&Ink { color: Color { a: self.gs.fill.a, ..BLACK }, shader: Some(&shader), blend: BlendMode::SourceOver });
                }
            }
            None => self.stats.shadings += 1,
        }
        Ok(())
    }

    /// The index of shading pattern `name`, or -1 for a pattern that cannot be drawn.
    fn pattern(&mut self, p: &'a Pdf, res: Option<&'a Object>, name: &str) -> R<i64> {
        let Some(pat) = res.and_then(|r| p.get(r, "Pattern")).and_then(|all| p.get(all, name)) else { return Ok(-1) };
        if p.num_of(pat, "PatternType", 0.0) != 2.0 {
            self.stats.tilings += 1;
            return Ok(-1);
        }
        let Some(sh) = p.get(pat, "Shading") else { return Ok(-1) };
        let Some(mut s) = load_shade(p, res, sh)? else {
            self.stats.shadings += 1;
            return Ok(-1);
        };
        if let Some(m) = p.get(pat, "Matrix") {
            let v = p.nums(m);
            if v.len() == 6 {
                s.m = six(&v);
            }
        }
        self.shades.push(s);
        Ok(self.shades.len() as i64 - 1)
    }

    /// Draws an image over the pixels of `land`, or over the unit square when there are none: copied when it has
    /// their size.
    fn place(&mut self, img: &Img, land: Option<IRect>) {
        let Some(at) = land else { return self.blit(img) };
        if !self.draw {
            return;
        }
        self.stats.drawn += 1;
        self.canvas.draw_image_at(img, at, self.gs.fill.a, self.gs.blend);
    }

    fn blit(&mut self, img: &Img) {
        if !self.draw || img.w <= 0 || img.h <= 0 {
            return;
        }
        self.stats.drawn += 1;
        let saved = self.canvas.matrix();
        self.canvas.concat(Transform::from_row(1.0 / img.w as f32, 0.0, 0.0, -1.0 / img.h as f32, 0.0, 1.0));
        self.canvas.draw_image(img, self.gs.fill.a, self.gs.blend);
        self.canvas.set_matrix(saved);
    }

    fn inline_image(&mut self, p: &'a Pdf, res: Option<&'a Object>, args: &[Val], d: &[u8], at: &mut usize) -> R<()> {
        let (mut w, mut h, mut bpc) = (0u64, 0u64, 8u64);
        let mut mask = false;
        let mut inv = false;
        let mut filter = "";
        let mut cs = cs_simple(0);
        let mut parms: &[Val] = &[];
        for pair in args.chunks_exact(2) {
            let Val::Name(key) = pair[0] else { continue };
            let v = &pair[1];
            match key {
                "W" | "Width" => w = v.num().max(0.0) as u64,
                "H" | "Height" => h = v.num().max(0.0) as u64,
                "BPC" | "BitsPerComponent" => bpc = v.num().max(0.0) as u64,
                "IM" | "ImageMask" => mask = matches!(v, Val::Op("true")),
                "CS" | "ColorSpace" => cs = inline_cs(p, res, v)?,
                "F" | "Filter" => {
                    filter = match v {
                        Val::Name(n) => n,
                        Val::Arr(fs) => name_arg(fs, 0),
                        _ => "",
                    }
                }
                "D" | "Decode" => {
                    if let Val::Arr(dv) = v {
                        inv = arg(dv, 0) > arg(dv, 1);
                    }
                }
                "DP" | "DecodeParms" => match v {
                    Val::Dict(kv) => parms = kv,
                    Val::Arr(all) => {
                        if let Some(Val::Dict(kv)) = all.first() {
                            parms = kv;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let n = d.len();
        if *at < n && is_ws(d[*at]) {
            *at += 1;
        }
        let from = *at;
        let row = if mask { (w + 7) / 8 } else { (w.saturating_mul(cs.n).saturating_mul(bpc).saturating_add(7)) / 8 };
        let plain_len = row.saturating_mul(h);
        if filter.is_empty() && (from as u64).saturating_add(plain_len) <= n as u64 {
            *at = from + plain_len as usize;
        }
        while *at + 1 < n && !(d[*at] == b'E' && d[*at + 1] == b'I' && (*at == from || is_ws(d[*at - 1])) && (*at + 2 >= n || is_ws(d[*at + 2]))) {
            *at += 1;
        }
        let end = *at;
        *at = n.min(*at + 2);
        if w == 0 || h == 0 || w.saturating_mul(h) > 16_000_000 || end <= from {
            self.stats.images += 1;
            return Ok(());
        }
        let raw = &d[from..end];
        if filter == "DCT" || filter == "DCTDecode" {
            match decode_picture(raw) {
                Some(pix) => {
                    let img = self.cache.image_of(pix);
                    self.blit(&img);
                }
                None => self.stats.images += 1,
            }
            return Ok(());
        }
        let data: Vec<u8> = match filter {
            "" => raw.to_vec(),
            "Fl" | "FlateDecode" => {
                // What lies between the data and `EI` is not part of it.
                let mut out = Vec::new();
                if raw.len() > 2 {
                    let (got, ok) = inflate_prefix(&raw[2..], false);
                    let need = (w.saturating_mul(cs.n).saturating_mul(bpc).saturating_add(7) / 8).saturating_mul(h);
                    if ok || got.len() as u64 >= need {
                        out = got;
                    }
                }
                unpredict(out, parm(parms, "Predictor", 1.0) as u64, parm(parms, "Colors", 1.0) as u64, parm(parms, "BitsPerComponent", 8.0) as u64, parm(parms, "Columns", 1.0) as u64)
            }
            "CCF" | "CCITTFaxDecode" => ccitt_decode(
                raw,
                CcittParams {
                    k: parm(parms, "K", 0.0) as i64,
                    columns: parm(parms, "Columns", 1728.0) as u64,
                    rows: parm(parms, "Rows", h as f64) as u64,
                    black_is_1: parm(parms, "BlackIs1", 0.0) != 0.0,
                    byte_align: parm(parms, "EncodedByteAlign", 0.0) != 0.0,
                    end_of_line: parm(parms, "EndOfLine", 0.0) != 0.0,
                    end_of_block: parm(parms, "EndOfBlock", 1.0) != 0.0,
                },
            ),
            _ => Vec::new(),
        };
        if data.is_empty() {
            self.stats.images += 1;
            return Ok(());
        }
        let pix = if mask { mask_rgba(w, h, inv, &data, self.gs.fill) } else { toned(&cs, samples_rgba(&cs, w, h, bpc, inv, &data, 1)) };
        let img = self.cache.image_of(pix);
        self.blit(&img);
        Ok(())
    }

    fn ext_gstate(&mut self, p: &'a Pdf, res: Option<&'a Object>, name: &str) {
        let Some(g) = res.and_then(|r| p.get(r, "ExtGState")).and_then(|gs| p.get(gs, name)) else { return };
        if self.draw {
            if let Some(v) = p.get(g, "SMask") {
                self.unveil_here(p);
                // A mask set further out in this same group can only end where it was set, so it stays.
                if self.veils.len() > self.group_veils {
                    self.stats.masks += 1;
                }
                if p.kind(v) == Kind::Dict {
                    self.veil(p, res, v);
                }
            }
        }
        if let Some(v) = p.get(g, "LW") {
            self.gs.lw = p.num(v) as f32;
        }
        if let Some(v) = p.get(g, "ca") {
            self.gs.fill.a = p.num(v) as f32;
        }
        if let Some(v) = p.get(g, "CA") {
            self.gs.stroke.a = p.num(v) as f32;
        }
        if let Some(v) = p.get(g, "BM") {
            self.gs.blend = blend_of(p, v);
            if self.bare_layer && self.gs.blend != BlendMode::SourceOver {
                self.stats.groups += 1;
            }
        }
    }

    fn exec(&mut self, p: &'a Pdf, res: Option<&'a Object>, op: &str, args: &[Val]) -> R<()> {
        match op {
            "m" => {
                self.cx = argf(args, 0);
                self.cy = argf(args, 1);
                self.path.move_to(self.cx, self.cy);
            }
            "l" => {
                self.cx = argf(args, 0);
                self.cy = argf(args, 1);
                self.path.line_to(self.cx, self.cy);
            }
            "c" => {
                self.path.cubic_to(argf(args, 0), argf(args, 1), argf(args, 2), argf(args, 3), argf(args, 4), argf(args, 5));
                self.cx = argf(args, 4);
                self.cy = argf(args, 5);
            }
            "v" => {
                self.path.cubic_to(self.cx, self.cy, argf(args, 0), argf(args, 1), argf(args, 2), argf(args, 3));
                self.cx = argf(args, 2);
                self.cy = argf(args, 3);
            }
            "y" => {
                self.path.cubic_to(argf(args, 0), argf(args, 1), argf(args, 2), argf(args, 3), argf(args, 2), argf(args, 3));
                self.cx = argf(args, 2);
                self.cy = argf(args, 3);
            }
            "h" => self.path.close(),
            "re" => {
                let (x, y, w, h) = (argf(args, 0), argf(args, 1), argf(args, 2), argf(args, 3));
                self.path.move_to(x, y);
                self.path.line_to(x + w, y);
                self.path.line_to(x + w, y + h);
                self.path.line_to(x, y + h);
                self.path.close();
                self.cx = x;
                self.cy = y;
            }
            "f" | "F" => self.paint(true, false, false),
            "f*" => self.paint(true, false, true),
            "S" => self.paint(false, true, false),
            "s" => {
                self.path.close();
                self.paint(false, true, false);
            }
            "B" => self.paint(true, true, false),
            "B*" => self.paint(true, true, true),
            "b" => {
                self.path.close();
                self.paint(true, true, false);
            }
            "b*" => {
                self.path.close();
                self.paint(true, true, true);
            }
            "n" => self.paint(false, false, false),
            "W" => self.clip = 1,
            "W*" => self.clip = 2,
            "q" => {
                self.canvas.save();
                self.stack.push(self.gs);
            }
            "Q" => {
                if self.stack.len() > self.floor {
                    self.unveil_here(p);
                    if let Some(g) = self.stack.pop() {
                        self.gs = g;
                    }
                    self.canvas.restore();
                }
            }
            "cm" => self.canvas.concat(css6([arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3), arg(args, 4), arg(args, 5)])),
            "d" => {
                self.gs.dash = -1;
                if let Some(Val::Arr(items)) = args.first() {
                    let mut pat: Vec<f32> = items.iter().map(|v| v.num() as f32).collect();
                    if pat.len() % 2 == 1 {
                        pat.extend_from_within(..);
                    }
                    let total: f32 = pat.iter().sum();
                    if !pat.is_empty() && total > 0.0 {
                        self.dashes.push(pat);
                        self.phases.push(argf(args, 1));
                        self.gs.dash = self.dashes.len() as i64 - 1;
                    }
                }
            }
            "w" => self.gs.lw = argf(args, 0),
            "J" => self.gs.cap = arg(args, 0) as i32,
            "j" => self.gs.join = arg(args, 0) as i32,
            "M" => self.gs.miter = argf(args, 0),
            "g" | "rg" | "k" => {
                self.gs.fill_pat = -1;
                self.gs.fill_cs = -1;
                self.gs.fill = color_of(args, self.gs.fill);
            }
            "G" | "RG" | "K" => {
                self.gs.stroke_cs = -1;
                self.gs.stroke = color_of(args, self.gs.stroke);
            }
            "cs" => {
                self.gs.fill_cs = self.set_space(p, res, args)?;
                self.gs.fill = Color { a: self.gs.fill.a, ..BLACK };
            }
            "CS" => {
                self.gs.stroke_cs = self.set_space(p, res, args)?;
                self.gs.stroke = Color { a: self.gs.stroke.a, ..BLACK };
            }
            "scn" if matches!(args.last(), Some(Val::Name(_))) => {
                self.gs.fill_pat = self.pattern(p, res, name_arg(args, args.len() - 1))?;
            }
            "sc" | "scn" => {
                self.gs.fill_pat = -1;
                self.gs.fill = if self.gs.fill_cs >= 0 { space_color(&self.spaces[self.gs.fill_cs as usize], args, self.gs.fill) } else { color_of(args, self.gs.fill) };
            }
            "SC" | "SCN" => {
                self.gs.stroke = if self.gs.stroke_cs >= 0 { space_color(&self.spaces[self.gs.stroke_cs as usize], args, self.gs.stroke) } else { color_of(args, self.gs.stroke) };
            }
            "gs" => self.ext_gstate(p, res, name_arg(args, 0)),
            "BT" => {
                self.tm = ID6;
                self.tlm = ID6;
            }
            "Tc" => self.gs.tc = arg(args, 0),
            "Tw" => self.gs.tw = arg(args, 0),
            "Tz" => self.gs.th = arg(args, 0) / 100.0,
            "TL" => self.gs.tl = arg(args, 0),
            "Ts" => self.gs.rise = arg(args, 0),
            "Tr" => self.gs.tr = arg(args, 0) as i64,
            "Tf" => {
                self.gs.fs = arg(args, 1);
                self.set_font(p, res, name_arg(args, 0))?;
            }
            "Td" => self.next_line(arg(args, 0), arg(args, 1)),
            "TD" => {
                self.gs.tl = -arg(args, 1);
                self.next_line(arg(args, 0), arg(args, 1));
            }
            "Tm" => {
                self.tlm = [arg(args, 0), arg(args, 1), arg(args, 2), arg(args, 3), arg(args, 4), arg(args, 5)];
                self.tm = self.tlm;
            }
            "T*" => self.next_line(0.0, -self.gs.tl),
            "Tj" | "'" | "\"" => {
                let mut at = 0;
                if op == "'" {
                    self.next_line(0.0, -self.gs.tl);
                }
                if op == "\"" {
                    self.gs.tw = arg(args, 0);
                    self.gs.tc = arg(args, 1);
                    self.next_line(0.0, -self.gs.tl);
                    at = 2;
                }
                if let Some(Val::Str(s)) = args.get(at) {
                    self.show(p, s)?;
                }
            }
            "TJ" => {
                if let Some(Val::Arr(items)) = args.first() {
                    for v in items {
                        match v {
                            Val::Str(s) => self.show(p, s)?,
                            Val::Num(n) => self.tm = mul6([1.0, 0.0, 0.0, 1.0, -n / 1000.0 * self.gs.fs * self.gs.th, 0.0], self.tm),
                            _ => {}
                        }
                    }
                }
            }
            "Do" => self.xobject(p, res, name_arg(args, 0))?,
            "sh" if self.draw => self.shading(p, res, name_arg(args, 0))?,
            _ => {}
        }
        Ok(())
    }

    pub fn run(&mut self, p: &'a Pdf, res: Option<&'a Object>, d: &[u8]) -> R<()> {
        let veiled = self.veils.len();
        let done = self.run_ops(p, res, d);
        // A soft mask ends with the content that set it, and so do the saves that content left open above it.
        while self.veils.len() > veiled {
            let count = self.veils[self.veils.len() - 1].count;
            while self.canvas.save_count() > count {
                self.canvas.restore();
                if let Some(g) = self.stack.pop() {
                    self.gs = g;
                }
            }
            self.unveil(p);
        }
        done
    }

    fn run_ops(&mut self, p: &'a Pdf, res: Option<&'a Object>, d: &[u8]) -> R<()> {
        let mut at = 0;
        let mut args: Vec<Val> = Vec::new();
        loop {
            match next_val(d, &mut at) {
                Val::End => return Ok(()),
                // `true`, `false` and `null` are operands, as in `/IM true`.
                Val::Op(name) if !matches!(name, "true" | "false" | "null") => {
                    if name == "ID" {
                        self.inline_image(p, res, &args, d, &mut at)?;
                    } else if self.exec(p, res, name, &args).is_err() {
                        self.stats.errors += 1;
                    }
                    args.clear();
                }
                v => args.push(v),
            }
        }
    }

    fn annots(&mut self, p: &'a Pdf, page: Page<'a>) {
        let Some(all) = p.get(page.obj, "Annots") else { return };
        for item in p.items(all) {
            let Some(a) = p.resolve(item) else { continue };
            let flags = p.num_of(a, "F", 0.0).max(0.0) as u64;
            if (flags & 2) != 0 || (flags & 32) != 0 {
                continue;
            }
            if p.name_of(a, "Subtype").contains("Popup") {
                continue;
            }
            let Some(n0) = p.get(a, "AP").and_then(|ap| p.get(ap, "N")) else { continue };
            let n = if p.kind(n0) == Kind::Stream {
                n0
            } else {
                let Some(s) = p.get(n0, &bare(&p.name_of(a, "AS"))) else { continue };
                s
            };
            if p.kind(n) != Kind::Stream {
                continue;
            }
            let Some(rc) = p.get(a, "Rect") else { continue };
            let rect = p.nums(rc);
            if rect.len() != 4 {
                continue;
            }
            let bb = p.get(n, "BBox").map(|b| p.nums(b)).unwrap_or_default();
            if bb.len() != 4 {
                continue;
            }
            let mut m = ID6;
            if let Some(mv) = p.get(n, "Matrix") {
                let v = p.nums(mv);
                if v.len() == 6 {
                    m = six(&v);
                }
            }
            let (mut x0, mut y0, mut x1, mut y1) = (1.0e30f64, 1.0e30f64, -1.0e30f64, -1.0e30f64);
            for k in 0..4 {
                let px = if k % 2 == 0 { bb[0] } else { bb[2] };
                let py = if k < 2 { bb[1] } else { bb[3] };
                let tx = px * m[0] + py * m[2] + m[4];
                let ty = px * m[1] + py * m[3] + m[5];
                x0 = x0.min(tx);
                y0 = y0.min(ty);
                x1 = x1.max(tx);
                y1 = y1.max(ty);
            }
            let (rx0, ry0, rx1, ry1) = (rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3]));
            let sx = if x1 > x0 { (rx1 - rx0) / (x1 - x0) } else { 1.0 };
            let sy = if y1 > y0 { (ry1 - ry0) / (y1 - y0) } else { 1.0 };
            self.gs = GState::default();
            self.canvas.save();
            self.canvas.concat(css6([sx, 0.0, 0.0, sy, rx0 - x0 * sx, ry0 - y0 * sy]));
            if self.form(p, None, n).is_err() {
                self.stats.errors += 1;
            }
            self.canvas.restore();
        }
    }
}

/// A drawn page: red, green, blue and alpha bytes for each pixel, every pixel opaque. `px` has `margin` more pixels
/// on every side than the `w` by `h` that make the picture; read it through `row`.
pub struct Shot {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
    pub stats: Stats,
    pub margin: u32,
}

impl Shot {
    /// Row `j` of the picture, counted from the top: four bytes a pixel.
    pub fn row(&self, j: usize) -> &[u8] {
        let m = self.margin as usize;
        let at = ((j + m) * (self.w as usize + 2 * m) + m) * 4;
        &self.px[at..at + self.w as usize * 4]
    }

    /// The pixel at `x`, `y` as a word: red in the low byte, alpha in the top one.
    pub fn word(&self, x: usize, y: usize) -> u32 {
        let r = &self.row(y)[x * 4..x * 4 + 4];
        u32::from_le_bytes([r[0], r[1], r[2], r[3]])
    }

    /// The pixels as red, green, blue, alpha bytes without the margin.
    pub fn rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.w as usize * self.h as usize * 4);
        for j in 0..self.h as usize {
            out.extend_from_slice(self.row(j));
        }
        for a in out.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        out
    }
}

pub fn render_page<'a>(p: &'a Pdf, cache: &mut Cache<'a>, n: usize, zoom: f64) -> R<Shot> {
    render_region(p, cache, n, zoom, 0, 0, 0, 0)
}

/// How many pixels are drawn past each side of what is asked for and then left out. A shape that crosses the edge
/// of the canvas gets different edges there than the same shape drawn whole, so a part of a page would not match
/// the page.
const MARGIN: i32 = 8;

fn page_base(page: &Page, zoom: f64) -> ([f64; 6], i64, f64, f64) {
    let w0 = (page.x1 - page.x0) * zoom;
    let h0 = (page.y1 - page.y0) * zoom;
    let turn = ((page.rotate % 360) + 360) % 360;
    let mut base: [f64; 6] = [zoom, 0.0, 0.0, -zoom, -page.x0 * zoom, page.y1 * zoom];
    if turn == 90 {
        base = mul6(base, [0.0, 1.0, -1.0, 0.0, h0, 0.0]);
    } else if turn == 180 {
        base = mul6(base, [-1.0, 0.0, 0.0, -1.0, w0, h0]);
    } else if turn == 270 {
        base = mul6(base, [0.0, -1.0, 1.0, 0.0, 0.0, w0]);
    }
    (base, turn, w0, h0)
}

/// Page `n` at `zoom`, or the `w` by `h` pixels of it whose top left is at `x`, `y`; a `w` of 0 means the whole page.
#[allow(clippy::too_many_arguments)]
pub fn render_region<'a>(p: &'a Pdf, cache: &mut Cache<'a>, n: usize, zoom: f64, x: i32, y: i32, w: i32, h: i32) -> R<Shot> {
    let page = p.page(n)?;
    let (mut base, turn, w0, h0) = page_base(&page, zoom);
    let sideways = turn == 90 || turn == 270;
    let whole = |v: f64| ((v - 0.001).ceil().clamp(1.0, 32768.0)) as i32;
    let ow = if w > 0 { w } else { whole(if sideways { h0 } else { w0 }) };
    let oh = if w > 0 { h } else { whole(if sideways { w0 } else { h0 }) };
    let ox = if w > 0 { x } else { 0 };
    let oy = if w > 0 { y } else { 0 };
    base = mul6(base, [1.0, 0.0, 0.0, 1.0, (MARGIN - ox) as f64, (MARGIN - oy) as f64]);
    let mut it = Interp::new(ow + 2 * MARGIN, oh + 2 * MARGIN, cache);
    it.canvas.set_matrix(css6(base));
    it.base = css6(base);
    let done = p.contents(page).and_then(|body| it.run(p, page.res, &body));
    if done.is_ok() {
        while it.stack.pop().is_some() {
            it.canvas.restore();
        }
        it.annots(p, page);
    }
    let stats = it.stats;
    let (px, _, _) = it.canvas.take();
    cache.trim();
    done?;
    Ok(Shot { w: ow as u32, h: oh as u32, px, stats, margin: MARGIN as u32 })
}

/// The text of page `n`, in points with the origin at the page's top left.
pub fn page_text<'a>(p: &'a Pdf, cache: &mut Cache<'a>, n: usize) -> R<TextPage> {
    let page = p.page(n)?;
    let (base, turn, w0, h0) = page_base(&page, 1.0);
    let spare = std::mem::take(&mut cache.spare);
    let mut it = Interp::new(1, 1, cache);
    it.draw = false;
    it.capture = true;
    it.canvas.set_matrix(css6(base));
    let body = p.contents(page)?;
    it.run(p, page.res, &body)?;
    let mut t = build_lines(&it.chars);
    t.marks = std::mem::take(&mut it.marks);
    drop(it);
    cache.spare = spare;
    let sideways = turn == 90 || turn == 270;
    t.w = (if sideways { h0 } else { w0 }) as f32;
    t.h = (if sideways { w0 } else { h0 }) as f32;
    for f in &cache.fonts {
        t.styles.push(Style { bold: f.bold, italic: f.italic, mono: f.mono });
        t.names.push(f.name.clone());
    }
    Ok(t)
}
