//! Generic and refinement region decoding, and T.6 (MMR) coding, for JBIG2.

use super::coding::*;

/// A generic template as a sliding context: each step keeps the `keep` bits, shifts left, and adds the pixel just decoded, the pixel `d1` ahead one row up at bit `b1`, and the pixel `d2` ahead two rows up at bit `b2`.
pub(super) struct JbTemplate {
    pub keep: u32,
    pub b1: u32,
    pub d1: u32,
    pub b2: u32,
    pub d2: u32,
    pub rows: u64,
    pub typical: u64,
    pub near: [i64; 8],
    pub bits: [u32; 4],
    pub count: u64,
}

pub(super) const JB_TEMPLATES: [JbTemplate; 4] = [
    JbTemplate {
        keep: 0x7BF7,
        b1: 4,
        d1: 3,
        b2: 11,
        d2: 2,
        rows: 2,
        typical: 0x9B25,
        near: [3, -1, -3, -1, 2, -2, -2, -2],
        bits: [4, 10, 11, 15],
        count: 4,
    },
    JbTemplate {
        keep: 0x0EFB,
        b1: 3,
        d1: 3,
        b2: 9,
        d2: 2,
        rows: 2,
        typical: 0x0795,
        near: [3, -1, 0, 0, 0, 0, 0, 0],
        bits: [3, 0, 0, 0],
        count: 1,
    },
    JbTemplate {
        keep: 0x01BD,
        b1: 2,
        d1: 2,
        b2: 7,
        d2: 1,
        rows: 2,
        typical: 0x00E5,
        near: [2, -1, 0, 0, 0, 0, 0, 0],
        bits: [2, 0, 0, 0],
        count: 1,
    },
    JbTemplate {
        keep: 0x01F7,
        b1: 4,
        d1: 2,
        b2: 0,
        d2: 0,
        rows: 1,
        typical: 0x0195,
        near: [2, -1, 0, 0, 0, 0, 0, 0],
        bits: [4, 0, 0, 0],
        count: 1,
    },
];

pub(super) fn jb_at_pixels(d: &[u8], at: u64, n: u64) -> Result<[i64; 8], JbError> {
    let mut out = [0i64; 8];
    if at + n * 2 > d.len() as u64 {
        return Err(JbError);
    }
    for i in 0..n * 2 {
        out[i as usize] = d[(at + i) as usize] as i8 as i64;
    }
    Ok(out)
}

fn jb_at_ok(at: [i64; 8], n: u64) -> bool {
    for i in 0..n as usize {
        if at[i * 2 + 1] > 0 || at[i * 2 + 1] == 0 && at[i * 2] >= 0 {
            return false;
        }
    }
    true
}

/// Decodes into a fresh (all white) bitmap.
pub(super) fn jb_generic(
    m: &mut JbMq,
    d: &[u8],
    cx: &mut [u8],
    b: &mut JbBitmap,
    template: u64,
    at: [i64; 8],
    typical: bool,
    skip: Option<&JbBitmap>,
) -> Result<(), JbError> {
    let t = &JB_TEMPLATES[template as usize];
    if !jb_at_ok(at, t.count) {
        return Err(JbError);
    }
    let mut plain = skip.is_none();
    for i in 0..(t.count * 2) as usize {
        if at[i] != t.near[i] {
            plain = false;
        }
    }
    let mut same = false;
    for y in 0..b.h {
        if typical {
            if jb_mq_bit(m, d, cx, t.typical) == 1 {
                same = !same;
            }
            if same {
                if y > 0 {
                    let stride = b.stride as usize;
                    let row = y as usize * stride;
                    b.px.copy_within(row - stride..row, row);
                }
                continue;
            }
        }
        if plain {
            jb_generic_row(m, d, cx, b, t, y);
        } else {
            jb_generic_slow(m, d, cx, b, t, y, at, skip);
        }
    }
    Ok(())
}

