//! Shadings along a line or between two circles, and the functions that colour them.
use crate::doc::{Kind, Object, Pdf, R};
use crate::image::{at_or, colorspace, cs_simple};
use crate::raster::{Color, Transform, BLACK};
use crate::render::cs_color;
use tiny_skia as ts;

pub struct Shade {
    pub radial: bool,
    /// The two ends of a line; or a circle (centre, radius) and the circle the shading starts from.
    pub geo: [f32; 6],
    pub colors: Vec<Color>,
    /// Whether the colours at the ends go on past them; else nothing is painted there.
    pub extend: bool,
    pub m: [f64; 6],
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// A PDF function of one input: types 0 (sampled), 2 (exponential) and 3 (stitching); empty for anything else.
pub fn eval_fn(p: &Pdf, f: &Object, x: f64, depth: u64) -> R<Vec<f64>> {
    if depth > 6 {
        return Ok(Vec::new());
    }
    if p.kind(f) == Kind::Array {
        let mut out = Vec::new();
        for it in p.items(f) {
            let Some(g) = p.resolve(it) else { return Ok(Vec::new()) };
            let v = eval_fn(p, g, x, depth + 1)?;
            if v.is_empty() {
                return Ok(Vec::new());
            }
            out.push(v[0]);
        }
        return Ok(out);
    }
    let dom = match p.get(f, "Domain") {
        Some(d) => p.nums(d),
        None => vec![0.0, 1.0],
    };
    let lo = if dom.len() > 1 { dom[0] } else { 0.0 };
    let hi = if dom.len() > 1 { dom[1] } else { 1.0 };
    let t = x.max(lo).min(hi);
    let kind = p.num_of(f, "FunctionType", -1.0);
    if kind == 2.0 {
        let c0 = match p.get(f, "C0") {
            Some(v) => p.nums(v),
            None => vec![0.0],
        };
        let c1 = match p.get(f, "C1") {
            Some(v) => p.nums(v),
            None => vec![1.0],
        };
        let n = p.num_of(f, "N", 1.0);
        let k = if n == 1.0 { t } else { t.powf(n) };
        return Ok(c0.iter().zip(&c1).map(|(a, b)| lerp(*a, *b, k)).collect());
    }
    if kind == 3.0 {
        let Some(fs) = p.get(f, "Functions") else { return Ok(Vec::new()) };
        let funcs = p.items(fs);
        let bounds = p.get(f, "Bounds").map(|v| p.nums(v)).unwrap_or_default();
        let enc = p.get(f, "Encode").map(|v| p.nums(v)).unwrap_or_default();
        if funcs.is_empty() {
            return Ok(Vec::new());
        }
        let mut k = 0;
        while k < bounds.len() && k + 1 < funcs.len() && t >= bounds[k] {
            k += 1;
        }
        let a = if k == 0 { lo } else { bounds[k - 1] };
        let b = if k < bounds.len() { bounds[k] } else { hi };
        let e0 = if k * 2 + 1 < enc.len() { enc[k * 2] } else { 0.0 };
        let e1 = if k * 2 + 1 < enc.len() { enc[k * 2 + 1] } else { 1.0 };
        let u = if b == a { e0 } else { lerp(e0, e1, (t - a) / (b - a)) };
        let Some(g) = p.resolve(&funcs[k]) else { return Ok(Vec::new()) };
        return eval_fn(p, g, u, depth + 1);
    }
    if kind == 0.0 {
        let size = p.get(f, "Size").map(|v| p.nums(v)).unwrap_or_default();
        let range = p.get(f, "Range").map(|v| p.nums(v)).unwrap_or_default();
        let bps = p.num_of(f, "BitsPerSample", 8.0) as u64;
        if size.len() != 1 || range.len() < 2 || !(bps == 8 || bps == 16) {
            return Ok(Vec::new());
        }
        let n = size[0] as u64;
        let m = (range.len() / 2) as u64;
        if n == 0 {
            return Ok(Vec::new());
        }
        let data = p.stream(f)?;
        let pos = if hi == lo { 0.0 } else { (t - lo) / (hi - lo) * (n - 1) as f64 };
        let i0 = (pos as u64).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        let fr = pos - i0 as f64;
        let top = if bps == 8 { 255.0 } else { 65535.0 };
        let sample = |i: u64, c: u64| -> f64 {
            if bps == 8 {
                at_or(&data, i * m + c) as f64
            } else {
                (at_or(&data, (i * m + c) * 2) * 256 + at_or(&data, (i * m + c) * 2 + 1)) as f64
            }
        };
        let mut out = Vec::new();
        for c in 0..m {
            out.push(lerp(range[c as usize * 2], range[c as usize * 2 + 1], lerp(sample(i0, c), sample(i1, c), fr) / top));
        }
        return Ok(out);
    }
    Ok(Vec::new())
}

pub fn load_shade(p: &Pdf, res: Option<&Object>, sh: &Object) -> R<Option<Shade>> {
    let kind = p.num_of(sh, "ShadingType", 0.0);
    if !(kind == 2.0 || kind == 3.0) {
        return Ok(None);
    }
    let Some(co) = p.get(sh, "Coords") else { return Ok(None) };
    let c = p.nums(co);
    if c.len() != (if kind == 2.0 { 4 } else { 6 }) {
        return Ok(None);
    }
    let cs = match p.get(sh, "ColorSpace") {
        Some(v) => colorspace(p, res, v, 0)?,
        None => cs_simple(0),
    };
    let dom = match p.get(sh, "Domain") {
        Some(d) => p.nums(d),
        None => vec![0.0, 1.0],
    };
    let Some(f) = p.get(sh, "Function") else { return Ok(None) };
    let mut colors = Vec::new();
    let steps = 32u64;
    for i in 0..=steps {
        let u = i as f64 / steps as f64;
        let t = if dom.len() > 1 { lerp(dom[0], dom[1], u) } else { u };
        let v = eval_fn(p, f, t, 0)?;
        if v.is_empty() {
            return Ok(None);
        }
        colors.push(cs_color(&cs, &v, BLACK));
    }
    let extend = match p.get(sh, "Extend") {
        Some(e) => {
            let items = p.items(e);
            let mut both = items.len() == 2;
            for it in items {
                if let Some(b) = p.resolve(it) {
                    if p.kind(b) != Kind::Bool(true) {
                        both = false;
                    }
                }
            }
            both
        }
        None => false,
    };
    let f32s = |i: usize| c[i] as f32;
    let geo = if kind == 2.0 { [f32s(0), f32s(1), f32s(2), f32s(3), 0.0, 0.0] } else { [f32s(3), f32s(4), f32s(5), f32s(0), f32s(1), f32s(2)] };
    Ok(Some(Shade { radial: kind == 3.0, geo, colors, extend, m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] }))
}

