//! The MQ arithmetic decoder, its integer contexts, and the Huffman tables of JBIG2.

#[derive(Clone, Copy, Debug)]
pub(super) struct JbError;

pub(super) const JB_MAX_PIXELS: u64 = 1 << 27;
/// Pixels (or work of similar cost) one image may spend, so that damaged data cannot run for long.
pub(super) const JB_BUDGET: u64 = 1 << 28;
pub(super) const JB_MAX_SYMBOLS: u64 = 1 << 20;
pub(super) const JB_OOB: i64 = 1 << 40;

/// 1 bit is black; the most significant bit of each word is its leftmost pixel.
pub(super) struct JbBitmap {
    pub w: u64,
    pub h: u64,
    pub stride: u64,
    pub px: Vec<u32>,
}

pub(super) fn jb_charge(budget: &mut u64, n: u64) -> Result<(), JbError> {
    if n > *budget {
        return Err(JbError);
    }
    *budget -= n;
    Ok(())
}

pub(super) fn jb_bitmap(w: u64, h: u64, budget: &mut u64) -> Result<JbBitmap, JbError> {
    if w > JB_MAX_PIXELS || h > JB_MAX_PIXELS {
        return Err(JbError);
    }
    let stride = (w + 31) / 32;
    if stride * 32 * h > JB_MAX_PIXELS {
        return Err(JbError);
    }
    jb_charge(budget, stride * 32 * h + 256)?;
    Ok(JbBitmap {
        w,
        h,
        stride,
        px: vec![0u32; (stride * h) as usize],
    })
}

pub(super) fn jb_blank() -> JbBitmap {
    JbBitmap {
        w: 0,
        h: 0,
        stride: 0,
        px: Vec::new(),
    }
}

#[inline]
pub(super) fn jb_pixel(b: &JbBitmap, x: i64, y: i64) -> u32 {
    if x < 0 || y < 0 || x >= b.w as i64 || y >= b.h as i64 {
        return 0;
    }
    let at = x as u64;
    b.px[(y as u64 * b.stride + at / 32) as usize] >> (31 - (at & 31) as u32) & 1
}

pub(super) fn jb_fill(b: &mut JbBitmap, bit: bool) {
    let v: u32 = if bit { 0xFFFF_FFFF } else { 0 };
    for word in b.px.iter_mut() {
        *word = v;
    }
}

/// op: 0 or, 1 and, 2 xor, 3 xnor, 4 replace.
pub(super) fn jb_compose(dst: &mut JbBitmap, src: &JbBitmap, x: i64, y: i64, op: u32) {
    let x0 = x.max(0);
    let x1 = (x + src.w as i64).min(dst.w as i64);
    let y0 = y.max(0);
    let y1 = (y + src.h as i64).min(dst.h as i64);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let first = x0 / 32;
    let last = (x1 - 1) / 32;
    let head = 0xFFFF_FFFFu32 >> (x0 & 31) as u32;
    let tail = 0xFFFF_FFFFu32 << (31 - ((x1 - 1) & 31)) as u32;
    let width = src.stride as i64;
    let shift = (32 - ((-x) & 31)) as u32;
    let skip = (first * 32 - x) >> 5;
    for dy in y0..y1 {
        let from = ((dy - y) * width) as u64;
        let to = dy as u64 * dst.stride;
        for c in first..=last {
            let i = skip + (c - first);
            let hi: u64 = if i >= 0 && i < width {
                src.px[(from + i as u64) as usize] as u64
            } else {
                0
            };
            let lo: u64 = if i + 1 >= 0 && i + 1 < width {
                src.px[(from + (i + 1) as u64) as usize] as u64
            } else {
                0
            };
            let v = ((hi << 32 | lo) >> shift) as u32;
            let mask = (if c == first { head } else { 0xFFFF_FFFF })
                & (if c == last { tail } else { 0xFFFF_FFFF });
            let at = (to + c as u64) as usize;
            let old = dst.px[at];
            let mixed = match op {
                1 => old & v,
                2 => old ^ v,
                3 => !(old ^ v),
                4 => v,
                _ => old | v,
            };
            dst.px[at] = old & !mask | mixed & mask;
        }
    }
}

