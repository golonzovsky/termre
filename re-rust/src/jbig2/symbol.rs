//! Symbol dictionaries, text regions, pattern dictionaries and halftone regions of JBIG2.

use super::coding::*;
use super::region::*;

struct JbTextHuff {
    fs: JbHuff,
    ds: JbHuff,
    dt: JbHuff,
    rdw: JbHuff,
    rdh: JbHuff,
    rdx: JbHuff,
    rdy: JbHuff,
    rsize: JbHuff,
    ids: JbHuff,
}

fn jb_no_text_huff() -> JbTextHuff {
    JbTextHuff {
        fs: jb_no_huff(),
        ds: jb_no_huff(),
        dt: jb_no_huff(),
        rdw: jb_no_huff(),
        rdh: jb_no_huff(),
        rdx: jb_no_huff(),
        rdy: jb_no_huff(),
        rsize: jb_no_huff(),
        ids: jb_no_huff(),
    }
}

/// corner: 0 bottom left, 1 top left, 2 bottom right, 3 top right.
#[derive(Clone, Copy)]
struct JbText {
    huff: bool,
    refine: bool,
    strip_bits: u64,
    corner: u32,
    transposed: bool,
    op: u32,
    fill: bool,
    gap: i64,
    small: bool,
    at: [i64; 8],
    count: u64,
}

fn jb_num(
    a: &mut JbArith,
    d: &[u8],
    p: &mut u64,
    huff: bool,
    t: &JbHuff,
    which: u64,
) -> Result<i64, JbError> {
    if huff {
        jb_huff_get(t, d, p)
    } else {
        Ok(jb_mq_int(a, d, which))
    }
}

fn jb_known(v: i64) -> Result<i64, JbError> {
    if v == JB_OOB {
        return Err(JbError);
    }
    Ok(v)
}

fn jb_size(v: i64) -> Result<u64, JbError> {
    if v < 0 || v > JB_MAX_PIXELS as i64 {
        return Err(JbError);
    }
    Ok(v as u64)
}

/// Steps over a refinement bitmap of `size` bytes in Huffman data; a size of 0 means it was not recorded.
fn jb_skip_refined(d: &[u8], p: &mut u64, size: u64, m: &JbMq) {
    *p = (if size > 0 { *p + size * 8 } else { m.p * 8 }).min(d.len() as u64 * 8);
}

