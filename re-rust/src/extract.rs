//! A page as the events the reader's Markdown writer takes.
use crate::doc::{Pdf, R};
use crate::render::{page_text, render_region, Cache};
use crate::text::{is_hyphen, join, Ch, Rect, Style, NO_RECT};

pub const EV_PAGE_START: u8 = 0;
pub const EV_LINE: u8 = 1;
pub const EV_BLOCK_END: u8 = 2;
pub const EV_IMAGE: u8 = 3;
pub const EV_PAGE_END: u8 = 4;

fn area(r: Rect) -> f32 {
    if r.x1 > r.x0 && r.y1 > r.y0 {
        (r.x1 - r.x0) * (r.y1 - r.y0)
    } else {
        0.0
    }
}

fn overlap(a: Rect, b: Rect) -> f32 {
    area(Rect { x0: a.x0.max(b.x0), y0: a.y0.max(b.y0), x1: a.x1.min(b.x1), y1: a.y1.min(b.y1) })
}

fn tint(c: u8, black: u32, white: u32, shift: u32) -> u8 {
    let lo = (black >> shift) & 255;
    let hi = (white >> shift) & 255;
    ((lo * (255 - c as u32) + hi * c as u32) / 255) as u8
}

/// A PNG of pixels given as red, green, blue, alpha bytes, every pixel opaque.
pub fn png_bytes(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().ok()?;
    wr.write_image_data(&rgb).ok()?;
    wr.finish().ok()?;
    Some(out)
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// The page as the events the reader's Markdown writer takes: a body size, lines of styled characters, block ends and
/// pictures of whatever is a drawing and not a frame around text. Each event is a kind byte and then: for the page
/// start a float; for a line a count and that many 16-byte characters (code point, bold, italic, mono, pad, size,
/// baseline y); for an image a length and its file name. Pictures go to `dir` as `img<N>.png`, numbered after
/// `images`; returns how many were written.
#[allow(clippy::too_many_arguments)]
pub fn extract_page<'a>(p: &'a Pdf, cache: &mut Cache<'a>, n: usize, scale: f32, black: u32, white: u32, dir: &str, images: u32, out: &mut Vec<u8>) -> R<u32> {
    let t = page_text(p, cache, n)?;
    let blocks = t.blocks();
    out.push(EV_PAGE_START);
    push_u32(out, t.body_size().to_bits());
    let footer = t.h - t.h * 0.05;
    let mut pending = NO_RECT;
    let mut made: u32 = 0;
    let mut bi = 0;
    loop {
        let last = bi >= blocks.len();
        let flush = last || !blocks[bi].art;
        if !last && blocks[bi].rect.y0 >= footer {
            bi += 1;
            continue;
        }
        if flush && pending.x1 > pending.x0 {
            let r = Rect { x0: pending.x0.max(0.0), y0: pending.y0.max(0.0), x1: pending.x1.min(t.w), y1: pending.y1.min(t.h) };
            pending = NO_RECT;
            let w = r.x1 - r.x0;
            let h = r.y1 - r.y0;
            let covered: f32 = blocks.iter().filter(|b| !b.art).map(|b| overlap(b.rect, r)).sum();
            let whole = w > 0.95 * t.w && h > 0.95 * t.h;
            if w >= 30.0 && h >= 30.0 && !whole && covered / area(r) <= 0.25 {
                let z = if scale > 0.0 { scale } else { 4.0 };
                if let Ok(shot) = render_region(p, cache, n, z as f64, (r.x0 * z) as i32, (r.y0 * z) as i32, (w * z + 0.5) as i32, (h * z + 0.5) as i32) {
                    let mut px = shot.rgba();
                    for q in px.chunks_exact_mut(4) {
                        q[0] = tint(q[0], black, white, 16);
                        q[1] = tint(q[1], black, white, 8);
                        q[2] = tint(q[2], black, white, 0);
                    }
                    let name = format!("img{}.png", images + made + 1);
                    if let Some(png) = png_bytes(&px, shot.w, shot.h) {
                        if std::fs::write(format!("{dir}/{name}"), png).is_ok() {
                            made += 1;
                            out.push(EV_IMAGE);
                            push_u32(out, name.len() as u32);
                            out.extend_from_slice(name.as_bytes());
                        }
                    }
                }
            }
        }
        if last {
            break;
        }
        let b = blocks[bi];
        bi += 1;
        if b.art {
            pending = join(pending, b.rect);
            continue;
        }
        let mut line: Vec<Ch> = Vec::new();
        let end = (b.first + b.count) as usize;
        for li in b.first as usize..end {
            line.extend_from_slice(&t.lines[li].chars);
            // A word broken over two lines comes out whole.
            if li + 1 < end && line.len() > 1 && is_hyphen(line[line.len() - 1].u) {
                if let Some(next) = t.lines[li + 1].chars.first() {
                    if (97..=122).contains(&next.u) {
                        line.pop();
                        continue;
                    }
                }
            }
            out.push(EV_LINE);
            push_u32(out, line.len() as u32);
            for c in &line {
                let s = t.styles.get(c.font as usize).copied().unwrap_or(Style { bold: false, italic: false, mono: false });
                push_u32(out, c.u);
                out.push(s.bold as u8);
                out.push(s.italic as u8);
                out.push(s.mono as u8);
                out.push(0);
                push_u32(out, c.size.to_bits());
                push_u32(out, c.y0.to_bits());
            }
            line.clear();
        }
        out.push(EV_BLOCK_END);
    }
    out.push(EV_PAGE_END);
    Ok(made)
}
