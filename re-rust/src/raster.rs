//! Drawing: a canvas with saves, clips, layers and cached glyphs over tiny-skia.
use std::collections::HashMap;
use std::rc::Rc;
use tiny_skia as ts;
pub use tiny_skia::{BlendMode, Path, PathBuilder, Transform};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
pub const WHITE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

impl Color {
    fn skia(self) -> ts::Color {
        let f = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        ts::Color::from_rgba(f(self.r), f(self.g), f(self.b), f(self.a)).unwrap_or(ts::Color::BLACK)
    }
}

/// Whole pixels: left and top inside, right and bottom outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl IRect {
    pub fn width(&self) -> i32 {
        self.r - self.l
    }
    pub fn height(&self) -> i32 {
        self.b - self.t
    }
    pub fn is_empty(&self) -> bool {
        self.r <= self.l || self.b <= self.t
    }
    pub fn intersect(&self, o: IRect) -> IRect {
        IRect { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) }
    }
    pub fn contains(&self, o: IRect) -> bool {
        o.l >= self.l && o.t >= self.t && o.r <= self.r && o.b <= self.b
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FRect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl FRect {
    pub fn xywh(x: f32, y: f32, w: f32, h: f32) -> FRect {
        FRect { l: x, t: y, r: x + w, b: y + h }
    }
}

pub fn css6(m: [f64; 6]) -> Transform {
    Transform::from_row(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32)
}

pub fn map(m: &Transform, x: f32, y: f32) -> (f32, f32) {
    (m.sx * x + m.kx * y + m.tx, m.ky * x + m.sy * y + m.ty)
}

pub fn map_vector(m: &Transform, x: f32, y: f32) -> (f32, f32) {
    (m.sx * x + m.kx * y, m.ky * x + m.sy * y)
}

pub fn map_rect(m: &Transform, r: FRect) -> FRect {
    let c = [map(m, r.l, r.t), map(m, r.r, r.t), map(m, r.r, r.b), map(m, r.l, r.b)];
    let mut o = FRect { l: c[0].0, t: c[0].1, r: c[0].0, b: c[0].1 };
    for (x, y) in &c[1..] {
        o.l = o.l.min(*x);
        o.r = o.r.max(*x);
        o.t = o.t.min(*y);
        o.b = o.b.max(*y);
    }
    o
}

pub fn is_scale_translate(m: &Transform) -> bool {
    m.kx == 0.0 && m.ky == 0.0
}

/// Whether a rectangle stays one under `m`: it scales, or turns by a quarter.
pub fn keeps_rects(m: &Transform) -> bool {
    if m.kx != 0.0 || m.ky != 0.0 {
        return m.sx == 0.0 && m.sy == 0.0 && m.kx != 0.0 && m.ky != 0.0;
    }
    m.sx != 0.0 && m.sy != 0.0
}

/// The rectangle a path is, when it is one contour of four straight sides along the axes.
pub fn as_rect(p: &Path) -> Option<FRect> {
    let mut c: Vec<ts::Point> = Vec::with_capacity(5);
    let mut closed = false;
    let mut moved = false;
    for seg in p.segments() {
        if moved {
            return None;
        }
        match seg {
            // A move that nothing follows draws nothing.
            ts::PathSegment::MoveTo(_) if c.len() >= 4 => moved = true,
            _ if closed => return None,
            ts::PathSegment::MoveTo(q) if c.is_empty() => c.push(q),
            ts::PathSegment::LineTo(q) if !c.is_empty() && c.len() < 5 => c.push(q),
            ts::PathSegment::Close if c.len() >= 4 => closed = true,
            _ => return None,
        }
    }
    if c.len() < 4 || (c.len() == 5 && c[4] != c[0]) {
        return None;
    }
    let across = c[0].y == c[1].y && c[1].x == c[2].x && c[2].y == c[3].y && c[3].x == c[0].x;
    let down = c[0].x == c[1].x && c[1].y == c[2].y && c[2].x == c[3].x && c[3].y == c[0].y;
    if !across && !down {
        return None;
    }
    let l = c[0].x.min(c[2].x);
    let r = c[0].x.max(c[2].x);
    let t = c[0].y.min(c[2].y);
    let b = c[0].y.max(c[2].y);
    if !(l.is_finite() && r.is_finite() && t.is_finite() && b.is_finite()) {
        return None;
    }
    Some(FRect { l, t, r, b })
}

/// A decoded picture ready to draw; the pixels are shared, so a copy costs nothing.
#[derive(Clone, Debug)]
pub struct Img {
    pub id: u32,
    pub w: i32,
    pub h: i32,
    pub opaque: bool,
    pub px: Rc<Vec<u32>>,
}

impl Img {
    fn pixmap(&self) -> Option<ts::PixmapRef<'_>> {
        if self.w <= 0 || self.h <= 0 || self.px.len() != self.w as usize * self.h as usize {
            return None;
        }
        ts::PixmapRef::from_bytes(bytemuck::cast_slice(&self.px[..]), self.w as u32, self.h as u32)
    }
}

/// What a shape is filled with: a colour, or a shader whose alpha the colour's multiplies.
pub struct Ink<'a> {
    pub color: Color,
    pub shader: Option<&'a ts::Shader<'static>>,
    pub blend: BlendMode,
}

impl<'a> Ink<'a> {
    pub fn solid(color: Color, blend: BlendMode) -> Ink<'a> {
        Ink { color, shader: None, blend }
    }
}

pub struct Line<'a> {
    pub width: f32,
    pub cap: i32,
    pub join: i32,
    pub miter: f32,
    pub dash: Option<(&'a [f32], f32)>,
}

/// What a layer is to the one under it when it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layer {
    /// Painted over it with an opacity and a blend mode.
    Over(f32, BlendMode),
    /// What is under it keeps as much as the layer is opaque, or light.
    Keep { luma: bool },
}

struct Target {
    pix: ts::Pixmap,
    ox: i32,
    oy: i32,
}

/// Where drawing shows: inside `rect`, and as much as `mask` says when there is one. The mask has the size of the
/// target and is right inside `rect`; `trimmed` is it with nothing outside `rect`.
#[derive(Clone)]
struct Clip {
    rect: IRect,
    /// The same without the edges of the target: what the page itself clips to.
    open: IRect,
    mask: Option<Rc<ts::Mask>>,
    trimmed: Option<Rc<ts::Mask>>,
}

struct Save {
    world: Transform,
    clip: Clip,
    layer: Option<Layer>,
}

pub struct Canvas {
    targets: Vec<Target>,
    world: Transform,
    clip: Clip,
    saves: Vec<Save>,
}

const EVERYWHERE: IRect = IRect { l: i32::MIN / 2, t: i32::MIN / 2, r: i32::MAX / 2, b: i32::MAX / 2 };