const JB_QE: [(u32, u32, u32, u32); 47] = [
    (0x5601, 1, 1, 1),
    (0x3401, 2, 6, 0),
    (0x1801, 3, 9, 0),
    (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0),
    (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1),
    (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0),
    (0x3801, 10, 14, 0),
    (0x3001, 11, 17, 0),
    (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0),
    (0x1601, 29, 21, 0),
    (0x5601, 15, 14, 1),
    (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0),
    (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0),
    (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0),
    (0x2801, 22, 19, 0),
    (0x2401, 23, 20, 0),
    (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0),
    (0x1801, 26, 23, 0),
    (0x1601, 27, 24, 0),
    (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0),
    (0x1101, 30, 27, 0),
    (0x0AC1, 31, 28, 0),
    (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0),
    (0x0521, 34, 31, 0),
    (0x0441, 35, 32, 0),
    (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0),
    (0x0141, 38, 35, 0),
    (0x0111, 39, 36, 0),
    (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0),
    (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0),
    (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0),
    (0x0001, 45, 43, 0),
    (0x5601, 46, 46, 0),
];

/// Indexed by a context byte (state * 2 + MPS): Qe, then the next context byte after an MPS (bits 16..) and an LPS (bits 24..).
const JB_MQ: [u32; 128] = jb_mq_table();