fn jb_text(
    d: &[u8],
    a: &mut JbArith,
    p: &mut u64,
    h: &JbTextHuff,
    t: JbText,
    syms: &[u32],
    glyphs: &[JbBitmap],
    out: &mut JbBitmap,
    budget: &mut u64,
) -> Result<(), JbError> {
    if t.fill {
        jb_fill(out, true);
    }
    let strips = (1u64 << t.strip_bits as u32) as i64;
    let mut top = -(jb_known(jb_num(a, d, p, t.huff, &h.dt, JB_DT)?)? * strips);
    let mut first: i64 = 0;
    let mut n: u64 = 0;
    while n < t.count {
        top += jb_known(jb_num(a, d, p, t.huff, &h.dt, JB_DT)?)? * strips;
        first += jb_known(jb_num(a, d, p, t.huff, &h.fs, JB_FS)?)?;
        let mut s = first;
        loop {
            jb_charge(budget, 64)?;
            let line = if t.strip_bits == 0 {
                0
            } else if t.huff {
                jb_bits(d, p, t.strip_bits)? as i64
            } else {
                jb_known(jb_mq_int(a, d, JB_IT))?
            };
            let id = if t.huff {
                jb_known(jb_huff_get(&h.ids, d, p)?)? as u64
            } else {
                jb_mq_id(a, d)
            };
            let refined = t.refine
                && (if t.huff {
                    jb_bits(d, p, 1)? == 1
                } else {
                    jb_known(jb_mq_int(a, d, JB_RI))? != 0
                });
            let known = id < syms.len() as u64;
            let mut glyph = jb_blank();
            if refined {
                let rdw = jb_known(jb_num(a, d, p, t.huff, &h.rdw, JB_RDW)?)?;
                let rdh = jb_known(jb_num(a, d, p, t.huff, &h.rdh, JB_RDH)?)?;
                let rdx = jb_known(jb_num(a, d, p, t.huff, &h.rdx, JB_RDX)?)?;
                let rdy = jb_known(jb_num(a, d, p, t.huff, &h.rdy, JB_RDY)?)?;
                if !known {
                    return Err(JbError);
                }
                let mut size: u64 = 0;
                if t.huff {
                    size = jb_size(jb_huff_get(&h.rsize, d, p)?)?;
                    *p = (*p + 7) / 8 * 8;
                    a.m = jb_mq_new(d, *p / 8);
                }
                let r = &glyphs[syms[id as usize] as usize];
                glyph = jb_bitmap(
                    jb_size(r.w as i64 + rdw)?,
                    jb_size(r.h as i64 + rdh)?,
                    budget,
                )?;
                jb_refine(
                    &mut a.m,
                    d,
                    &mut a.gr,
                    &mut glyph,
                    r,
                    (rdw >> 1) + rdx,
                    (rdh >> 1) + rdy,
                    t.small,
                    t.at,
                    false,
                )?;
                if t.huff {
                    jb_skip_refined(d, p, size, &a.m);
                }
            }
            if known {
                let g = if refined {
                    &glyph
                } else {
                    &glyphs[syms[id as usize] as usize]
                };
                jb_charge(budget, g.stride * g.h)?;
                let w = g.w as i64;
                let tall = g.h as i64;
                let along = if t.transposed { tall - 1 } else { w - 1 };
                let far = if t.transposed {
                    t.corner == 0 || t.corner == 2
                } else {
                    t.corner >= 2
                };
                if far {
                    s += along;
                }
                let (mut x, mut y) = if t.transposed {
                    (top + line, s)
                } else {
                    (s, top + line)
                };
                if t.corner >= 2 {
                    x -= w - 1;
                }
                if t.corner == 0 || t.corner == 2 {
                    y -= tall - 1;
                }
                jb_compose(out, g, x, y, t.op);
                if !far {
                    s += along;
                }
            }
            n += 1;
            let step = jb_num(a, d, p, t.huff, &h.ds, JB_DS)?;
            if step == JB_OOB || n >= t.count {
                break;
            }
            s += step + t.gap;
        }
    }
    Ok(())
}

fn jb_id_bits(n: u64) -> u64 {
    let mut bits: u64 = 0;
    while 1u64 << bits < n {
        bits += 1;
    }
    bits
}

/// The symbol ID code lengths of a Huffman text region (7.4.3.1.7).
fn jb_id_codes(d: &[u8], p: &mut u64, n: u64) -> Result<JbHuff, JbError> {
    let mut runs: Vec<JbLine> = Vec::new();
    for i in 0..35i64 {
        runs.push(JbLine {
            len: jb_bits(d, p, 4)? as u8,
            range: 0,
            low: i,
        });
    }
    let codes = jb_huff(&runs);
    let mut out: Vec<JbLine> = Vec::new();
    while (out.len() as u64) < n {
        let v = jb_huff_get(&codes, d, p)?;
        let mut len: u8 = 0;
        let mut times: u64 = 1;
        if v < 32 {
            len = v as u8;
        } else if v == 32 {
            let Some(last) = out.last() else {
                return Err(JbError);
            };
            len = last.len;
            times = jb_bits(d, p, 2)? + 3;
        } else {
            times = if v == 33 {
                jb_bits(d, p, 3)? + 3
            } else {
                jb_bits(d, p, 7)? + 11
            };
        }
        for _ in 0..times {
            if (out.len() as u64) < n {
                out.push(JbLine {
                    len,
                    range: 0,
                    low: out.len() as i64,
                });
            }
        }
    }
    *p = (*p + 7) / 8 * 8;
    Ok(jb_huff(&out))
}

/// Hands out a segment's user-supplied tables in the order its flags ask for them.
pub(super) struct JbTables {
    pub all: Vec<JbHuff>,
    pub next: u64,
}