fn jb_generic_row(
    state: &mut JbMq,
    d: &[u8],
    cx: &mut [u8],
    b: &mut JbBitmap,
    t: &JbTemplate,
    y: u64,
) {
    if b.w == 0 {
        return;
    }
    let mut m = *state;
    let stride = b.stride as usize;
    let row = y as usize * stride;
    let up1 = y >= 1;
    let up2 = y >= 2 && t.rows == 2;
    let mut w1: u64 = if up1 { b.px[row - stride] as u64 } else { 0 };
    let mut w2: u64 = if up2 {
        b.px[row - stride * 2] as u64
    } else {
        0
    };
    let mut ctx: u32 = ((w1 >> (31 - t.d1)) as u32) << t.b1 | ((w2 >> (31 - t.d2)) as u32) << t.b2;
    let r1 = 63 - t.b1;
    let r2 = 63 - t.b2;
    let m1 = 1u32 << t.b1;
    let m2 = 1u32 << t.b2;
    for c in 0..stride {
        let more = c + 1 < stride;
        w1 = w1 << 32
            | (if up1 && more {
                b.px[row - stride + c + 1] as u64
            } else {
                0
            });
        w2 = w2 << 32
            | (if up2 && more {
                b.px[row - stride * 2 + c + 1] as u64
            } else {
                0
            });
        let mut in1 = w1 << (1 + t.d1);
        let mut in2 = w2 << (1 + t.d2);
        let n = 32u64.min(b.w - c as u64 * 32);
        let mut out: u32 = 0;
        for _ in 0..n {
            let bit = jb_mq_bit(&mut m, d, cx, ctx as u64);
            out = out << 1 | bit;
            ctx = (ctx & t.keep) << 1 | bit | (in1 >> r1) as u32 & m1 | (in2 >> r2) as u32 & m2;
            in1 <<= 1;
            in2 <<= 1;
        }
        b.px[row + c] = out << (32 - n) as u32;
        if n < 32 {
            break;
        }
    }
    *state = m;
}

fn jb_generic_slow(
    m: &mut JbMq,
    d: &[u8],
    cx: &mut [u8],
    b: &mut JbBitmap,
    t: &JbTemplate,
    y: u64,
    at: [i64; 8],
    skip: Option<&JbBitmap>,
) {
    let row = y as i64;
    let mut ctx: u32 = 0;
    for i in 0..=t.d1 as i64 {
        ctx |= jb_pixel(b, i, row - 1) << (t.b1 + t.d1 - i as u32);
    }
    if t.rows == 2 {
        for i in 0..=t.d2 as i64 {
            ctx |= jb_pixel(b, i, row - 2) << (t.b2 + t.d2 - i as u32);
        }
    }
    let mut fixed: u32 = 0xFFFF;
    for i in 0..t.count as usize {
        fixed ^= 1u32 << t.bits[i];
    }
    for x in 0..b.w {
        let col = x as i64;
        let skipped = skip.map_or(false, |s| jb_pixel(s, col, row) == 1);
        let mut bit: u32 = 0;
        if !skipped {
            let mut used = ctx & fixed;
            for i in 0..t.count as usize {
                used |= jb_pixel(b, col + at[i * 2], row + at[i * 2 + 1]) << t.bits[i];
            }
            bit = jb_mq_bit(m, d, cx, used as u64);
            if bit == 1 {
                let w = (y * b.stride + x / 32) as usize;
                b.px[w] |= 0x8000_0000u32 >> (x & 31) as u32;
            }
        }
        ctx = (ctx & t.keep) << 1 | bit | jb_pixel(b, col + 1 + t.d1 as i64, row - 1) << t.b1;
        if t.rows == 2 {
            ctx |= jb_pixel(b, col + 1 + t.d2 as i64, row - 2) << t.b2;
        }
    }
}