impl Shade {
    /// The shader that paints it; `local` takes the shading's space to the space it is drawn in. Nothing when it
    /// cannot be drawn.
    pub fn shader(&self, local: Transform) -> Option<ts::Shader<'static>> {
        let n = self.colors.len();
        if n == 0 || !self.geo.iter().all(|v| v.is_finite()) {
            return None;
        }
        let g = self.geo;
        // The start and end of the shading: for circles, centre and radius.
        let (a, ra, b, rb) = if self.radial { ((g[3], g[4]), g[5], (g[0], g[1]), g[2]) } else { ((g[0], g[1]), 0.0, (g[2], g[3]), 0.0) };
        if ra < 0.0 || rb < 0.0 {
            return None;
        }
        // Past its ends a shading that does not extend paints nothing: it is drawn as a longer one with clear ends.
        let (before, after) = if self.extend {
            (0.0, 0.0)
        } else if self.radial {
            let d = rb - ra;
            (if d > 0.0 { (ra / d).min(1.0) } else { 1.0 }, if d < 0.0 { (rb / -d).min(1.0) } else { 1.0 })
        } else {
            (1.0, 1.0)
        };
        let span = 1.0 + before + after;
        let (lo, hi) = (before / span, (1.0 + before) / span);
        let at = |t: f32| ((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), ra + (rb - ra) * t);
        let (p0, r0) = at(-before);
        let (p1, r1) = at(1.0 + after);
        let skia = |c: Color, alpha: f32| ts::Color::from_rgba(c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0), alpha.clamp(0.0, 1.0)).unwrap_or(ts::Color::TRANSPARENT);
        let mut stops = Vec::with_capacity(n + 4);
        if before > 0.0 {
            stops.push(ts::GradientStop::new(0.0, skia(self.colors[0], 0.0)));
            stops.push(ts::GradientStop::new(lo, skia(self.colors[0], 0.0)));
        }
        for (i, c) in self.colors.iter().enumerate() {
            let t = if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 };
            stops.push(ts::GradientStop::new(lo + (hi - lo) * t, skia(*c, c.a)));
        }
        if after > 0.0 {
            stops.push(ts::GradientStop::new(hi, skia(self.colors[n - 1], 0.0)));
            stops.push(ts::GradientStop::new(1.0, skia(self.colors[n - 1], 0.0)));
        }
        let (p0, p1) = (ts::Point::from_xy(p0.0, p0.1), ts::Point::from_xy(p1.0, p1.1));
        if self.radial {
            ts::RadialGradient::new(p0, r0.max(0.0), p1, r1.max(0.0), stops, ts::SpreadMode::Pad, local)
        } else {
            ts::LinearGradient::new(p0, p1, stops, ts::SpreadMode::Pad, local)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{BlendMode, Canvas, Ink, WHITE};

    fn shade(radial: bool, geo: [f32; 6], extend: bool) -> Shade {
        let colors = (0..=32).map(|i| Color { r: i as f32 / 32.0, g: 0.0, b: 0.0, a: 1.0 }).collect();
        Shade { radial, geo, colors, extend, m: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] }
    }

    fn draw(s: &Shade) -> Vec<u8> {
        let mut c = Canvas::on(40, 8, WHITE);
        let sh = s.shader(Transform::identity()).unwrap();
        c.draw_paint(&Ink { color: BLACK, shader: Some(&sh), blend: BlendMode::SourceOver });
        c.take().0
    }

    fn px(d: &[u8], x: usize) -> (u8, u8, u8) {
        let i = (4 * 40 + x) * 4;
        (d[i], d[i + 1], d[i + 2])
    }

    #[test]
    fn a_line_of_colours_ends_at_its_ends_unless_it_extends() {
        let d = draw(&shade(false, [10.0, 0.0, 30.0, 0.0, 0.0, 0.0], false));
        assert_eq!(px(&d, 5), (255, 255, 255));
        assert_eq!(px(&d, 34), (255, 255, 255));
        let (r, g, b) = px(&d, 20);
        assert!((120..=136).contains(&r) && g == 0 && b == 0, "half way is half red: {r} {g} {b}");
        assert!(px(&d, 11).0 < 20 && px(&d, 28).0 > 230);
        let d = draw(&shade(false, [10.0, 0.0, 30.0, 0.0, 0.0, 0.0], true));
        assert_eq!(px(&d, 5), (0, 0, 0));
        assert_eq!(px(&d, 34), (255, 0, 0));
    }

    #[test]
    fn circles_shade_from_the_inner_to_the_outer_and_stop_there() {
        let d = draw(&shade(true, [20.0, 4.0, 10.0, 20.0, 4.0, 0.0], false));
        assert!(px(&d, 20).0 < 30, "black at the centre");
        let (r, g, _) = px(&d, 26);
        assert!((130..=180).contains(&r) && g == 0, "red grows outwards: {r}");
        assert_eq!(px(&d, 35), (255, 255, 255));
        let d = draw(&shade(true, [20.0, 4.0, 10.0, 20.0, 4.0, 0.0], true));
        assert_eq!(px(&d, 35), (255, 0, 0));
    }
}
