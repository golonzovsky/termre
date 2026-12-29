//! JBIG2 decoding of PDF embedded streams: segment parsing and dispatch.

mod coding;
mod region;
mod symbol;

use coding::*;
use region::*;
use symbol::*;

enum JbResult {
    Dict(JbDict),
    Patterns(Vec<u32>),
    Table(JbHuff),
    Picture(JbBitmap),
}

struct JbSegment {
    number: u64,
    result: JbResult,
}

struct JbDecoder {
    page: JbBitmap,
    started: bool,
    drawn: bool,
    done: bool,
    broken: bool,
    fallback: u64,
    budget: u64,
    glyphs: Vec<JbBitmap>,
    segments: Vec<JbSegment>,
}

/// Rows of ceil(w/8) bytes, most significant bit first, in PDF sample polarity: a 0 bit is black, a 1 bit is white (JBIG2's own 1 = black is inverted on output). Empty Vec on failure.
pub fn jbig2_decode(d: &[u8], globals: &[u8], w: u64, h: u64) -> Vec<u8> {
    if w == 0 || h == 0 || w > JB_MAX_PIXELS || h > JB_MAX_PIXELS || w * h > JB_MAX_PIXELS {
        return Vec::new();
    }
    let mut s = JbDecoder {
        page: jb_blank(),
        started: false,
        drawn: false,
        done: false,
        broken: false,
        fallback: h,
        budget: JB_BUDGET.min(JB_BUDGET / 4 + w * h * 8),
        glyphs: Vec::new(),
        segments: Vec::new(),
    };
    jb_stream(&mut s, globals);
    s.done = false;
    jb_stream(&mut s, d);
    if !s.started || s.broken && !s.drawn {
        return Vec::new();
    }
    let row = (w + 7) / 8;
    let mut out = vec![0xFFu8; (row * h) as usize];
    let b = &s.page;
    let wide = row.min((b.w + 7) / 8);
    let edge = if b.w % 8 != 0 && wide * 8 > b.w {
        0xFFu32 >> (b.w % 8) as u32
    } else {
        0
    };
    for y in 0..h.min(b.h) {
        let from = y * b.stride;
        let to = y * row;
        for i in 0..wide {
            out[(to + i) as usize] =
                (!(b.px[(from + i / 4) as usize] >> (24 - (i % 4) * 8) as u32)) as u8;
        }
        if edge != 0 {
            out[(to + wide - 1) as usize] |= edge as u8;
        }
    }
    out
}

fn jb_stream(s: &mut JbDecoder, d: &[u8]) {
    let mut p: u64 = 0;
    while p < d.len() as u64 && !s.done {
        if jb_segment(s, d, &mut p).is_err() {
            s.broken = true;
            return;
        }
    }
}

/// Fails only when the next segment cannot be found; damage inside a segment skips it.
fn jb_segment(s: &mut JbDecoder, d: &[u8], p: &mut u64) -> Result<(), JbError> {
    let mut bit = *p * 8;
    let number = jb_bits(d, &mut bit, 32)?;
    let flags = jb_bits(d, &mut bit, 8)?;
    let mut count = jb_bits(d, &mut bit, 3)?;
    if count == 7 {
        count = jb_bits(d, &mut bit, 29)?;
        bit += (count + 8) / 8 * 8;
    } else {
        bit += 5;
    }
    let width: u64 = if number <= 256 {
        8
    } else if number <= 65536 {
        16
    } else {
        32
    };
    if bit + count * width > d.len() as u64 * 8 {
        return Err(JbError);
    }
    let mut refs: Vec<u64> = Vec::new();
    for _ in 0..count {
        refs.push(jb_bits(d, &mut bit, width)?);
    }
    bit += if flags & 0x40 != 0 { 32 } else { 8 };
    let mut size = jb_bits(d, &mut bit, 32)?;
    let at = bit / 8;
    let kind = flags & 63;
    let mut rows: Option<u64> = None;
    if size == 0xFFFF_FFFF {
        let end = if kind == 38 { jb_find_end(d, at) } else { None };
        if let Some(end) = end {
            size = end - at;
            let mut q = end * 8;
            rows = Some(jb_bits(d, &mut q, 32)?);
            *p = end + 4;
        } else {
            size = d.len() as u64 - at;
            *p = d.len() as u64;
        }
    } else {
        size = size.min(d.len() as u64 - at);
        *p = at + size;
    }
    if jb_dispatch(
        s,
        number,
        kind,
        &refs,
        &d[at as usize..(at + size) as usize],
        rows,
    )
    .is_err()
    {
        s.broken = true;
    }
    Ok(())
}