fn jb_table(t: &mut JbTables, standard: u64) -> Result<JbHuff, JbError> {
    if standard > 0 {
        return Ok(jb_std_huff(standard));
    }
    t.next += 1;
    if t.next > t.all.len() as u64 {
        return Err(JbError);
    }
    Ok(t.all[(t.next - 1) as usize].clone())
}

pub(super) struct JbDict {
    pub ids: Vec<u32>,
    pub gb: Vec<u8>,
    pub gr: Vec<u8>,
}

pub(super) fn jb_symbols(
    d: &[u8],
    syms: &[u32],
    tables: &mut JbTables,
    kept: Option<&JbDict>,
    glyphs: &mut Vec<JbBitmap>,
    budget: &mut u64,
) -> Result<JbDict, JbError> {
    let mut p: u64 = 0;
    let flags = jb_bits(d, &mut p, 16)?;
    let huff = flags & 1 != 0;
    let aggregate = flags & 2 != 0;
    let template = flags >> 10 & 3;
    let small = flags >> 12 & 1 != 0;
    let mut at = [0i64; 8];
    let mut rat = [0i64; 8];
    if !huff {
        let n = JB_TEMPLATES[template as usize].count;
        at = jb_at_pixels(d, p / 8, n)?;
        p += n * 16;
    }
    if aggregate && !small {
        rat = jb_at_pixels(d, p / 8, 2)?;
        p += 32;
    }
    let exported = jb_bits(d, &mut p, 32)?;
    let fresh = jb_bits(d, &mut p, 32)?;
    if fresh > JB_MAX_SYMBOLS || syms.len() as u64 + fresh > JB_MAX_SYMBOLS {
        return Err(JbError);
    }
    let mut dh = jb_no_huff();
    let mut dw = jb_no_huff();
    let mut bmsize = jb_no_huff();
    let mut agg = jb_no_huff();
    let mut id_bits = jb_id_bits(syms.len() as u64 + fresh);
    let mut th = jb_no_text_huff();
    let mut gb = vec![0u8; 65536];
    let mut gr = vec![0u8; 8192];
    jb_charge(budget, 65536 + (1u64 << id_bits))?;
    if flags & 0x100 != 0 {
        let Some(k) = kept else {
            return Err(JbError);
        };
        if k.gb.is_empty() {
            return Err(JbError);
        }
        gb = k.gb.clone();
        gr = k.gr.clone();
    }
    if huff {
        dh = jb_table(
            tables,
            match flags >> 2 & 3 {
                0 => 4,
                1 => 5,
                3 => 0,
                _ => return Err(JbError),
            },
        )?;
        dw = jb_table(
            tables,
            match flags >> 4 & 3 {
                0 => 2,
                1 => 3,
                3 => 0,
                _ => return Err(JbError),
            },
        )?;
        bmsize = jb_table(tables, if flags & 0x40 != 0 { 0 } else { 1 })?;
        agg = jb_table(tables, if flags & 0x80 != 0 { 0 } else { 1 })?;
        if id_bits == 0 {
            id_bits = 1;
        }
        let ids: Vec<JbLine> = (0..if aggregate {
            syms.len() as u64 + fresh
        } else {
            0
        })
            .map(|i| JbLine {
                len: id_bits as u8,
                range: 0,
                low: i as i64,
            })
            .collect();
        th = JbTextHuff {
            fs: jb_std_huff(6),
            ds: jb_std_huff(8),
            dt: jb_std_huff(11),
            rdw: jb_std_huff(15),
            rdh: jb_std_huff(15),
            rdx: jb_std_huff(15),
            rdy: jb_std_huff(15),
            rsize: jb_std_huff(1),
            ids: jb_huff(&ids),
        };
    }
    let mut a = jb_arith(jb_mq_new(d, p / 8), id_bits, gr);
    let text = JbText {
        huff,
        refine: true,
        strip_bits: 0,
        corner: 1,
        transposed: false,
        op: 0,
        fill: false,
        gap: 0,
        small,
        at: rat,
        count: 0,
    };
    let mut ids: Vec<u32> = syms.to_vec();
    let total = syms.len() as u64 + fresh;
    let mut tall: i64 = 0;
    while (ids.len() as u64) < total {
        jb_charge(budget, 64)?;
        tall += jb_known(jb_num(&mut a, d, &mut p, huff, &dh, JB_DH)?)?;
        let h = jb_size(tall)?;
        let mut wide: i64 = 0;
        let mut sum: u64 = 0;
        let mut widths: Vec<u64> = Vec::new();
        loop {
            let v = jb_num(&mut a, d, &mut p, huff, &dw, JB_DW)?;
            if v == JB_OOB {
                break;
            }
            if (ids.len() + widths.len()) as u64 >= total {
                return Err(JbError);
            }
            wide += v;
            let w = jb_size(wide)?;
            if huff && !aggregate {
                jb_charge(budget, 64)?;
                sum += w;
                widths.push(w);
                continue;
            }
            let mut g = jb_bitmap(w, h, budget)?;
            if !aggregate {
                jb_generic(&mut a.m, d, &mut gb, &mut g, template, at, false, None)?;
            } else {
                let n = jb_size(jb_known(jb_num(&mut a, d, &mut p, huff, &agg, JB_AI)?)?)?;
                if n == 1 {
                    let id = if huff {
                        jb_bits(d, &mut p, id_bits)?
                    } else {
                        jb_mq_id(&mut a, d)
                    };
                    let dx = jb_known(jb_num(&mut a, d, &mut p, huff, &th.rdx, JB_RDX)?)?;
                    let dy = jb_known(jb_num(&mut a, d, &mut p, huff, &th.rdy, JB_RDY)?)?;
                    if id >= ids.len() as u64 {
                        return Err(JbError);
                    }
                    let mut size: u64 = 0;
                    if huff {
                        size = jb_size(jb_huff_get(&th.rsize, d, &mut p)?)?;
                        p = (p + 7) / 8 * 8;
                        a.m = jb_mq_new(d, p / 8);
                    }
                    jb_refine(
                        &mut a.m,
                        d,
                        &mut a.gr,
                        &mut g,
                        &glyphs[ids[id as usize] as usize],
                        dx,
                        dy,
                        small,
                        rat,
                        false,
                    )?;
                    if huff {
                        jb_skip_refined(d, &mut p, size, &a.m);
                    }
                } else {
                    jb_text(
                        d,
                        &mut a,
                        &mut p,
                        &th,
                        JbText { count: n, ..text },
                        &ids,
                        glyphs,
                        &mut g,
                        budget,
                    )?;
                }
            }
            ids.push(glyphs.len() as u32);
            glyphs.push(g);
        }
        if huff && !aggregate {
            let mut size = jb_size(jb_huff_get(&bmsize, d, &mut p)?)?;
            p = (p + 7) / 8 * 8;
            let mut all = jb_bitmap(sum, h, budget)?;
            let from = p / 8;
            if size == 0 {
                let row = (sum + 7) / 8;
                size = row * h;
                if from + size > d.len() as u64 {
                    return Err(JbError);
                }
                for y in 0..h {
                    for i in 0..row {
                        let at = (y * all.stride + i / 4) as usize;
                        all.px[at] |=
                            (d[(from + y * row + i) as usize] as u32) << (24 - i % 4 * 8) as u32;
                    }
                }
            } else {
                if from + size > d.len() as u64 {
                    return Err(JbError);
                }
                jb_mmr(&d[0..(from + size) as usize], from, &mut all);
            }
            p += size * 8;
            let mut x: i64 = 0;
            for w in widths {
                let mut g = jb_bitmap(w, h, budget)?;
                jb_compose(&mut g, &all, x, 0, 4);
                x -= w as i64;
                ids.push(glyphs.len() as u32);
                glyphs.push(g);
            }
        }
    }
    let mut out: Vec<u32> = Vec::new();
    let mut i: u64 = 0;
    let mut on = false;
    let runs = if huff { jb_std_huff(1) } else { jb_no_huff() };
    while i < total {
        jb_charge(budget, 1024)?;
        let n = jb_size(jb_known(jb_num(&mut a, d, &mut p, huff, &runs, JB_EX)?)?)?;
        if n > total - i {
            return Err(JbError);
        }
        if on {
            out.extend_from_slice(&ids[i as usize..(i + n) as usize]);
        }
        i += n;
        on = !on;
    }
    if out.len() as u64 != exported {
        return Err(JbError);
    }
    if flags & 0x200 == 0 {
        return Ok(JbDict {
            ids: out,
            gb: Vec::new(),
            gr: Vec::new(),
        });
    }
    Ok(JbDict {
        ids: out,
        gb,
        gr: a.gr,
    })
}