const fn jb_mq_table() -> [u32; 128] {
    let mut out = [0u32; 128];
    let mut i = 0;
    while i < 47 {
        let (qe, nmps, nlps, flip) = JB_QE[i];
        let mut mps = 0u32;
        while mps < 2 {
            out[i * 2 + mps as usize] =
                qe | (nmps * 2 + mps) << 16 | (nlps * 2 + (mps ^ flip)) << 24;
            mps += 1;
        }
        i += 1;
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub(super) struct JbMq {
    pub c: u32,
    pub a: u32,
    pub ct: u32,
    pub p: u64,
}

fn jb_byte(d: &[u8], p: u64) -> u32 {
    d.get(p as usize).map_or(0xFF, |&b| b as u32)
}

pub(super) fn jb_mq_new(d: &[u8], p: u64) -> JbMq {
    let mut m = JbMq {
        c: (jb_byte(d, p) ^ 0xFF) << 16,
        a: 0x8000,
        ct: 0,
        p,
    };
    jb_mq_fill(&mut m, d);
    m.c <<= 7;
    m.ct = m.ct.wrapping_sub(7);
    m
}

#[inline(never)]
fn jb_mq_fill(m: &mut JbMq, d: &[u8]) {
    let next = jb_byte(d, m.p + 1);
    if jb_byte(d, m.p) != 0xFF {
        m.c = m.c.wrapping_add(0xFF00u32.wrapping_sub(next << 8));
        m.ct = 8;
        m.p += 1;
    } else if next > 0x8F {
        m.ct = 8;
    } else {
        m.c = m.c.wrapping_add(0xFE00u32.wrapping_sub(next << 9));
        m.ct = 7;
        m.p += 1;
    }
}

#[inline(always)]
pub(super) fn jb_mq_bit(m: &mut JbMq, d: &[u8], cx: &mut [u8], i: u64) -> u32 {
    let state = cx[i as usize];
    let mps = (state & 1) as u32;
    let row = JB_MQ[(state & 127) as usize];
    let qe = row & 0xFFFF;
    m.a = m.a.wrapping_sub(qe);
    let likely = (m.c >> 16) < m.a;
    if likely && m.a & 0x8000 != 0 {
        return mps;
    }
    let small = m.a < qe;
    if !likely {
        m.c = m.c.wrapping_sub(m.a << 16);
        m.a = qe;
    }
    let lps = likely == small;
    cx[i as usize] = (if lps { row >> 24 } else { row >> 16 & 0xFF }) as u8;
    while m.a & 0x8000 == 0 {
        if m.ct == 0 {
            jb_mq_fill(m, d);
        }
        m.a <<= 1;
        m.c <<= 1;
        m.ct = m.ct.wrapping_sub(1);
    }
    if lps {
        mps ^ 1
    } else {
        mps
    }
}

pub(super) const JB_DH: u64 = 0;
pub(super) const JB_DW: u64 = 1;
pub(super) const JB_EX: u64 = 2;
pub(super) const JB_AI: u64 = 3;
pub(super) const JB_DT: u64 = 4;
pub(super) const JB_FS: u64 = 5;
pub(super) const JB_DS: u64 = 6;
pub(super) const JB_IT: u64 = 7;
pub(super) const JB_RI: u64 = 8;
pub(super) const JB_RDW: u64 = 9;
pub(super) const JB_RDH: u64 = 10;
pub(super) const JB_RDX: u64 = 11;
pub(super) const JB_RDY: u64 = 12;

pub(super) struct JbArith {
    pub m: JbMq,
    pub ints: Vec<u8>,
    pub ids: Vec<u8>,
    pub id_bits: u64,
    pub gr: Vec<u8>,
}

pub(super) fn jb_arith(m: JbMq, id_bits: u64, gr: Vec<u8>) -> JbArith {
    JbArith {
        m,
        ints: vec![0u8; 13 * 512],
        ids: vec![0u8; 1usize << id_bits],
        id_bits,
        gr,
    }
}

const JB_INT_TAIL: [(u64, i64); 6] = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];

pub(super) fn jb_mq_int(a: &mut JbArith, d: &[u8], which: u64) -> i64 {
    let cx = &mut a.ints[(which * 512) as usize..(which * 512 + 512) as usize];
    let sign = jb_mq_bit(&mut a.m, d, cx, 1);
    let mut prev: u64 = 2 | sign as u64;
    let mut class: usize = 0;
    while class < 5 {
        let bit = jb_mq_bit(&mut a.m, d, cx, prev) as u64;
        prev = prev << 1 | bit;
        if bit == 0 {
            break;
        }
        class += 1;
    }
    let (bits, base) = JB_INT_TAIL[class];
    let mut v: i64 = 0;
    for _ in 0..bits {
        let bit = jb_mq_bit(&mut a.m, d, cx, prev) as u64;
        prev = if prev < 256 {
            prev << 1 | bit
        } else {
            (prev << 1 | bit) & 511 | 256
        };
        v = v << 1 | bit as i64;
    }
    v += base;
    if sign == 0 {
        v
    } else if v == 0 {
        JB_OOB
    } else {
        -v
    }
}

pub(super) fn jb_mq_id(a: &mut JbArith, d: &[u8]) -> u64 {
    let mut prev: u64 = 1;
    for _ in 0..a.id_bits {
        prev = prev << 1 | jb_mq_bit(&mut a.m, d, &mut a.ids, prev) as u64;
    }
    prev - (1u64 << a.id_bits)
}

/// The n (at most 32) bits at bit offset p, zeros past the end.
pub(super) fn jb_peek(d: &[u8], p: u64, n: u64) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut v: u64 = 0;
    let at = (p / 8) as usize;
    for i in at..at + 5 {
        v = v << 8 | d.get(i).map_or(0, |&b| b as u64);
    }
    (v >> (40 - p % 8 - n) as u32 & ((1u64 << n) - 1)) as u32
}

pub(super) fn jb_bits(d: &[u8], p: &mut u64, n: u64) -> Result<u64, JbError> {
    if *p + n > d.len() as u64 * 8 {
        return Err(JbError);
    }
    let v = jb_peek(d, *p, n);
    *p += n;
    Ok(v as u64)
}

pub(super) const JB_BELOW: u8 = 33;
pub(super) const JB_NONE: u8 = 34;

/// range is the number of extra bits, JB_BELOW for the 32-bit lower range, or JB_NONE for the out-of-band line.
#[derive(Clone, Copy, Debug)]
pub(super) struct JbLine {
    pub len: u8,
    pub range: u8,
    pub low: i64,
}