/// What a stroke `width` wide covers when every piece of `p` is one line along an axis, at most `most` of them:
/// rectangles, with `square` ends or cut ones. `None` for any other path.
fn axis_lines(p: &Path, width: f32, square: bool, most: usize) -> Option<Vec<FRect>> {
    let h = width / 2.0;
    let e = if square { h } else { 0.0 };
    let mut out = Vec::new();
    let mut from: Option<ts::Point> = None;
    for seg in p.segments() {
        match seg {
            ts::PathSegment::MoveTo(q) => from = Some(q),
            ts::PathSegment::LineTo(q) => {
                let a = from.take()?;
                if out.len() >= most {
                    return None;
                }
                if a.x == q.x && a.y != q.y {
                    out.push(FRect { l: a.x - h, t: a.y.min(q.y) - e, r: a.x + h, b: a.y.max(q.y) + e });
                } else if a.y == q.y && a.x != q.x {
                    out.push(FRect { l: a.x.min(q.x) - e, t: a.y - h, r: a.x.max(q.x) + e, b: a.y + h });
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn round_out(r: FRect, grow: f32) -> Option<IRect> {
    let (l, t, rr, b) = (r.l - grow, r.t - grow, r.r + grow, r.b + grow);
    if !(l > -1.0e7 && t > -1.0e7 && rr < 1.0e7 && b < 1.0e7) {
        return None;
    }
    Some(IRect { l: l.floor() as i32, t: t.floor() as i32, r: rr.ceil() as i32, b: b.ceil() as i32 })
}

fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Each byte of `d` times `a` over 255.
#[inline(always)]
fn scale_word(d: u32, a: u32) -> u32 {
    let lo = (d & 0x00ff_00ff) * a + 0x0080_0080;
    let lo = ((lo + ((lo >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let hi = ((d >> 8) & 0x00ff_00ff) * a + 0x0080_0080;
    let hi = ((hi + ((hi >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    lo | (hi << 8)
}

/// The four bytes of a pixel, each in sixteen bits of its own, so that one multiplication scales them all.
#[inline(always)]
fn lanes(v: u32) -> u64 {
    let x = v as u64;
    (x & 0x00ff_00ff) | ((x & 0xff00_ff00) << 24)
}

#[inline(always)]
fn unlanes(t: u64) -> u32 {
    ((t & 0x00ff_00ff) | ((t >> 24) & 0xff00_ff00)) as u32
}

/// `ink` (premultiplied, in lanes, of alpha `ia`) over pixel `d` as far as `a` of 255 says.
#[inline(always)]
fn over(d: &mut [u8], ink: u64, ia: u32, a: u32) {
    let sa = if ia == 255 { a } else { mul255(ia, a) };
    let dv = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    let t = ink * a as u64 + lanes(dv) * (255 - sa) as u64 + 0x0080_0080_0080_0080;
    let t = ((t + ((t >> 8) & 0x00ff_00ff_00ff_00ff)) >> 8) & 0x00ff_00ff_00ff_00ff;
    d.copy_from_slice(&unlanes(t).to_le_bytes());
}

/// Opaque `ink`, four pixels of it, over four pixels as far as `a` says for each: every byte alike, so that the
/// compiler does them side by side.
#[inline(always)]
fn over4(d: &mut [u8; 16], a: [u8; 4], ink: &[u8; 16]) {
    let w = [a[0], a[0], a[0], a[0], a[1], a[1], a[1], a[1], a[2], a[2], a[2], a[2], a[3], a[3], a[3], a[3]];
    for i in 0..16 {
        let a = w[i] as u16;
        let t = ink[i] as u16 * a + d[i] as u16 * (255 - a) + 128;
        d[i] = ((t + (t >> 8)) >> 8) as u8;
    }
}

/// Paints premultiplied `ink` over a row of pixels as far as `cov` says.
#[inline]
fn blend_row(dst: &mut [u8], cov: &[u8], ink: [u8; 4]) {
    let il = lanes(u32::from_le_bytes(ink));
    let ia = ink[3] as u32;
    let mut d8 = dst.chunks_exact_mut(32);
    let mut c8 = cov.chunks_exact(8);
    for (d, c) in (&mut d8).zip(&mut c8) {
        if u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]) == 0 {
            continue;
        }
        for (d, &a) in d.chunks_exact_mut(4).zip(c) {
            if a == 255 && ia == 255 {
                d.copy_from_slice(&ink);
            } else if a != 0 {
                over(d, il, ia, a as u32);
            }
        }
    }
    for (d, &a) in d8.into_remainder().chunks_exact_mut(4).zip(c8.remainder()) {
        if a == 255 && ia == 255 {
            d.copy_from_slice(&ink);
        } else if a != 0 {
            over(d, il, ia, a as u32);
        }
    }
}

/// The same where a clip lets only `clip` of each pixel show.
#[inline]
fn blend_clipped(dst: &mut [u8], cov: &[u8], clip: &[u8], ink: [u8; 4]) {
    let il = lanes(u32::from_le_bytes(ink));
    let ia = ink[3] as u32;
    for ((d, &a), &k) in dst.chunks_exact_mut(4).zip(cov).zip(clip) {
        if a != 0 && k != 0 {
            over(d, il, ia, mul255(a as u32, k as u32));
        }
    }
}

#[inline(always)]
fn word_at(px: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([px[i], px[i + 1], px[i + 2], px[i + 3]])
}

#[inline(always)]
fn put_word(px: &mut [u8], i: usize, v: u32) {
    px[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

impl Canvas {
    pub fn on(w: i32, h: i32, back: Color) -> Canvas {
        Canvas::over(w, h, back, Vec::new())
    }

    /// A canvas in the memory of `spare`, which a canvas taken apart before gave back.
    pub fn over(w: i32, h: i32, back: Color, mut spare: Vec<u8>) -> Canvas {
        let w = w.clamp(1, 32768 + 64);
        let h = h.clamp(1, 32768 + 64);
        let size = ts::IntSize::from_wh(w as u32, h as u32).expect("a canvas of at least one pixel");
        let c = back.skia().premultiply().to_color_u8();
        let word = [c.red(), c.green(), c.blue(), c.alpha()];
        let n = w as usize * h as usize * 4;
        spare.clear();
        if word == [255; 4] {
            spare.resize(n, 255);
        } else {
            spare.extend(word.iter().copied().cycle().take(n));
        }
        let pix = ts::Pixmap::from_vec(spare, size).expect("a canvas of its size");
        Canvas {
            targets: vec![Target { pix, ox: 0, oy: 0 }],
            world: Transform::identity(),
            clip: Clip { rect: IRect { l: 0, t: 0, r: w, b: h }, open: EVERYWHERE, mask: None, trimmed: None },
            saves: Vec::new(),
        }
    }

    pub fn matrix(&self) -> Transform {
        self.world
    }

    pub fn set_matrix(&mut self, m: Transform) {
        self.world = m;
    }

    pub fn concat(&mut self, m: Transform) {
        self.world = self.world.pre_concat(m);
    }

    pub fn save_count(&self) -> i32 {
        self.saves.len() as i32 + 1
    }

    /// Returns the count before, which `restore_to` takes to undo this save.
    pub fn save(&mut self) -> i32 {
        self.saves.push(Save { world: self.world, clip: self.clip.clone(), layer: None });
        self.saves.len() as i32
    }

    pub fn restore(&mut self) {
        let Some(s) = self.saves.pop() else { return };
        if let Some(layer) = s.layer {
            if self.targets.len() > 1 {
                let top = self.targets.pop().expect("a layer");
                self.compose(top, layer, &s.clip);
            }
        }
        self.world = s.world;
        self.clip = s.clip;
    }

    pub fn restore_to(&mut self, n: i32) {
        while self.save_count() > n.max(1) {
            self.restore();
        }
    }

    fn origin(&self) -> (i32, i32) {
        let t = self.targets.last().expect("a target");
        (t.ox, t.oy)
    }

    /// From the space shapes are given in to the pixels of the target being drawn on.
    fn dev(&self) -> Transform {
        let (ox, oy) = self.origin();
        if ox == 0 && oy == 0 {
            self.world
        } else {
            self.world.post_translate(-ox as f32, -oy as f32)
        }
    }

    fn target_size(&self) -> (i32, i32) {
        let t = self.targets.last().expect("a target");
        (t.pix.width() as i32, t.pix.height() as i32)
    }

    /// Clips to whole pixels given in device space.
    pub fn clip_device(&mut self, r: IRect) {
        self.clip.rect = self.clip.rect.intersect(r);
        self.clip.open = self.clip.open.intersect(r);
        if self.clip.rect.is_empty() {
            self.clip.rect = IRect { l: self.clip.rect.l, t: self.clip.rect.t, r: self.clip.rect.l, b: self.clip.rect.t };
        }
        self.clip.trimmed = None;
    }

    /// Clips to a rectangle given in the current space, with soft edges.
    pub fn clip_rect(&mut self, r: FRect) {
        if let Some(rect) = ts::Rect::from_ltrb(r.l.min(r.r), r.t.min(r.b), r.l.max(r.r), r.t.max(r.b)) {
            self.clip_path(&PathBuilder::from_rect(rect), false);
        } else {
            self.clip_device(IRect { l: 0, t: 0, r: 0, b: 0 });
        }
    }

    pub fn clip_path(&mut self, p: &Path, even_odd: bool) {
        let t = self.dev();
        let (ox, oy) = self.origin();
        let (tw, th) = self.target_size();
        let b = p.bounds();
        let Some(dev_box) = round_out(map_rect(&self.world, FRect { l: b.left(), t: b.top(), r: b.right(), b: b.bottom() }), 1.0) else {
            return;
        };
        let rect = self.clip.rect.intersect(dev_box);
        if rect.is_empty() {
            self.clip_device(IRect { l: 0, t: 0, r: 0, b: 0 });
            return;
        }
        let Some(mut m) = ts::Mask::new(tw as u32, th as u32) else { return };
        let rule = if even_odd { ts::FillRule::EvenOdd } else { ts::FillRule::Winding };
        m.fill_path(p, rule, true, t);
        if let Some(old) = &self.clip.mask {
            let od = old.data();
            let nd = m.data_mut();
            for y in (rect.t - oy)..(rect.b - oy) {
                let row = y as usize * tw as usize;
                let (a, z) = (row + (rect.l - ox) as usize, row + (rect.r - ox) as usize);
                for (n, o) in nd[a..z].iter_mut().zip(&od[a..z]) {
                    *n = mul255(*n as u32, *o as u32) as u8;
                }
            }
        }
        self.clip.rect = rect;
        self.clip.open = self.clip.open.intersect(dev_box);
        self.clip.mask = Some(Rc::new(m));
        self.clip.trimmed = None;
    }

    /// The mask to draw something that lies within `b` with; `Err` when none of it shows.
    fn mask_for(&mut self, b: Option<IRect>) -> Result<Option<Rc<ts::Mask>>, ()> {
        let c = self.clip.rect;
        if c.is_empty() {
            return Err(());
        }
        if let Some(b) = b {
            if b.intersect(c).is_empty() {
                return Err(());
            }
            // Whether a mask is used must not depend on where the target ends: an edge is rounded another way with one.
            if self.clip.mask.is_none() && self.clip.open.contains(b) {
                return Ok(None);
            }
            if self.clip.mask.is_some() && c.contains(b) {
                return Ok(self.clip.mask.clone());
            }
        }
        let (tw, th) = self.target_size();
        let (ox, oy) = self.origin();
        if (self.clip.mask.is_some() || b.is_none()) && c.l <= ox && c.t <= oy && c.r >= ox + tw && c.b >= oy + th {
            return Ok(self.clip.mask.clone());
        }
        if self.clip.trimmed.is_none() {
            let Some(mut m) = ts::Mask::new(tw as u32, th as u32) else { return Err(()) };
            let nd = m.data_mut();
            for y in (c.t - oy).max(0)..(c.b - oy).min(th) {
                let row = y as usize * tw as usize;
                let (a, z) = (row + (c.l - ox).max(0) as usize, row + (c.r - ox).min(tw) as usize);
                if a >= z {
                    continue;
                }
                match &self.clip.mask {
                    Some(old) => nd[a..z].copy_from_slice(&old.data()[a..z]),
                    None => nd[a..z].fill(255),
                }
            }
            self.clip.trimmed = Some(Rc::new(m));
        }
        Ok(self.clip.trimmed.clone())
    }

    fn paint<'b>(ink: &Ink<'b>, aa: bool) -> ts::Paint<'b> {
        let shader = match ink.shader {
            Some(s) => {
                let mut s = s.clone();
                if ink.color.a < 1.0 {
                    s.apply_opacity(ink.color.a);
                }
                s
            }
            None => ts::Shader::SolidColor(ink.color.skia()),
        };
        ts::Paint { shader, blend_mode: ink.blend, anti_alias: aa, ..ts::Paint::default() }
    }

    fn path_box(&self, p: &Path, grow: f32) -> Option<IRect> {
        let b = p.bounds();
        round_out(map_rect(&self.world, FRect { l: b.left(), t: b.top(), r: b.right(), b: b.bottom() }), grow + 1.0)
    }

    /// Fills a rectangle given in device space, cut to the clip without a mask.
    fn fill_device(&mut self, d: FRect, ink: &Ink) {
        let c = self.clip.rect;
        let (ox, oy) = self.origin();
        let (tw, th) = self.target_size();
        let l = d.l.max(c.l as f32).max(ox as f32) - ox as f32;
        let t = d.t.max(c.t as f32).max(oy as f32) - oy as f32;
        let r = d.r.min(c.r as f32).min((ox + tw) as f32) - ox as f32;
        let b = d.b.min(c.b as f32).min((oy + th) as f32) - oy as f32;
        if !(l < r && t < b) {
            return;
        }
        let Some(rect) = ts::Rect::from_ltrb(l, t, r, b) else { return };
        let mut paint = Self::paint(ink, true);
        paint.shader.transform(self.dev());
        let top = self.targets.last_mut().expect("a target");
        top.pix.fill_rect(rect, &paint, Transform::identity(), None);
    }

    pub fn draw_path(&mut self, p: &Path, even_odd: bool, ink: &Ink) {
        if self.clip.mask.is_none() && keeps_rects(&self.world) {
            if let Some(r) = as_rect(p) {
                self.fill_device(map_rect(&self.world, r), ink);
                return;
            }
        }
        let b = self.path_box(p, 0.0);
        let Ok(mask) = self.mask_for(b) else { return };
        let t = self.dev();
        let rule = if even_odd { ts::FillRule::EvenOdd } else { ts::FillRule::Winding };
        let paint = Self::paint(ink, true);
        let top = self.targets.last_mut().expect("a target");
        top.pix.fill_path(p, &paint, rule, t, mask.as_deref());
    }

    pub fn stroke_path(&mut self, p: &Path, line: &Line, ink: &Ink) {
        let scale = (self.world.sx.abs() + self.world.kx.abs()).max(self.world.ky.abs() + self.world.sy.abs());
        // Rules, fraction bars and the sides of tables: each a rectangle, filled as one.
        if self.clip.mask.is_none() && line.dash.is_none() && line.cap != 1 && line.width * scale > 0.01 && keeps_rects(&self.world) {
            let apart = ink.shader.is_none() && ink.color.a >= 1.0 && ink.blend == BlendMode::SourceOver;
            if let Some(rects) = axis_lines(p, line.width, line.cap == 2, if apart { usize::MAX } else { 1 }) {
                for r in rects {
                    self.fill_device(map_rect(&self.world, r), ink);
                }
                return;
            }
        }
        let reach = line.width.abs() * scale * line.miter.max(1.5) + 2.0;
        let b = if reach.is_finite() { self.path_box(p, reach) } else { None };
        let Ok(mask) = self.mask_for(b) else { return };
        let t = self.dev();
        let paint = Self::paint(ink, true);
        let stroke = ts::Stroke {
            width: line.width.max(0.0),
            miter_limit: line.miter.max(1.0),
            line_cap: match line.cap {
                1 => ts::LineCap::Round,
                2 => ts::LineCap::Square,
                _ => ts::LineCap::Butt,
            },
            line_join: match line.join {
                1 => ts::LineJoin::Round,
                2 => ts::LineJoin::Bevel,
                _ => ts::LineJoin::Miter,
            },
            dash: line.dash.and_then(|(d, phase)| ts::StrokeDash::new(d.to_vec(), phase)),
        };
        let top = self.targets.last_mut().expect("a target");
        top.pix.stroke_path(p, &paint, &stroke, t, mask.as_deref());
    }

    /// Fills everything the clip lets show.
    pub fn draw_paint(&mut self, ink: &Ink) {
        let c = self.clip.rect;
        let Ok(mask) = self.mask_for(Some(c)) else { return };
        let (ox, oy) = self.origin();
        let t = self.dev();
        let mut paint = Self::paint(ink, false);
        paint.shader.transform(t);
        let Some(r) = ts::Rect::from_ltrb((c.l - ox) as f32, (c.t - oy) as f32, (c.r - ox) as f32, (c.b - oy) as f32) else { return };
        let top = self.targets.last_mut().expect("a target");
        top.pix.fill_rect(r, &paint, Transform::identity(), mask.as_deref());
    }

    /// Draws a picture over the whole pixels of `at`: copied when it has their size.
    pub fn draw_image_at(&mut self, img: &Img, at: IRect, alpha: f32, blend: BlendMode) {
        if at.is_empty() || img.w <= 0 || img.h <= 0 {
            return;
        }
        let same = img.w == at.width() && img.h == at.height();
        let plain = blend == BlendMode::SourceOver && alpha >= 1.0;
        let (ox, oy) = self.origin();
        if same && plain && self.clip.mask.is_none() {
            let (tw, th) = self.target_size();
            let vis = at.intersect(self.clip.rect).intersect(IRect { l: ox, t: oy, r: ox + tw, b: oy + th });
            if vis.is_empty() {
                return;
            }
            let top = self.targets.last_mut().expect("a target");
            let stride = tw as usize * 4;
            let data = top.pix.data_mut();
            let src: &[u8] = bytemuck::cast_slice(&img.px[..]);
            let n = vis.width() as usize * 4;
            for y in vis.t..vis.b {
                let d0 = (y - oy) as usize * stride + (vis.l - ox) as usize * 4;
                let s0 = ((y - at.t) as usize * img.w as usize + (vis.l - at.l) as usize) * 4;
                let (d, s) = (&mut data[d0..d0 + n], &src[s0..s0 + n]);
                if img.opaque {
                    d.copy_from_slice(s);
                } else {
                    for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                        let sv = u32::from_le_bytes([sp[0], sp[1], sp[2], sp[3]]);
                        let sa = sv >> 24;
                        if sa == 255 {
                            dp.copy_from_slice(sp);
                        } else if sa != 0 {
                            let dv = u32::from_le_bytes([dp[0], dp[1], dp[2], dp[3]]);
                            dp.copy_from_slice(&(sv + scale_word(dv, 255 - sa)).to_le_bytes());
                        }
                    }
                }
            }
            return;
        }
        let Ok(mask) = self.mask_for(Some(at)) else { return };
        let Some(src) = img.pixmap() else { return };
        let top = self.targets.last_mut().expect("a target");
        if same {
            let paint = ts::PixmapPaint { opacity: alpha.clamp(0.0, 1.0), blend_mode: blend, quality: ts::FilterQuality::Nearest };
            top.pix.draw_pixmap(at.l - ox, at.t - oy, src, &paint, Transform::identity(), mask.as_deref());
            return;
        }
        let place = Transform::from_row(at.width() as f32 / img.w as f32, 0.0, 0.0, at.height() as f32 / img.h as f32, (at.l - ox) as f32, (at.t - oy) as f32);
        let paint = ts::Paint {
            shader: ts::Pattern::new(src, ts::SpreadMode::Pad, ts::FilterQuality::Bilinear, alpha.clamp(0.0, 1.0), place),
            blend_mode: blend,
            anti_alias: false,
            ..ts::Paint::default()
        };
        let Some(r) = ts::Rect::from_ltrb((at.l - ox) as f32, (at.t - oy) as f32, (at.r - ox) as f32, (at.b - oy) as f32) else { return };
        top.pix.fill_rect(r, &paint, Transform::identity(), mask.as_deref());
    }

    /// Draws a picture with one unit of the current space for each of its pixels.
    pub fn draw_image(&mut self, img: &Img, alpha: f32, blend: BlendMode) {
        let Some(src) = img.pixmap() else { return };
        let Some(r) = ts::Rect::from_ltrb(0.0, 0.0, img.w as f32, img.h as f32) else { return };
        let path = PathBuilder::from_rect(r);
        let b = self.path_box(&path, 0.0);
        let Ok(mask) = self.mask_for(b) else { return };
        let t = self.dev();
        let paint = ts::Paint {
            shader: ts::Pattern::new(src, ts::SpreadMode::Pad, ts::FilterQuality::Bilinear, alpha.clamp(0.0, 1.0), Transform::identity()),
            blend_mode: blend,
            anti_alias: true,
            ..ts::Paint::default()
        };
        let top = self.targets.last_mut().expect("a target");
        top.pix.fill_path(&path, &paint, ts::FillRule::Winding, t, mask.as_deref());
    }

    /// Begins a layer over what the clip lets show, or over as much of that as `bounds` (in the current space)
    /// covers. What is drawn until the matching `restore` goes to the layer.
    pub fn save_layer(&mut self, bounds: Option<FRect>, layer: Layer) -> i32 {
        let before = self.saves.len() as i32 + 1;
        let mut r = self.clip.rect;
        if let Some(b) = bounds {
            match round_out(map_rect(&self.world, b), 1.0) {
                Some(d) => r = r.intersect(d),
                None => {}
            }
        }
        if r.is_empty() {
            r = IRect { l: r.l, t: r.t, r: r.l + 1, b: r.t + 1 };
        }
        self.saves.push(Save { world: self.world, clip: self.clip.clone(), layer: Some(layer) });
        let pix = ts::Pixmap::new(r.width() as u32, r.height() as u32).expect("a layer of at least one pixel");
        self.targets.push(Target { pix, ox: r.l, oy: r.t });
        self.clip = Clip { rect: r, open: EVERYWHERE, mask: None, trimmed: None };
        before
    }

    /// Puts a finished layer onto the target under it, inside the clip that held when the layer began.
    fn compose(&mut self, top: Target, layer: Layer, clip: &Clip) {
        let under = self.targets.last_mut().expect("a target under the layer");
        let (uw, uh) = (under.pix.width() as i32, under.pix.height() as i32);
        let (lw, lh) = (top.pix.width() as i32, top.pix.height() as i32);
        let area = IRect { l: top.ox, t: top.oy, r: top.ox + lw, b: top.oy + lh };
        let vis = area.intersect(clip.rect).intersect(IRect { l: under.ox, t: under.oy, r: under.ox + uw, b: under.oy + uh });
        if vis.is_empty() {
            return;
        }
        match layer {
            Layer::Over(alpha, blend) => {
                let whole = clip.rect.contains(area);
                let mask: Option<Rc<ts::Mask>> = if whole {
                    clip.mask.clone()
                } else {
                    let Some(mut m) = ts::Mask::new(uw as u32, uh as u32) else { return };
                    let nd = m.data_mut();
                    for y in (vis.t - under.oy)..(vis.b - under.oy) {
                        let row = y as usize * uw as usize;
                        let (a, z) = (row + (vis.l - under.ox) as usize, row + (vis.r - under.ox) as usize);
                        match &clip.mask {
                            Some(old) => nd[a..z].copy_from_slice(&old.data()[a..z]),
                            None => nd[a..z].fill(255),
                        }
                    }
                    Some(Rc::new(m))
                };
                let paint = ts::PixmapPaint { opacity: alpha.clamp(0.0, 1.0), blend_mode: blend, quality: ts::FilterQuality::Nearest };
                under.pix.draw_pixmap(top.ox - under.ox, top.oy - under.oy, top.pix.as_ref(), &paint, Transform::identity(), mask.as_deref());
            }
            Layer::Keep { luma } => {
                let src = top.pix.data();
                let cover = clip.mask.as_ref().map(|m| m.data());
                let dst = under.pix.data_mut();
                for y in vis.t..vis.b {
                    let s0 = ((y - top.oy) as usize * lw as usize + (vis.l - top.ox) as usize) * 4;
                    let d0 = (y - under.oy) as usize * uw as usize + (vis.l - under.ox) as usize;
                    for x in 0..vis.width() as usize {
                        let s = word_at(src, s0 + x * 4);
                        let mut keep = if luma { ((s & 255) * 54 + ((s >> 8) & 255) * 183 + ((s >> 16) & 255) * 19 + 128) >> 8 } else { s >> 24 };
                        if let Some(c) = cover {
                            keep = 255 - mul255(255 - keep.min(255), c[d0 + x] as u32);
                        }
                        if keep < 255 {
                            let d = word_at(dst, (d0 + x) * 4);
                            put_word(dst, (d0 + x) * 4, scale_word(d, keep));
                        }
                    }
                }
            }
        }
    }

    /// Draws glyphs of one face from the cache. `text` takes text space to the current space; a glyph is `size`
    /// text units to its em of `units`, and glyph `ids[i]` has its origin at `along[i]`, `rise` in text space.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyphs(&mut self, cache: &mut GlyphCache, face: u32, ids: &[u16], along: &[f32], rise: f32, text: Transform, size: (f32, f32), units: f32, color: Color, blend: BlendMode, outline: &mut dyn FnMut(u16, &mut PathBuilder) -> bool) {
        let run = self.world.pre_concat(text);
        let glyph = (size.0 / units, size.1 / units);
        let g = run.pre_concat(Transform::from_scale(glyph.0, glyph.1));
        let m = [g.sx, g.kx, g.ky, g.sy];
        if !m.iter().all(|v| v.is_finite()) || m[0] as f64 * m[3] as f64 == m[1] as f64 * m[2] as f64 {
            return;
        }
        // Past 256 pixels to the em a glyph is a shape like any other.
        let large = (run.sx * run.sx + run.ky * run.ky) * size.0 * size.0 > 65536.0 || (run.kx * run.kx + run.sy * run.sy) * size.1 * size.1 > 65536.0;
        if large || blend != BlendMode::SourceOver {
            let saved = self.world;
            let mut pb = PathBuilder::new();
            for (id, x) in ids.iter().zip(along) {
                pb.clear();
                if !outline(*id, &mut pb) {
                    continue;
                }
                let Some(path) = std::mem::take(&mut pb).finish() else { continue };
                self.world = saved.pre_concat(text).pre_translate(*x, rise).pre_scale(glyph.0, glyph.1);
                self.draw_path(&path, false, &Ink::solid(color, blend));
                pb = path.clear();
            }
            self.world = saved;
            return;
        }
        // Quarters of a pixel along the line, whole pixels across it.
        let flat = m[2] == 0.0;
        let upright = !flat && m[0] == 0.0;
        let (sub_x, sub_y) = (!upright, !flat);
        let (ox, oy) = self.origin();
        let (tw, th) = self.target_size();
        let vis = self.clip.rect.intersect(IRect { l: ox, t: oy, r: ox + tw, b: oy + th });
        if vis.is_empty() {
            return;
        }
        let c = color.skia().premultiply().to_color_u8();
        let ink = [c.red(), c.green(), c.blue(), c.alpha()];
        let mut ink4 = [0u8; 16];
        for q in ink4.chunks_exact_mut(4) {
            q.copy_from_slice(&ink);
        }
        let strike = cache.strike(face, m);
        let cover = self.clip.mask.clone();
        let top = self.targets.last_mut().expect("a target");
        let data = top.pix.data_mut();
        for (id, x) in ids.iter().zip(along) {
            let (ax, ay) = map(&run, *x, rise);
            let (ax, ay) = (ax + if sub_x { 0.125 } else { 0.5 }, ay + if sub_y { 0.125 } else { 0.5 });
            if !(ax.abs() < 1.0e7 && ay.abs() < 1.0e7) {
                continue;
            }
            let (gx, gy) = (ax.floor(), ay.floor());
            let qx = if sub_x { (((ax - gx) * 4.0) as u32).min(3) } else { 0 };
            let qy = if sub_y { (((ay - gy) * 4.0) as u32).min(3) } else { 0 };
            let key = (*id as u32) << 4 | qx | qy << 2;
            let mark = cache.mark(strike, key, m, outline);
            if mark.w == 0 {
                continue;
            }
            let at = IRect { l: gx as i32 + mark.left, t: gy as i32 + mark.top, r: gx as i32 + mark.left + mark.w, b: gy as i32 + mark.top + mark.h };
            let v = at.intersect(vis);
            if v.is_empty() {
                continue;
            }
            let cov = cache.coverage(strike, &mark);
            let stride = mark.stride as usize;
            // A glyph that shows whole is painted four pixels at a time; its rows are kept padded to that.
            let whole = v == at && cover.is_none() && ink[3] == 255;
            let n = v.width() as usize;
            for y in v.t..v.b {
                let c0 = (y - at.t) as usize * stride + (v.l - at.l) as usize;
                let p0 = (y - oy) as usize * tw as usize + (v.l - ox) as usize;
                if whole && (p0 + stride) * 4 <= data.len() {
                    let row = &mut data[p0 * 4..(p0 + stride) * 4];
                    for (d, a) in row.chunks_exact_mut(16).zip(cov[c0..c0 + stride].chunks_exact(4)) {
                        let a = [a[0], a[1], a[2], a[3]];
                        if a != [0; 4] {
                            if let Ok(d) = <&mut [u8; 16]>::try_from(d) {
                                over4(d, a, &ink4);
                            }
                        }
                    }
                    continue;
                }
                let row = &mut data[p0 * 4..(p0 + n) * 4];
                match &cover {
                    Some(m) => blend_clipped(row, &cov[c0..c0 + n], &m.data()[p0..p0 + n], ink),
                    None => blend_row(row, &cov[c0..c0 + n], ink),
                }
            }
        }
    }

    /// The pixels of the canvas as red, green, blue, alpha bytes, and its size.
    pub fn take(mut self) -> (Vec<u8>, u32, u32) {
        while !self.saves.is_empty() {
            self.restore();
        }
        let base = self.targets.swap_remove(0);
        let (w, h) = (base.pix.width(), base.pix.height());
        (base.pix.take(), w, h)
    }
}

/// A hasher for keys that are a few numbers: the tables here are asked for every glyph.
#[derive(Clone, Copy, Default)]
pub struct Quick(u64);

impl std::hash::Hasher for Quick {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

pub type QuickMap<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<Quick>>;

/// Where a glyph's coverage lies from the pixel its origin falls in, and where it is kept.
#[derive(Clone, Copy)]
pub struct Mark {
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    /// How far apart its rows are kept: `w` made up to a whole number of fours.
    stride: i32,
    from: usize,
}

struct Strike {
    marks: QuickMap<u32, Mark>,
    px: Vec<u8>,
}

/// Glyphs as they were drawn before: their coverage, by face, size and place within a pixel.
pub struct GlyphCache {
    by: QuickMap<(u32, [u32; 4]), usize>,
    strikes: Vec<Strike>,
    bytes: usize,
    ras: ab_glyph_rasterizer::Rasterizer,
    pb: PathBuilder,
}

const GLYPH_BYTES: usize = 24_000_000;

impl Default for GlyphCache {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphCache {
    pub fn new() -> GlyphCache {
        GlyphCache { by: QuickMap::default(), strikes: Vec::new(), bytes: 0, ras: ab_glyph_rasterizer::Rasterizer::new(16, 16), pb: PathBuilder::new() }
    }

    pub fn clear(&mut self) {
        self.by.clear();
        self.strikes.clear();
        self.bytes = 0;
    }

    fn strike(&mut self, face: u32, m: [f32; 4]) -> usize {
        if self.bytes > GLYPH_BYTES {
            self.clear();
        }
        let key = (face, [m[0].to_bits(), m[1].to_bits(), m[2].to_bits(), m[3].to_bits()]);
        if let Some(i) = self.by.get(&key) {
            return *i;
        }
        self.strikes.push(Strike { marks: QuickMap::default(), px: Vec::new() });
        self.by.insert(key, self.strikes.len() - 1);
        self.strikes.len() - 1
    }

    fn coverage(&self, strike: usize, mark: &Mark) -> &[u8] {
        &self.strikes[strike].px[mark.from..mark.from + mark.stride as usize * mark.h as usize]
    }

    fn mark(&mut self, strike: usize, key: u32, m: [f32; 4], outline: &mut dyn FnMut(u16, &mut PathBuilder) -> bool) -> Mark {
        if let Some(k) = self.strikes[strike].marks.get(&key) {
            return *k;
        }
        let empty = Mark { left: 0, top: 0, w: 0, h: 0, stride: 0, from: 0 };
        self.pb.clear();
        let made = outline((key >> 4) as u16, &mut self.pb);
        let path = if made { std::mem::take(&mut self.pb).finish() } else { None };
        let Some(path) = path else {
            self.strikes[strike].marks.insert(key, empty);
            return empty;
        };
        let (dx, dy) = ((key & 3) as f32 * 0.25, (key >> 2 & 3) as f32 * 0.25);
        // Font units have y up, pixels y down: `m` already turns them over.
        let to = Transform::from_row(m[0], m[2], m[1], m[3], dx, dy);
        let b = path.bounds();
        let d = map_rect(&to, FRect { l: b.left(), t: b.top(), r: b.right(), b: b.bottom() });
        let mark = match round_out(d, 0.0) {
            Some(r) if r.width() > 0 && r.height() > 0 && r.width() <= 4096 && r.height() <= 4096 => {
                let (w, h) = (r.width() as usize, r.height() as usize);
                self.ras.reset(w, h);
                let pt = |p: ts::Point| {
                    let (x, y) = map(&to, p.x, p.y);
                    ab_glyph_rasterizer::point(x - r.l as f32, y - r.t as f32)
                };
                let mut start = ab_glyph_rasterizer::point(0.0, 0.0);
                let mut cur = start;
                for seg in path.segments() {
                    match seg {
                        ts::PathSegment::MoveTo(p) => {
                            if cur != start {
                                self.ras.draw_line(cur, start);
                            }
                            start = pt(p);
                            cur = start;
                        }
                        ts::PathSegment::LineTo(p) => {
                            let n = pt(p);
                            self.ras.draw_line(cur, n);
                            cur = n;
                        }
                        ts::PathSegment::QuadTo(c, p) => {
                            let n = pt(p);
                            self.ras.draw_quad(cur, pt(c), n);
                            cur = n;
                        }
                        ts::PathSegment::CubicTo(c1, c2, p) => {
                            let n = pt(p);
                            self.ras.draw_cubic(cur, pt(c1), pt(c2), n);
                            cur = n;
                        }
                        ts::PathSegment::Close => {
                            if cur != start {
                                self.ras.draw_line(cur, start);
                            }
                            cur = start;
                        }
                    }
                }
                if cur != start {
                    self.ras.draw_line(cur, start);
                }
                let s = &mut self.strikes[strike];
                let from = s.px.len();
                let stride = (w + 3) & !3;
                s.px.resize(from + stride * h, 0);
                let out = &mut s.px[from..];
                self.ras.for_each_pixel_2d(|x, y, a| out[y as usize * stride + x as usize] = (a * 255.0 + 0.5) as u8);
                self.bytes += stride * h + 32;
                Mark { left: r.l, top: r.t, w: w as i32, h: h as i32, stride: stride as i32, from }
            }
            _ => empty,
        };
        self.pb = path.clear();
        self.strikes[strike].marks.insert(key, mark);
        mark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(data: &[u8], w: u32, x: u32, y: u32) -> u32 {
        word_at(data, ((y * w + x) * 4) as usize)
    }

    fn rect_path(l: f32, t: f32, r: f32, b: f32) -> Path {
        PathBuilder::from_rect(ts::Rect::from_ltrb(l, t, r, b).unwrap())
    }

    #[test]
    fn a_stroked_rule_is_the_rectangle_it_covers() {
        let mut pb = PathBuilder::new();
        pb.move_to(2.0, 5.0);
        pb.line_to(12.0, 5.0);
        pb.move_to(4.0, 1.0);
        pb.line_to(4.0, 9.0);
        let p = pb.finish().unwrap();
        assert_eq!(axis_lines(&p, 2.0, false, 9), Some(vec![FRect { l: 2.0, t: 4.0, r: 12.0, b: 6.0 }, FRect { l: 3.0, t: 1.0, r: 5.0, b: 9.0 }]));
        assert_eq!(axis_lines(&p, 2.0, true, 9).unwrap()[0], FRect { l: 1.0, t: 4.0, r: 13.0, b: 6.0 });
        assert_eq!(axis_lines(&p, 2.0, false, 1), None);
        let mut pb = PathBuilder::new();
        pb.move_to(2.0, 5.0);
        pb.line_to(12.0, 5.0);
        pb.line_to(12.0, 9.0);
        assert_eq!(axis_lines(&pb.finish().unwrap(), 2.0, false, 9), None);
        let mut pb = PathBuilder::new();
        pb.move_to(2.0, 5.0);
        pb.line_to(12.0, 6.0);
        assert_eq!(axis_lines(&pb.finish().unwrap(), 2.0, false, 9), None);

        // Drawn, a rule two pixels wide on whole pixels is exactly those pixels, and one between pixels shares them.
        let mut c = Canvas::over(16, 12, WHITE, Vec::new());
        let mut pb = PathBuilder::new();
        pb.move_to(2.0, 5.0);
        pb.line_to(12.0, 5.0);
        let line = Line { width: 2.0, cap: 0, join: 0, miter: 10.0, dash: None };
        c.stroke_path(&pb.finish().unwrap(), &line, &Ink::solid(BLACK, BlendMode::SourceOver));
        let (px, _, _) = c.take();
        let at = |x: usize, y: usize| px[(y * 16 + x) * 4];
        assert_eq!((at(1, 4), at(2, 4), at(11, 5), at(12, 5), at(5, 3), at(5, 6)), (255, 0, 0, 255, 255, 255));
        let mut c = Canvas::over(16, 12, WHITE, Vec::new());
        let mut pb = PathBuilder::new();
        pb.move_to(2.0, 5.5);
        pb.line_to(12.0, 5.5);
        let line = Line { width: 1.0, cap: 0, join: 0, miter: 10.0, dash: None };
        c.stroke_path(&pb.finish().unwrap(), &line, &Ink::solid(BLACK, BlendMode::SourceOver));
        let (px, _, _) = c.take();
        let at = |x: usize, y: usize| px[(y * 16 + x) * 4];
        assert_eq!((at(5, 4), at(5, 5), at(5, 6)), (255, 0, 255));
    }

    #[test]
    fn a_fill_stays_inside_a_whole_pixel_clip_and_a_save_undoes_it() {
        let mut c = Canvas::on(20, 20, WHITE);
        let n = c.save();
        c.clip_device(IRect { l: 5, t: 5, r: 10, b: 10 });
        c.draw_path(&rect_path(0.0, 0.0, 20.0, 20.0), false, &Ink::solid(BLACK, BlendMode::SourceOver));
        c.restore_to(n);
        c.draw_path(&rect_path(15.0, 15.0, 20.0, 20.0), false, &Ink::solid(Color { r: 1.0, g: 0.0, b: 0.0, a: 1.0 }, BlendMode::SourceOver));
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 4, 4), 0xffff_ffff);
        assert_eq!(px(&d, w, 5, 5), 0xff00_0000);
        assert_eq!(px(&d, w, 9, 9), 0xff00_0000);
        assert_eq!(px(&d, w, 10, 10), 0xffff_ffff);
        assert_eq!(px(&d, w, 16, 16), 0xff00_00ff);
    }

    #[test]
    fn a_path_clip_inside_a_path_clip_shows_only_where_both_do() {
        let mut c = Canvas::on(30, 30, WHITE);
        c.clip_path(&rect_path(2.5, 2.5, 20.5, 20.5), false);
        c.clip_path(&rect_path(10.0, 10.0, 28.0, 28.0), false);
        c.draw_paint(&Ink::solid(BLACK, BlendMode::SourceOver));
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 9, 15), 0xffff_ffff);
        assert_eq!(px(&d, w, 15, 15), 0xff00_0000);
        assert_eq!(px(&d, w, 19, 19), 0xff00_0000);
        assert_eq!(px(&d, w, 21, 15), 0xffff_ffff);
        let edge = px(&d, w, 20, 15) & 255;
        assert!(edge > 100 && edge < 160, "half a pixel of ink: {edge}");
    }

    #[test]
    fn a_layer_is_painted_as_one_with_its_opacity() {
        let mut c = Canvas::on(20, 20, WHITE);
        c.clip_device(IRect { l: 2, t: 2, r: 18, b: 18 });
        c.save_layer(None, Layer::Over(0.5, BlendMode::SourceOver));
        c.draw_path(&rect_path(0.0, 0.0, 12.0, 12.0), false, &Ink::solid(BLACK, BlendMode::SourceOver));
        c.draw_path(&rect_path(6.0, 6.0, 20.0, 20.0), false, &Ink::solid(BLACK, BlendMode::SourceOver));
        c.restore();
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 1, 1), 0xffff_ffff);
        for (x, y) in [(3, 3), (8, 8), (15, 15)] {
            let v = px(&d, w, x, y) & 255;
            assert!((127..=128).contains(&v), "one layer of half black at {x},{y}: {v}");
        }
        assert_eq!(px(&d, w, 18, 18), 0xffff_ffff);
    }

    #[test]
    fn a_keeping_layer_leaves_as_much_as_it_is_light_or_opaque() {
        for luma in [true, false] {
            let mut c = Canvas::on(20, 10, WHITE);
            c.save_layer(None, Layer::Over(1.0, BlendMode::SourceOver));
            c.draw_paint(&Ink::solid(BLACK, BlendMode::SourceOver));
            c.save_layer(None, Layer::Keep { luma });
            c.draw_path(&rect_path(0.0, 0.0, 10.0, 10.0), false, &Ink::solid(WHITE, BlendMode::SourceOver));
            c.draw_path(&rect_path(10.0, 0.0, 15.0, 10.0), false, &Ink::solid(BLACK, BlendMode::SourceOver));
            c.restore();
            c.restore();
            let (d, w, _) = c.take();
            assert_eq!(px(&d, w, 5, 5), 0xff00_0000, "white and opaque keeps the black under it");
            assert_eq!(px(&d, w, 12, 5), if luma { 0xffff_ffff } else { 0xff00_0000 }, "black is dark but opaque");
            assert_eq!(px(&d, w, 17, 5), 0xffff_ffff, "nothing drawn keeps nothing");
        }
    }

    #[test]
    fn a_picture_of_the_landing_size_is_copied_and_clipped() {
        let img = Img { id: 1, w: 4, h: 2, opaque: true, px: Rc::new((0..8u32).map(|i| 0xff00_0000 | i * 30).collect()) };
        let mut c = Canvas::on(10, 10, WHITE);
        c.clip_device(IRect { l: 0, t: 0, r: 5, b: 10 });
        c.draw_image_at(&img, IRect { l: 3, t: 4, r: 7, b: 6 }, 1.0, BlendMode::SourceOver);
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 3, 4), 0xff00_0000);
        assert_eq!(px(&d, w, 4, 5), 0xff00_0000 | 5 * 30);
        assert_eq!(px(&d, w, 5, 4), 0xffff_ffff);
        let soft = Img { id: 2, w: 1, h: 1, opaque: false, px: Rc::new(vec![0x8000_0000]) };
        let mut c = Canvas::on(3, 3, WHITE);
        c.draw_image_at(&soft, IRect { l: 1, t: 1, r: 2, b: 2 }, 1.0, BlendMode::SourceOver);
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 1, 1), 0xff7f_7f7f);
    }

    #[test]
    fn a_cached_glyph_lands_on_quarters_of_a_pixel_along_its_line() {
        let mut square = |_: u16, pb: &mut PathBuilder| {
            pb.move_to(0.0, 0.0);
            pb.line_to(500.0, 0.0);
            pb.line_to(500.0, 500.0);
            pb.line_to(0.0, 500.0);
            pb.close();
            true
        };
        let mut c = Canvas::on(40, 20, WHITE);
        // Text space with y up, ten pixels to the unit; glyph units a thousand to the unit.
        let text = Transform::from_row(10.0, 0.0, 0.0, -10.0, 0.0, 15.0);
        let mut cache = GlyphCache::new();
        c.draw_glyphs(&mut cache, 1, &[7, 7], &[1.0, 2.05], 0.0, text, (1.0, 1.0), 1000.0, BLACK, BlendMode::SourceOver, &mut square);
        let (d, w, _) = c.take();
        assert_eq!(px(&d, w, 9, 12), 0xffff_ffff);
        assert_eq!(px(&d, w, 10, 12), 0xff00_0000);
        assert_eq!(px(&d, w, 14, 10), 0xff00_0000);
        assert_eq!(px(&d, w, 15, 12), 0xffff_ffff);
        assert_eq!(px(&d, w, 12, 9), 0xffff_ffff);
        // The second one begins half a pixel in: a quarter of the pixel after rounding to quarters is still half.
        let left = px(&d, w, 20, 12) & 255;
        assert!((120..=135).contains(&left), "half a pixel of ink: {left}");
        assert_eq!(px(&d, w, 21, 12), 0xff00_0000);
    }

    #[test]
    fn a_path_of_four_sides_along_the_axes_is_a_rectangle() {
        let mut pb = PathBuilder::new();
        pb.move_to(1.0, 2.0);
        pb.line_to(5.0, 2.0);
        pb.line_to(5.0, 8.0);
        pb.line_to(1.0, 8.0);
        pb.close();
        assert_eq!(as_rect(&pb.finish().unwrap()), Some(FRect { l: 1.0, t: 2.0, r: 5.0, b: 8.0 }));
        let mut pb = PathBuilder::new();
        pb.move_to(1.0, 2.0);
        pb.line_to(5.0, 3.0);
        pb.line_to(5.0, 8.0);
        pb.line_to(1.0, 8.0);
        pb.close();
        assert_eq!(as_rect(&pb.finish().unwrap()), None);
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 0.0);
        pb.line_to(4.0, 0.0);
        pb.line_to(4.0, 4.0);
        assert_eq!(as_rect(&pb.finish().unwrap()), None);
        // Moves that draw nothing, before and after, as some writers leave them.
        let mut pb = PathBuilder::new();
        pb.move_to(9.0, 9.0);
        pb.move_to(1.0, 2.0);
        pb.line_to(5.0, 2.0);
        pb.line_to(5.0, 8.0);
        pb.line_to(1.0, 8.0);
        pb.close();
        pb.move_to(9.0, 9.0);
        assert_eq!(as_rect(&pb.finish().unwrap()), Some(FRect { l: 1.0, t: 2.0, r: 5.0, b: 8.0 }));
        let mut pb = PathBuilder::new();
        pb.move_to(1.0, 2.0);
        pb.line_to(5.0, 2.0);
        pb.line_to(5.0, 8.0);
        pb.line_to(1.0, 8.0);
        pb.close();
        pb.move_to(9.0, 9.0);
        pb.line_to(10.0, 10.0);
        assert_eq!(as_rect(&pb.finish().unwrap()), None);
    }
}