/// The data after a text region's region information; `out` is fresh.
pub(super) fn jb_text_region(
    d: &[u8],
    syms: &[u32],
    tables: &mut JbTables,
    glyphs: &[JbBitmap],
    out: &mut JbBitmap,
    budget: &mut u64,
) -> Result<(), JbError> {
    let mut p: u64 = 0;
    let flags = jb_bits(d, &mut p, 16)?;
    let huff = flags & 1 != 0;
    let refine = flags & 2 != 0;
    let small = flags & 0x8000 != 0;
    let mut gap = (flags >> 10 & 31) as i64;
    if gap > 15 {
        gap -= 32;
    }
    let picks = if huff { jb_bits(d, &mut p, 16)? } else { 0 };
    let mut at = [0i64; 8];
    if refine && !small {
        at = jb_at_pixels(d, p / 8, 2)?;
        p += 32;
    }
    let count = jb_bits(d, &mut p, 32)?;
    let mut h = jb_no_text_huff();
    let mut id_bits = jb_id_bits(syms.len() as u64);
    if huff {
        let refined: [u64; 4] = [14, 15, 99, 0];
        h.fs = jb_table(
            tables,
            match picks & 3 {
                0 => 6,
                1 => 7,
                3 => 0,
                _ => return Err(JbError),
            },
        )?;
        h.ds = jb_table(
            tables,
            match picks >> 2 & 3 {
                0 => 8,
                1 => 9,
                2 => 10,
                _ => 0,
            },
        )?;
        h.dt = jb_table(
            tables,
            match picks >> 4 & 3 {
                0 => 11,
                1 => 12,
                2 => 13,
                _ => 0,
            },
        )?;
        for k in 3..7u64 {
            if picks >> (k * 2) as u32 & 3 == 2 {
                return Err(JbError);
            }
        }
        h.rdw = jb_table(tables, refined[(picks >> 6 & 3) as usize])?;
        h.rdh = jb_table(tables, refined[(picks >> 8 & 3) as usize])?;
        h.rdx = jb_table(tables, refined[(picks >> 10 & 3) as usize])?;
        h.rdy = jb_table(tables, refined[(picks >> 12 & 3) as usize])?;
        h.rsize = jb_table(tables, if picks >> 14 & 1 == 0 { 1 } else { 0 })?;
        h.ids = jb_id_codes(d, &mut p, syms.len() as u64)?;
        id_bits = 0;
    }
    jb_charge(budget, 8192 + (1u64 << id_bits))?;
    let t = JbText {
        huff,
        refine,
        strip_bits: flags >> 2 & 3,
        corner: (flags >> 4 & 3) as u32,
        transposed: flags & 0x40 != 0,
        op: (flags >> 7 & 3) as u32,
        fill: flags & 0x200 != 0,
        gap,
        small,
        at,
        count,
    };
    let mut a = jb_arith(jb_mq_new(d, p / 8), id_bits, vec![0u8; 8192]);
    jb_text(d, &mut a, &mut p, &h, t, syms, glyphs, out, budget)
}