/// Decodes into a fresh bitmap, refining `r` placed at (dx, dy).
pub(super) fn jb_refine(
    m: &mut JbMq,
    d: &[u8],
    cx: &mut [u8],
    b: &mut JbBitmap,
    r: &JbBitmap,
    dx: i64,
    dy: i64,
    small: bool,
    at: [i64; 8],
    typical: bool,
) -> Result<(), JbError> {
    if !small && !jb_at_ok(at, 1) {
        return Err(JbError);
    }
    let custom = !small && (at[0] != -1 || at[1] != -1 || at[2] != -1 || at[3] != -1);
    let mut same = false;
    let gr = cx;
    for row in 0..b.h {
        let y = row as i64;
        let ry = y - dy;
        if typical && jb_mq_bit(m, d, gr, if small { 0x40 } else { 0x100 }) == 1 {
            same = !same;
        }
        let mut rx = -dx;
        let mut ctx = if small {
            jb_pixel(b, 0, y - 1) << 2
                | jb_pixel(b, 1, y - 1) << 1
                | jb_pixel(r, rx, ry + 1) << 5
                | jb_pixel(r, rx + 1, ry + 1) << 4
                | jb_pixel(r, rx - 1, ry) << 8
                | jb_pixel(r, rx, ry) << 7
                | jb_pixel(r, rx + 1, ry) << 6
                | jb_pixel(r, rx, ry - 1) << 9
        } else {
            jb_pixel(b, 0, y - 1) << 2
                | jb_pixel(b, 1, y - 1) << 1
                | jb_pixel(r, rx - 1, ry + 1) << 6
                | jb_pixel(r, rx, ry + 1) << 5
                | jb_pixel(r, rx + 1, ry + 1) << 4
                | jb_pixel(r, rx - 1, ry) << 9
                | jb_pixel(r, rx, ry) << 8
                | jb_pixel(r, rx + 1, ry) << 7
                | jb_pixel(r, rx - 1, ry - 1) << 12
                | jb_pixel(r, rx, ry - 1) << 11
                | jb_pixel(r, rx + 1, ry - 1) << 10
        };
        for col in 0..b.w {
            let x = col as i64;
            rx = x - dx;
            let used = if custom {
                ctx & 0x0FF7
                    | jb_pixel(b, x + at[0], y + at[1]) << 3
                    | jb_pixel(r, rx + at[2], ry + at[3]) << 12
            } else {
                ctx
            };
            let mut flat: u32 = 2;
            if same {
                let mut sum: u32 = 0;
                for j in -1..2i64 {
                    for i in -1..2i64 {
                        sum += jb_pixel(r, rx + i, ry + j);
                    }
                }
                if sum == 0 {
                    flat = 0;
                } else if sum == 9 {
                    flat = 1;
                }
            }
            let bit = if flat < 2 {
                flat
            } else {
                jb_mq_bit(m, d, gr, used as u64)
            };
            if bit == 1 {
                let w = (row * b.stride + col / 32) as usize;
                b.px[w] |= 0x8000_0000u32 >> (col & 31) as u32;
            }
            ctx = if small {
                (ctx & 0x0D6) << 1
                    | bit
                    | jb_pixel(b, x + 2, y - 1) << 1
                    | jb_pixel(r, rx + 2, ry + 1) << 4
                    | jb_pixel(r, rx + 2, ry) << 6
                    | jb_pixel(r, rx + 1, ry - 1) << 9
            } else {
                (ctx & 0x0DB6) << 1
                    | bit
                    | jb_pixel(b, x + 2, y - 1) << 1
                    | jb_pixel(r, rx + 2, ry + 1) << 4
                    | jb_pixel(r, rx + 2, ry) << 7
                    | jb_pixel(r, rx + 2, ry - 1) << 10
            };
        }
    }
    Ok(())
}