/// The end of an immediate generic region of unknown length (7.2.7); its row count follows.
fn jb_find_end(d: &[u8], at: u64) -> Option<u64> {
    let at = at as usize;
    if at + 18 > d.len() {
        return None;
    }
    let flags = d[at + 17];
    let mark: (u8, u8) = if flags & 1 != 0 { (0, 0) } else { (0xFF, 0xAC) };
    let mut i = at + 18;
    if flags & 1 == 0 {
        i += JB_TEMPLATES[(flags >> 1 & 3) as usize].count as usize * 2;
    }
    while i + 6 <= d.len() {
        if d[i] == mark.0 && d[i + 1] == mark.1 {
            return Some(i as u64 + 2);
        }
        i += 1;
    }
    None
}

fn jb_find(s: &JbDecoder, number: u64) -> Option<usize> {
    s.segments.iter().rposition(|seg| seg.number == number)
}

fn jb_dispatch(
    s: &mut JbDecoder,
    number: u64,
    kind: u64,
    refs: &[u64],
    d: &[u8],
    rows: Option<u64>,
) -> Result<(), JbError> {
    if kind == 48 {
        if s.started {
            return Ok(());
        }
        let mut p: u64 = 0;
        let w = jb_bits(d, &mut p, 32)?;
        let h = jb_bits(d, &mut p, 32)?;
        p += 64;
        let flags = jb_bits(d, &mut p, 8)?;
        let mut room = JB_MAX_PIXELS + 256;
        s.page = jb_bitmap(w, if h == 0xFFFF_FFFF { s.fallback } else { h }, &mut room)?;
        if flags & 4 != 0 {
            jb_fill(&mut s.page, true);
        }
        s.started = true;
        return Ok(());
    }
    if kind == 49 || kind == 51 {
        s.done = true;
        return Ok(());
    }
    if kind == 53 {
        s.segments.push(JbSegment {
            number,
            result: JbResult::Table(jb_custom_huff(d)?),
        });
        return Ok(());
    }
    if kind == 16 {
        let pats = jb_patterns(d, &mut s.glyphs, &mut s.budget)?;
        s.segments.push(JbSegment {
            number,
            result: JbResult::Patterns(pats),
        });
        return Ok(());
    }
    let mut syms: Vec<u32> = Vec::new();
    let mut tables = JbTables {
        all: Vec::new(),
        next: 0,
    };
    let mut kept: Option<usize> = None;
    let mut pats: Option<usize> = None;
    let mut picture: Option<usize> = None;
    jb_charge(
        &mut s.budget,
        refs.len() as u64 * (s.segments.len() as u64 + 1),
    )?;
    for &r in refs {
        let Some(i) = jb_find(s, r) else {
            continue;
        };
        match &s.segments[i].result {
            JbResult::Dict(x) => {
                jb_charge(&mut s.budget, x.ids.len() as u64 * 32)?;
                syms.extend_from_slice(&x.ids);
                kept = Some(i);
            }
            JbResult::Table(x) => tables.all.push(x.clone()),
            JbResult::Patterns(_) => pats = Some(i),
            JbResult::Picture(_) => {
                if picture.is_none() {
                    picture = Some(i);
                }
            }
        }
    }
    if kind == 0 {
        let last: Option<&JbDict> = match kept {
            Some(i) => match &s.segments[i].result {
                JbResult::Dict(x) => Some(x),
                _ => None,
            },
            None => None,
        };
        let made = jb_symbols(d, &syms, &mut tables, last, &mut s.glyphs, &mut s.budget)?;
        s.segments.push(JbSegment {
            number,
            result: JbResult::Dict(made),
        });
        return Ok(());
    }
    let text = kind == 4 || kind == 6 || kind == 7;
    let halftone = kind == 20 || kind == 22 || kind == 23;
    let generic = kind == 36 || kind == 38 || kind == 39;
    let refinement = kind == 40 || kind == 42 || kind == 43;
    if !text && !halftone && !generic && !refinement {
        return Ok(());
    }
    let mut p: u64 = 0;
    let w = jb_bits(d, &mut p, 32)?;
    let mut h = jb_bits(d, &mut p, 32)?;
    let x = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let y = jb_bits(d, &mut p, 32)? as u32 as i32 as i64;
    let op = (jb_bits(d, &mut p, 8)? & 7) as u32;
    if let Some(n) = rows {
        h = h.min(n);
    }
    let hold = kind == 4 || kind == 20 || kind == 36 || kind == 40;
    if !hold && !s.started {
        return Err(JbError);
    }
    if generic && !hold && y >= 0 {
        h = h.min(s.page.h - (y as u64).min(s.page.h));
    }
    let mut out = jb_bitmap(w, h, &mut s.budget)?;
    let body = &d[17..];
    if text {
        jb_text_region(body, &syms, &mut tables, &s.glyphs, &mut out, &mut s.budget)?;
    } else if halftone {
        let Some(i) = pats else {
            return Err(JbError);
        };
        if let JbResult::Patterns(ids) = &s.segments[i].result {
            jb_halftone(body, ids, &s.glyphs, &mut out, &mut s.budget)?;
        }
    } else if generic {
        let flags = jb_bits(d, &mut p, 8)?;
        let template = flags >> 1 & 3;
        if flags & 1 != 0 {
            jb_mmr(body, 1, &mut out);
        } else {
            if template == 0 && flags & 0x10 != 0 {
                return Err(JbError);
            }
            let n = JB_TEMPLATES[template as usize].count;
            let at = jb_at_pixels(body, 1, n)?;
            let mut m = jb_mq_new(body, 1 + n * 2);
            let mut cx = vec![0u8; 65536];
            jb_generic(
                &mut m,
                body,
                &mut cx,
                &mut out,
                template,
                at,
                flags & 8 != 0,
                None,
            )?;
        }
    } else {
        let flags = jb_bits(d, &mut p, 8)?;
        let small = flags & 1 != 0;
        let mut at = [0i64; 8];
        if !small {
            at = jb_at_pixels(body, 1, 2)?;
        }
        let mut m = jb_mq_new(body, if small { 1 } else { 5 });
        let mut cx = vec![0u8; 8192];
        let mut base = jb_blank();
        if picture.is_none() {
            if !s.started {
                return Err(JbError);
            }
            base = jb_bitmap(w, h, &mut s.budget)?;
            jb_compose(&mut base, &s.page, -x, -y, 4);
        }
        let from = match picture {
            Some(i) => match &s.segments[i].result {
                JbResult::Picture(b) => b,
                _ => &base,
            },
            None => &base,
        };
        jb_refine(
            &mut m,
            body,
            &mut cx,
            &mut out,
            from,
            0,
            0,
            small,
            at,
            flags & 2 != 0,
        )?;
    }
    if hold {
        s.segments.push(JbSegment {
            number,
            result: JbResult::Picture(out),
        });
    } else {
        jb_charge(&mut s.budget, out.stride * out.h)?;
        jb_compose(&mut s.page, &out, x, y, op);
        s.drawn = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// want is the FNV-1a hash of the expected output rows.
    struct JbCase {
        name: &'static str,
        w: u64,
        h: u64,
        want: u64,
        data: &'static str,
        globals: &'static str,
    }

    fn jb_nibble(c: u8) -> u8 {
        if c >= 97 {
            c - 87
        } else {
            c - 48
        }
    }

    fn jb_hex(s: &str) -> Vec<u8> {
        let s = s.as_bytes();
        (0..s.len() / 2)
            .map(|i| jb_nibble(s[i * 2]) << 4 | jb_nibble(s[i * 2 + 1]))
            .collect()
    }

    fn jb_hash(d: &[u8]) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for &c in d {
            h = (h ^ c as u64).wrapping_mul(0x100000001b3);
        }
        h
    }

    fn jb_cases() -> Vec<JbCase> {
        vec![
            JbCase { name: "gen0_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001e00000007000000030000000000000000000003fffdff02fefefe6ec3ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen1_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001800000007000000030000000000000000000203ff6ec3ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen2_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001800000007000000030000000000000000000402ff6f63ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen3_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001800000007000000030000000000000000000602ff6f67ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen0tp_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001d00000007000000030000000000000000000803fffdff02fefefe88ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen1tp_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001700000007000000030000000000000000000a03ff88ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen2tp_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001700000007000000030000000000000000000c02ff88ffac0000006331000100000000", globals: "" },
            JbCase { name: "gen3tp_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001700000007000000030000000000000000000e02ff88ffac0000006331000100000000", globals: "" },
            JbCase { name: "at0False_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "000000003000010000001300000007000000030000000000000000000000000000012600010000001e000000070000000300000000000000000000fb0004fdf7fe06ff6e97ffac0000006331000100000000", globals: "" },
            JbCase { name: "mmr_7", w: 7, h: 3, want: 0xeaf3e41bdcf33676, data: "00000000300001000000130000000700000003000000000000000000000000000001260001000000160000000700000003000000000000000000015f0010010000006331000100000000", globals: "" },
            JbCase { name: "op30", w: 80, h: 50, want: 0xce20843a58c6cadb, data: "00000000300001000000130000005000000032000000000000000000000000000001260001000000d400000046000000280000000300000002030003fffdff02fefefe9074eb407c6dc5ea39b7ff0bfadc4b27e82d672e62942ac0192ea6b7c5863998f59142a8b4a47cd886d02fb3c2b0cd13cad681b7a49f53ce64741932b2c82a56c7f97b2180ab1305b5a9427748533499bb43ae98a4e24a542bc7d9692767ff7e1b4113e97985a96e152511dae16850d9ae769553f81025a6afa1584ed985529f8d277e654dd517c005a3a764d6ee6ccc3cdff34adee4a24a64451a9fce2ce269349b7e2c1729a6179fb6380d28b8187888145acf3a9be072ffac000000022700010000005f0000002d0000001e0000002600000019030602ffa157d3df73640d84be8e0547e0878aaaccbbf0342320ba6b693aabc81d417c9a5bce90df50ac61f16e89366d3a864eba9e1bf78f1b204629997031ac814c4a3bd850eba0e1d1529b3fffac0000006331000100000000", globals: "" },
            JbCase { name: "unknown", w: 40, h: 16, want: 0x5bc7def4e7cbef6e, data: "00000000300001000000130000002800000010000000000000000000000000000001260001ffffffff00000028000000100000000000000000000003fffdff02fefefe8835b31590aa85acfda5dbd1ca802b96a7e9c6a3f26399b0281a9633d743430b44a50f0b583dfcfc4cd267da2e93667fffac000000100000006331000100000000", globals: "" },
            JbCase { name: "stripe", w: 40, h: 32, want: 0x79fdafa74466e0b8, data: "000000003000010000001300000028ffffffff0000000000000000008010000000012600010000004c00000028000000100000000000000000000003fffdff02fefefe8835b31590aa85acfda5dbd1ca802b96a7e9c6a3f26399b0281a9633d743430b44a50f0b583dfcfc4cd267da2e93667fffac00000002320001000000040000000f000000032600010000004b00000028000000100000000000000010000003fffdff02fefefe963f614821bcfdb1d29bb365cc816551cca11e51010fedcd411ce0189ab2c889f237026eb06bb98c59da9a82d7ab1fffac00000004320001000000040000001f0000006331000100000000", globals: "" },
            JbCase { name: "ref01-1zero", w: 50, h: 30, want: 0x2880f58b9f4b81b4, data: "0000000030000100000013000000320000001e0000000000000000000000000000012600010000007c000000320000001e0000000000000000000003fffdff02fefefe99735d94d46eae4573771ed3989e4b968481360954122ee54aec2bb2bf0b98e2a35781c253ec1fbb8ebb29f707ee1d7b61700172ab34f350f28d5fba174b3cf0efb9a819614093d9f9369ca889021070e59a18fb31e72780ec36fa859c2eeddfffac000000022a00010000007c000000320000001e00000000000000000402ffffffffa18ba570c00ae9923e0f380bcaa3dfacdc1897555dc2c1350ba01ad0cf27ca08c195f9a75dd08aae50c366cb88671c69c720f569049d64b8bc3f5ef78bf4ad3d2a7a00e3a0cfd99afeee0434809e24274ca1070f9bd443580cb3767137aee96d1f006120ffac0000006331000100000000", globals: "" },
            JbCase { name: "ref00-1", w: 50, h: 30, want: 0x6fa6c1c8742a6884, data: "0000000030000100000013000000320000001e00000000000000000000000000000124000100000076000000320000001e0000000000000000000003fffdff02fefefe8e901ed158a00a280f35ad3e27804294d6ee653df23a2186d8fd199c4a62c3857369db9858711de169065abbb9f39ee1711e58785041d752bae6e19a6cf9951fc9247144dd40f5a4dc45fc136617fcaf2fd48549594ab0c375c7ffac000000022a20010100000076000000320000001e00000000000000000000ffffffffa5916f1d05222e8052d0c1d3824b8d286f98173017e970fc4e4a3c589f95cca455fdaf9d68b64a424add456762113d1386c88f069a5b4a0ccada6c81250ae53b0adce2a152af0a0a4620d3e17eca459a229076f206708edfc280a5116686ffac0000006331000100000000", globals: "" },
            JbCase { name: "textA1g", w: 120, h: 70, want: 0x69657cd26f1360eb, data: "0000000030000100000013000000780000004600000000000000000000000000000306200101000000350000006e0000003c0000000400000003000494000000155efab1c7b1fe04eb9316e778024a85790f4f3934013beacc779594e7ffac0000006331000100000000", globals: "000000010000000000002c000003fffdff02fefefe0000000400000005554dc63e335d5b2c2adec9f22cf67765d77d6a1ce78e4fa1ffac" },
            JbCase { name: "textA2ref", w: 120, h: 70, want: 0x7000657dfb8a3ceb, data: "000000003000010000001300000078000000460000000000000000000000000000010000010000003e0c0002ff000000080000000a4fd3bf6aa0c1ff643da747870ee82b65245bbe1975f618ae92102dfa696fab682a67125b68e57f1f824695b99938663fffac0000000307200101000000a60000006e0000003c00000004000000030079a2ffffffff0000001b5f24fa2ffb29111f031318a4e9684383383932cfb796da48b75d46fc2fc60f9c6cfe2df549e2323cebc5ec17ec6894ff3cd3832c6842438c014b05ae6014bdb5b84adc85958b13c5ced6186c5d7f58e501867d0145492b06f8cb1e5754772f054ebda168447df82ffad282c5a6f9eb4b4113b9cb9e08b120f6af7631320a110c24b96064320e4945efffac0000006331000100000000", globals: "" },
            JbCase { name: "textA7g", w: 120, h: 70, want: 0x857c8bb74ca1be7d, data: "0000000030000100000013000000780000004600000000000000000000000000000306200101000000570000006e0000003c00000004000000030078700000003567939678e5ad39ec445948bf4599a91d0a08d96e97450d525483a8272edb48ba79df8ba84e9e2ef5185bee5061422873a45c0469ebc021c2eb633d603752ffac0000006331000100000000", globals: "000000010000000000002c080002ff0000000700000009501c1d9daf45fe21f6ded3e99f4202cf8a4b148a922e0abfd7f9fe2bd847ffac" },
            JbCase { name: "textH0", w: 120, h: 70, want: 0xa1efa6a03097ad45, data: "000000003000010000001300000078000000460000000000000000000000000000010000010000001e00150000000200000002e7c38fc0204000400040084000400040000000800000000307200101000000560000006e0000003c0000000400000003000d851555000000220200000000000000000000000000000020002d1c0dd17df808db3ba4828563a01161d5655ea996093afa86d9c6ba6658be840683bd632d19961fa02c080000006331000100000000", globals: "" },
            JbCase { name: "textH2ref", w: 120, h: 70, want: 0x2c47e13af57e4671, data: "000000003000010000001300000078000000460000000000000000000000000000010000010000002000110000000200000002e7d7fbefe000026000600060006000600060006000800000000307200101000001480000006e0000003c000000040000000300f82b15610000003a0200000000000000000000000000000020004b42cdc1c04feb5bb9c7ffac84f76d30285546d7ffac8046f248303fffac8968a515851fffac884f2d6e9748fe13ffac0bb2c300803a9e43ffac8533330a3b767fffac379b3460b3ffac86f997068fffac79676e8062b1243fdd986039fbbb7fffac7961689d1376a1c061af4ea57fffacf975294001809fffac0724c2004837ffaceb9cb0d7cdddb1004e1ea71d3d3fffac8611219636881aa82911e5908051dfffac30cb3344d49a6058e30a81ffac0108159da0b43680f2686030ffac72c8f330400104ffacd141689fbbb870301303fc1dffacd732ce40a25d2940b12177ffac3b6a188d8b8619ffaceaf35460adffacd4e66080338fffac56588976054fec7fffac82b354c08926b097ffac89b9b694745a2fffacf9cead31f3900000006331000100000000", globals: "" },
            JbCase { name: "aggA1", w: 120, h: 70, want: 0xa859b30b7e3b73db, data: "000000003000010000001300000078000000460000000000000000000000000000010000010000002f000003fffdff02fefefe00000004000000064d3f823bfc1b315dc69d4378c897bf791137910ab94279fd1b7026ffac00000002002001010000007c100203fffdff02fefefe00000003000000074d1ee49e78a0f03470bb7709e5b81d5805c4ff5ac7659dcee3771557133c4255e2a20bf099b62133db52717d74aedcb06c310862d8b142f9397679d7c64d64b9f43578fc2035651a37057f7672d3eb36d853b1168135b5fd7c669c1c0278396e0997c48111bf417fffac0000012c0640000100020100000048000000780000004600000000000000000000100000002860b3e11276a21dd25df9d74d588abdbafd50166fc8d2c160b86c191f678d017b6cd93471f9f1e3d2654fd1e205825bffac0000006331000100000000", globals: "" },
            JbCase { name: "aggH1", w: 120, h: 70, want: 0x4bc3bb8ec30ee2b2, data: "000000003000010000001300000078000000460000000000000000000000000000010000010000002f00010000000500000006e5c78f0fd027f9b523d8f7e3e0ba71fd00ccd44251c8e8da8fdd7f300bfe828f9b5000424000000002002001010000005f10030000000700000007e7c424a47ceffface82002080a7fb885ad20ddcbffacc36015110bb7350043b31fe85567fface83332904d3fffac7fb88d008080ea8cd690bb3effac7f71085a5083c9c2ffacc12830e7fe1c5fffacfc41084240840000012c064000010002010000006d00000078000000460000000000000000000011154000000028000002000000000000000000000000002001d86024f0411164ae80226814b10f103105f010d6e028416e00c94aa0c13503a1340498248216801340f88a1746d0d8043c22c21917c534060d17a20138022410c0420000006331000100000000", globals: "" },
            JbCase { name: "retain1", w: 120, h: 70, want: 0x4ef7dff7e3ca3bd0, data: "0000000030000100000013000000780000004600000000000000000000000000000100000100000027060003ff0000000500000006528efd4e613a7a2c4f43a928e2d58934df3bd1142c5cf3ed7fffac000000020020010100000031050003ff00000009000000074d2db66c4e1233d40639aa20505ad7d9aca6a926d8303ecc1f98181246b7d67449a19fffac00000003062002010000004f00000078000000460000000000000000000010000000288bbdb84b2a58366518b092e22cb4789a6743fe80a1ff21c6487fa11edb8b74d6b1ed1f4894dff3407d7d0ece0b3057ac1643e574dddfffac0000006331000100000000", globals: "" },
            JbCase { name: "custom", w: 120, h: 70, want: 0x35ec88fb079b6e2, data: "000000003000010000001300000078000000460000000000000000000000000000013500010000000e270000000000000014242cda2a8000000002002001010000003c000d00000009000000091e3737e984a442e4e8797cbc3cae5c2fc000000c08000c00001c000000000000040000000000ae77e7e66a4d50c67cbc024000000003062002010000006b000000780000004600000000000000000000111540000000280020020000000000000000000000000020051a00ce84dd35a034b406e80425fc4c13e28a101110cd3e0aba4ba033a037e3613431a065523a6c14c35425b00a9849d24a9a00474bd2202a0342da07644485200000006331000100000000", globals: "" },
            JbCase { name: "half1", w: 100, h: 70, want: 0x6578748e879d1947, data: "000000003000010000001300000064000000460000000000000000000000000000011000010000000f020605000000016d4d83d3c37fffac00000002162001010000003c0000005a0000003c0000000500000007001a0000000e0000000cfffffa24000007d00500024d332f055ad44368dded1a5f34c0271969b061ff7fffac0000006331000100000000", globals: "" },
            JbCase { name: "half3", w: 100, h: 70, want: 0xdf64bf07501f5f51, data: "0000000030000100000013000000640000004600000000000000000000000000000110000100000014010605000000013ee8ab8850450e12e38008008000000002162001010000005b0000005a0000003c000000050000000700310000000e0000000cfffffa24000007d00500024d23a388104a911d02042104ed84ba04111d040aa92b492b64734b760812dade12a08208135d51509b04902049020952485d800800800000006331000100000000", globals: "" },
        ]
    }

    #[test]
    fn jbig2_arithmetic_decoder_follows_the_t88_annex_h_sequence() {
        let d = jb_hex("84c73bfce1a1430402200000410dbb86f4317fff88ff37471adb6adfffac");
        let mut m = jb_mq_new(&d, 0);
        let mut cx = [0u8];
        let got: Vec<u8> = (0..32)
            .map(|_| {
                let mut v: u32 = 0;
                for _ in 0..8 {
                    v = v << 1 | jb_mq_bit(&mut m, &d, &mut cx, 0);
                }
                v as u8
            })
            .collect();
        assert_eq!(
            got,
            jb_hex("00020051000000c00352872aaaaaaaaa82c02000fcd79ef6bf7fed904f46a3bf")
        );
    }

    #[test]
    fn jbig2_regions_dictionaries_and_halftones_decode() {
        for c in jb_cases() {
            let out = jbig2_decode(&jb_hex(c.data), &jb_hex(c.globals), c.w, c.h);
            assert_eq!(jb_hash(&out), c.want, "{}", c.name);
        }
    }

    #[test]
    fn jbig2_output_is_inverted_and_padded_with_white() {
        assert_eq!(
            jbig2_decode(&jb_hex(jb_cases()[0].data), &[], 7, 3),
            [0xFD, 0xFD, 0xFD]
        );
    }

    #[test]
    fn jbig2_crops_and_pads_to_the_asked_size() {
        let d = jb_hex(jb_cases()[0].data);
        let exact = jbig2_decode(&d, &[], 7, 3);
        let wide = jbig2_decode(&d, &[], 20, 5);
        assert_eq!(wide.len(), 15);
        assert!(wide[0] == exact[0] && wide[1] == 0xFF && wide[3] == exact[1] && wide[14] == 0xFF);
        assert_eq!(jbig2_decode(&d, &[], 7, 1), [exact[0]]);
    }

    #[test]
    fn jbig2_damaged_input_never_traps() {
        let mut noise: u32 = 7;
        for c in jb_cases() {
            let d = jb_hex(c.data);
            let g = jb_hex(c.globals);
            let n = ((c.w + 7) / 8 * c.h) as usize;
            for i in 0..d.len() {
                if i % 5 != 0 && i > 40 {
                    continue;
                }
                let cut = jbig2_decode(&d[0..i], &g, c.w, c.h).len();
                assert!(cut == 0 || cut == n);
                let mut bad = d.clone();
                noise = (noise * 1103 + 12345) % 65521;
                bad[i] = (noise & 0xFF) as u8;
                let hit = jbig2_decode(&bad, &g, c.w, c.h).len();
                assert!(hit == 0 || hit == n);
            }
        }
    }

    #[test]
    fn jbig2_refuses_empty_garbage_and_oversized_input() {
        assert_eq!(jbig2_decode(&[], &[], 8, 8).len(), 0);
        assert_eq!(jbig2_decode(&[0xFFu8; 300], &[0u8; 9], 8, 8).len(), 0);
        assert_eq!(
            jbig2_decode(&jb_hex(jb_cases()[0].data), &[], u64::MAX, 2).len(),
            0
        );
        assert_eq!(
            jbig2_decode(
                &jb_hex("00000000300001000000137fffffff7fffffff0000000000000000000000"),
                &[],
                8,
                8
            )
            .len(),
            0
        );
    }
}