pub(super) fn jb_patterns(
    d: &[u8],
    glyphs: &mut Vec<JbBitmap>,
    budget: &mut u64,
) -> Result<Vec<u32>, JbError> {
    let mut p: u64 = 0;
    let flags = jb_bits(d, &mut p, 8)?;
    let w = jb_bits(d, &mut p, 8)?;
    let h = jb_bits(d, &mut p, 8)?;
    let n = jb_bits(d, &mut p, 32)? + 1;
    if w == 0 || h == 0 || n > JB_MAX_SYMBOLS {
        return Err(JbError);
    }
    let mut all = jb_bitmap(w * n, h, budget)?;
    if flags & 1 != 0 {
        jb_mmr(d, 7, &mut all);
    } else {
        let template = flags >> 1 & 3;
        let mut at = JB_TEMPLATES[template as usize].near;
        at[0] = -(w as i64);
        at[1] = 0;
        let mut m = jb_mq_new(d, 7);
        let mut cx = vec![0u8; 65536];
        jb_generic(&mut m, d, &mut cx, &mut all, template, at, false, None)?;
    }
    let mut out: Vec<u32> = Vec::new();
    for i in 0..n {
        let mut g = jb_bitmap(w, h, budget)?;
        jb_compose(&mut g, &all, -((i * w) as i64), 0, 4);
        out.push(glyphs.len() as u32);
        glyphs.push(g);
    }
    Ok(out)
}