// Run lengths 0..63, then 64..2560 in steps of 64, each as code length << 8 | code.
const JB_WHITE: [u32; 104] = [
    0x835, 0x607, 0x407, 0x408, 0x40b, 0x40c, 0x40e, 0x40f, 0x513, 0x514, 0x507, 0x508, 0x608,
    0x603, 0x634, 0x635, 0x62a, 0x62b, 0x727, 0x70c, 0x708, 0x717, 0x703, 0x704, 0x728, 0x72b,
    0x713, 0x724, 0x718, 0x802, 0x803, 0x81a, 0x81b, 0x812, 0x813, 0x814, 0x815, 0x816, 0x817,
    0x828, 0x829, 0x82a, 0x82b, 0x82c, 0x82d, 0x804, 0x805, 0x80a, 0x80b, 0x852, 0x853, 0x854,
    0x855, 0x824, 0x825, 0x858, 0x859, 0x85a, 0x85b, 0x84a, 0x84b, 0x832, 0x833, 0x834, 0x51b,
    0x512, 0x617, 0x737, 0x836, 0x837, 0x864, 0x865, 0x868, 0x867, 0x9cc, 0x9cd, 0x9d2, 0x9d3,
    0x9d4, 0x9d5, 0x9d6, 0x9d7, 0x9d8, 0x9d9, 0x9da, 0x9db, 0x998, 0x999, 0x99a, 0x618, 0x99b,
    0xb08, 0xb0c, 0xb0d, 0xc12, 0xc13, 0xc14, 0xc15, 0xc16, 0xc17, 0xc1c, 0xc1d, 0xc1e, 0xc1f,
];
const JB_BLACK: [u32; 104] = [
    0xa37, 0x302, 0x203, 0x202, 0x303, 0x403, 0x402, 0x503, 0x605, 0x604, 0x704, 0x705, 0x707,
    0x804, 0x807, 0x918, 0xa17, 0xa18, 0xa08, 0xb67, 0xb68, 0xb6c, 0xb37, 0xb28, 0xb17, 0xb18,
    0xcca, 0xccb, 0xccc, 0xccd, 0xc68, 0xc69, 0xc6a, 0xc6b, 0xcd2, 0xcd3, 0xcd4, 0xcd5, 0xcd6,
    0xcd7, 0xc6c, 0xc6d, 0xcda, 0xcdb, 0xc54, 0xc55, 0xc56, 0xc57, 0xc64, 0xc65, 0xc52, 0xc53,
    0xc24, 0xc37, 0xc38, 0xc27, 0xc28, 0xc58, 0xc59, 0xc2b, 0xc2c, 0xc5a, 0xc66, 0xc67, 0xa0f,
    0xcc8, 0xcc9, 0xc5b, 0xc33, 0xc34, 0xc35, 0xd6c, 0xd6d, 0xd4a, 0xd4b, 0xd4c, 0xd4d, 0xd72,
    0xd73, 0xd74, 0xd75, 0xd76, 0xd77, 0xd52, 0xd53, 0xd54, 0xd55, 0xd5a, 0xd5b, 0xd64, 0xd65,
    0xb08, 0xb0c, 0xb0d, 0xc12, 0xc13, 0xc14, 0xc15, 0xc16, 0xc17, 0xc1c, 0xc1d, 0xc1e, 0xc1f,
];

/// Two 8192-entry tables (white, then black) from the next 13 bits to code length << 8 | run index.
fn jb_run_table() -> Vec<u32> {
    let mut out = vec![0u32; 16384];
    for i in 0..208usize {
        let v = if i < 104 {
            JB_WHITE[i]
        } else {
            JB_BLACK[i - 104]
        };
        let pad = 13 - (v >> 8);
        let start = i / 104 * 8192 + ((v & 0xFF) << pad) as usize;
        for k in start..start + (1usize << pad) {
            out[k] = v & 0xF00 | (i % 104) as u32;
        }
    }
    out
}