#[derive(Clone, Debug)]
pub(super) struct JbHuff {
    pub counts: Vec<u32>,
    pub lines: Vec<JbLine>,
}

pub(super) fn jb_huff(lines: &[JbLine]) -> JbHuff {
    let mut counts = vec![0u32; 33];
    let mut sorted: Vec<JbLine> = Vec::new();
    for l in lines {
        if l.len <= 32 {
            counts[l.len as usize] += 1;
        }
    }
    for n in 1..33u8 {
        if counts[n as usize] > 0 {
            sorted.extend(lines.iter().filter(|l| l.len == n));
        }
    }
    JbHuff {
        counts,
        lines: sorted,
    }
}

pub(super) fn jb_no_huff() -> JbHuff {
    JbHuff {
        counts: Vec::new(),
        lines: Vec::new(),
    }
}

pub(super) fn jb_huff_get(t: &JbHuff, d: &[u8], p: &mut u64) -> Result<i64, JbError> {
    let mut code: u64 = 0;
    let mut first: u64 = 0;
    let mut index: u64 = 0;
    for n in 1..t.counts.len() {
        code = code << 1 | jb_bits(d, p, 1)?;
        first <<= 1;
        let count = t.counts[n] as u64;
        if code >= first && code < first + count {
            let l = t.lines[(index + code - first) as usize];
            if l.range == JB_NONE {
                return Ok(JB_OOB);
            }
            if l.range == JB_BELOW {
                return Ok(l.low - jb_bits(d, p, 32)? as i64);
            }
            return Ok(l.low + jb_bits(d, p, l.range as u64)? as i64);
        }
        index += count;
        first += count;
    }
    Err(JbError)
}