/// The data after a halftone region's region information; `out` is fresh.
pub(super) fn jb_halftone(
    d: &[u8],
    pats: &[u32],
    glyphs: &[JbBitmap],
    out: &mut JbBitmap,
    budget: &mut u64,
) -> Result<(), JbError> {
    let mut p: u64 = 0;
    let flags = jb_bits(d, &mut p, 8)?;
    let gw = jb_bits(d, &mut p, 32)?;
    let gh = jb_bits(d, &mut p, 32)?;
    let gx = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let gy = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let rx = jb_bits(d, &mut p, 16)? as i64;
    let ry = jb_bits(d, &mut p, 16)? as i64;
    if pats.is_empty() {
        return Err(JbError);
    }
    let mmr = flags & 1 != 0;
    let template = flags >> 1 & 3;
    let op = (flags >> 4 & 7) as u32;
    if flags & 0x80 != 0 {
        jb_fill(out, true);
    }
    let cell = &glyphs[pats[0] as usize];
    let mut skip = jb_bitmap(gw, gh, budget)?;
    jb_charge(budget, gw * gh)?;
    let use_skip = flags & 8 != 0;
    if use_skip {
        for m in 0..gh as i64 {
            for n in 0..gw as i64 {
                let x = (gx + m * ry + n * rx) >> 8;
                let y = (gy + m * rx - n * ry) >> 8;
                if x + cell.w as i64 <= 0
                    || x >= out.w as i64
                    || y + cell.h as i64 <= 0
                    || y >= out.h as i64
                {
                    let at = (m as u64 * skip.stride + n as u64 / 32) as usize;
                    skip.px[at] |= 0x8000_0000u32 >> (n & 31) as u32;
                }
            }
        }
    }
    let mut levels = vec![0u32; (gw * gh) as usize];
    let mut q = jb_mq_new(d, p / 8);
    let mut cx = vec![0u8; 65536];
    let mut from = p / 8;
    let mut last = jb_blank();
    for _ in 0..1u64.max(jb_id_bits(pats.len() as u64)) {
        let mut plane = jb_bitmap(gw, gh, budget)?;
        if mmr {
            from = jb_mmr(d, from, &mut plane);
        } else {
            let near = JB_TEMPLATES[template as usize].near;
            jb_generic(
                &mut q,
                d,
                &mut cx,
                &mut plane,
                template,
                near,
                false,
                if use_skip { Some(&skip) } else { None },
            )?;
        }
        for i in 0..last.px.len() {
            plane.px[i] ^= last.px[i];
        }
        for y in 0..gh {
            for x in 0..gw {
                let at = (y * gw + x) as usize;
                levels[at] = levels[at] << 1
                    | plane.px[(y * plane.stride + x / 32) as usize] >> (31 - (x & 31) as u32) & 1;
            }
        }
        last = plane;
    }
    for m in 0..gh as i64 {
        for n in 0..gw as i64 {
            let x = (gx + m * ry + n * rx) >> 8;
            let y = (gy + m * rx - n * ry) >> 8;
            let level =
                (levels[(m as u64 * gw + n as u64) as usize] as u64).min(pats.len() as u64 - 1);
            jb_charge(budget, 8)?;
            jb_compose(out, &glyphs[pats[level as usize] as usize], x, y, op);
        }
    }
    Ok(())
}