fn jb_run(runs: &[u32], d: &[u8], p: &mut u64, black: bool) -> Option<i64> {
    let mut total: i64 = 0;
    while *p < d.len() as u64 * 8 {
        let v = runs[jb_peek(d, *p, 13) as usize + if black { 8192 } else { 0 }];
        if v == 0 {
            return None;
        }
        *p += (v >> 8) as u64;
        let i = (v & 0xFF) as i64;
        if i < 64 {
            return Some(total + i);
        }
        total += (i - 63) * 64;
    }
    None
}

fn jb_paint(b: &mut JbBitmap, y: u64, from: u64, to: u64) {
    if from >= to {
        return;
    }
    let row = y * b.stride;
    let first = from / 32;
    let last = (to - 1) / 32;
    for c in first..=last {
        let head = if c == first {
            0xFFFF_FFFFu32 >> (from & 31) as u32
        } else {
            0xFFFF_FFFF
        };
        let tail = if c == last {
            0xFFFF_FFFFu32 << (31 - ((to - 1) & 31) as u32)
        } else {
            0xFFFF_FFFF
        };
        b.px[(row + c) as usize] |= head & tail;
    }
}

// Two changes at one place are no change at all.
fn jb_turn(row: &mut Vec<i64>, at: i64) {
    if row.last() == Some(&at) {
        row.pop();
    } else {
        row.push(at);
    }
}

/// T.6 into a fresh bitmap; returns the byte offset after the data. A damaged or short stream leaves the remaining rows white.
pub(super) fn jb_mmr(d: &[u8], start: u64, b: &mut JbBitmap) -> u64 {
    let runs = jb_run_table();
    let mut p = start * 8;
    let w = b.w as i64;
    let mut above: Vec<i64> = Vec::new();
    let mut row: Vec<i64> = Vec::new();
    let mut good = b.w > 0;
    for y in 0..b.h {
        if !good {
            break;
        }
        row.clear();
        let mut a0: i64 = -1;
        let mut black = false;
        let mut i: usize = 0;
        while a0 < w {
            if p >= d.len() as u64 * 8 {
                good = false;
                break;
            }
            while i > 0 && above[i - 1] > a0 {
                i -= 1;
            }
            while i < above.len() && above[i] <= a0 {
                i += 1;
            }
            if (i % 2 == 1) != black {
                i += 1;
            }
            let b1 = if i < above.len() { above[i] } else { w };
            let b2 = if i + 1 < above.len() { above[i + 1] } else { w };
            let v = jb_peek(d, p, 7);
            let (len, delta): (u64, i64) = match v {
                64.. => (1, 0),
                48..=63 => (3, 1),
                32..=47 => (3, -1),
                16..=31 => (3, 8),
                8..=15 => (4, 9),
                6..=7 => (6, 2),
                4..=5 => (6, -2),
                3 => (7, 3),
                2 => (7, -3),
                _ => (0, 0),
            };
            if len == 0 {
                good = false;
                break;
            }
            p += len;
            if delta == 9 {
                a0 = b2;
            } else if delta == 8 {
                let Some(one) = jb_run(&runs, d, &mut p, black) else {
                    good = false;
                    break;
                };
                let Some(two) = jb_run(&runs, d, &mut p, !black) else {
                    good = false;
                    break;
                };
                let a1 = (a0.max(0) + one).min(w);
                a0 = (a1 + two).min(w);
                jb_turn(&mut row, a1);
                jb_turn(&mut row, a0);
            } else {
                a0 = (b1 + delta).max(a0.max(0)).min(w);
                jb_turn(&mut row, a0);
                black = !black;
            }
            if i > above.len() {
                i = above.len();
            }
        }
        for k in 0..(row.len() + 1) / 2 {
            let to = if k * 2 + 1 < row.len() {
                row[k * 2 + 1]
            } else {
                w
            };
            jb_paint(b, y, row[k * 2] as u64, to as u64);
        }
        std::mem::swap(&mut above, &mut row);
    }
    if jb_peek(d, p, 24) == 0x001001 {
        p += 24;
    }
    ((p + 7) / 8).min(d.len() as u64)
}