/// Annex B's tables as (prefix length, range, low) triples.
pub(super) fn jb_std_huff(n: u64) -> JbHuff {
    let t: &[i64] = match n {
        1 => &[1, 4, 0, 2, 8, 16, 3, 16, 272, 3, 32, 65808],
        2 => &[
            1, 0, 0, 2, 0, 1, 3, 0, 2, 4, 3, 3, 5, 6, 11, 6, 32, 75, 6, 34, 0,
        ],
        3 => &[
            8, 8, -256, 1, 0, 0, 2, 0, 1, 3, 0, 2, 4, 3, 3, 5, 6, 11, 8, 33, -257, 7, 32, 75, 6,
            34, 0,
        ],
        4 => &[1, 0, 1, 2, 0, 2, 3, 0, 3, 4, 3, 4, 5, 6, 12, 5, 32, 76],
        5 => &[
            7, 8, -255, 1, 0, 1, 2, 0, 2, 3, 0, 3, 4, 3, 4, 5, 6, 12, 7, 33, -256, 6, 32, 76,
        ],
        6 => &[
            5, 10, -2048, 4, 9, -1024, 4, 8, -512, 4, 7, -256, 5, 6, -128, 5, 5, -64, 4, 5, -32, 2,
            7, 0, 3, 7, 128, 3, 8, 256, 4, 9, 512, 4, 10, 1024, 6, 33, -2049, 6, 32, 2048,
        ],
        7 => &[
            4, 9, -1024, 3, 8, -512, 4, 7, -256, 5, 6, -128, 5, 5, -64, 4, 5, -32, 4, 5, 0, 5, 5,
            32, 5, 6, 64, 4, 7, 128, 3, 8, 256, 3, 9, 512, 3, 10, 1024, 5, 33, -1025, 5, 32, 2048,
        ],
        8 => &[
            8, 3, -15, 9, 1, -7, 8, 1, -5, 9, 0, -3, 7, 0, -2, 4, 0, -1, 2, 1, 0, 5, 0, 2, 6, 0, 3,
            3, 4, 4, 6, 1, 20, 4, 4, 22, 4, 5, 38, 5, 6, 70, 5, 7, 134, 6, 7, 262, 7, 8, 390, 6,
            10, 646, 9, 33, -16, 9, 32, 1670, 2, 34, 0,
        ],
        9 => &[
            8, 4, -31, 9, 2, -15, 8, 2, -11, 9, 1, -7, 7, 1, -5, 4, 1, -3, 3, 1, -1, 3, 1, 1, 5, 1,
            3, 6, 1, 5, 3, 5, 7, 6, 2, 39, 4, 5, 43, 4, 6, 75, 5, 7, 139, 5, 8, 267, 6, 8, 523, 7,
            9, 779, 6, 11, 1291, 9, 33, -32, 9, 32, 3339, 2, 34, 0,
        ],
        10 => &[
            7, 4, -21, 8, 0, -5, 7, 0, -4, 5, 0, -3, 2, 2, -2, 5, 0, 2, 6, 0, 3, 7, 0, 4, 8, 0, 5,
            2, 6, 6, 5, 5, 70, 6, 5, 102, 6, 6, 134, 6, 7, 198, 6, 8, 326, 6, 9, 582, 6, 10, 1094,
            7, 11, 2118, 8, 33, -22, 8, 32, 4166, 2, 34, 0,
        ],
        11 => &[
            1, 0, 1, 2, 1, 2, 4, 0, 4, 4, 1, 5, 5, 1, 7, 5, 2, 9, 6, 2, 13, 7, 2, 17, 7, 3, 21, 7,
            4, 29, 7, 5, 45, 7, 6, 77, 7, 32, 141,
        ],
        12 => &[
            1, 0, 1, 2, 0, 2, 3, 1, 3, 5, 0, 5, 5, 1, 6, 6, 1, 8, 7, 0, 10, 7, 1, 11, 7, 2, 13, 7,
            3, 17, 7, 4, 25, 8, 5, 41, 8, 32, 73,
        ],
        13 => &[
            1, 0, 1, 3, 0, 2, 4, 0, 3, 5, 0, 4, 4, 1, 5, 3, 3, 7, 6, 1, 15, 6, 2, 17, 6, 3, 21, 6,
            4, 29, 6, 5, 45, 7, 6, 77, 7, 32, 141,
        ],
        14 => &[3, 0, -2, 3, 0, -1, 1, 0, 0, 3, 0, 1, 3, 0, 2],
        _ => &[
            7, 4, -24, 6, 2, -8, 5, 1, -4, 4, 0, -2, 3, 0, -1, 1, 0, 0, 3, 0, 1, 4, 0, 2, 5, 1, 3,
            6, 2, 5, 7, 4, 9, 7, 33, -25, 7, 32, 25,
        ],
    };
    let lines: Vec<JbLine> = t
        .chunks_exact(3)
        .map(|c| JbLine {
            len: c[0] as u8,
            range: c[1] as u8,
            low: c[2],
        })
        .collect();
    jb_huff(&lines)
}

pub(super) fn jb_custom_huff(d: &[u8]) -> Result<JbHuff, JbError> {
    let mut p: u64 = 0;
    let flags = jb_bits(d, &mut p, 8)?;
    let len_bits = (flags >> 1 & 7) + 1;
    let range_bits = (flags >> 4 & 7) + 1;
    let mut at = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let high = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let mut lines: Vec<JbLine> = Vec::new();
    let below = at - 1;
    while at < high {
        let len = jb_bits(d, &mut p, len_bits)?;
        let range = jb_bits(d, &mut p, range_bits)?;
        if len > 32 || range > 32 {
            return Err(JbError);
        }
        lines.push(JbLine {
            len: len as u8,
            range: range as u8,
            low: at,
        });
        at += (1u64 << range) as i64;
    }
    lines.push(JbLine {
        len: jb_bits(d, &mut p, len_bits)? as u8,
        range: JB_BELOW,
        low: below,
    });
    lines.push(JbLine {
        len: jb_bits(d, &mut p, len_bits)? as u8,
        range: 32,
        low: high,
    });
    if flags & 1 != 0 {
        lines.push(JbLine {
            len: jb_bits(d, &mut p, len_bits)? as u8,
            range: JB_NONE,
            low: 0,
        });
    }
    Ok(jb_huff(&lines))
}
