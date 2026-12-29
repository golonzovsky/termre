//! CCITT Group 3 and Group 4 fax decoding.

use std::mem::swap;

#[derive(Clone, Copy, Debug)]
pub struct CcittParams {
    pub k: i64,
    pub columns: u64,
    pub rows: u64,
    pub black_is_1: bool,
    pub byte_align: bool,
    pub end_of_line: bool,
    pub end_of_block: bool,
}

impl Default for CcittParams {
    fn default() -> Self {
        CcittParams {
            k: 0,
            columns: 1728,
            rows: 0,
            black_is_1: false,
            byte_align: false,
            end_of_line: false,
            end_of_block: true,
        }
    }
}

// Runs 0..63, then 64..1728 in steps of 64.
const FAX_WHITE: &str = "00110101 000111 0111 1000 1011 1100 1110 1111 10011 10100 00111 01000 001000 000011 110100 110101 101010 101011 0100111 0001100 0001000 0010111 0000011 0000100 0101000 0101011 0010011 0100100 0011000 00000010 00000011 00011010 00011011 00010010 00010011 00010100 00010101 00010110 00010111 00101000 00101001 00101010 00101011 00101100 00101101 00000100 00000101 00001010 00001011 01010010 01010011 01010100 01010101 00100100 00100101 01011000 01011001 01011010 01011011 01001010 01001011 00110010 00110011 00110100 11011 10010 010111 0110111 00110110 00110111 01100100 01100101 01101000 01100111 011001100 011001101 011010010 011010011 011010100 011010101 011010110 011010111 011011000 011011001 011011010 011011011 010011000 010011001 010011010 011000 010011011";
const FAX_BLACK: &str = "0000110111 010 11 10 011 0011 0010 00011 000101 000100 0000100 0000101 0000111 00000100 00000111 000011000 0000010111 0000011000 0000001000 00001100111 00001101000 00001101100 00000110111 00000101000 00000010111 00000011000 000011001010 000011001011 000011001100 000011001101 000001101000 000001101001 000001101010 000001101011 000011010010 000011010011 000011010100 000011010101 000011010110 000011010111 000001101100 000001101101 000011011010 000011011011 000001010100 000001010101 000001010110 000001010111 000001100100 000001100101 000001010010 000001010011 000000100100 000000110111 000000111000 000000100111 000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 000001100110 000001100111 0000001111 000011001000 000011001001 000001011011 000000110011 000000110100 000000110101 0000001101100 0000001101101 0000001001010 0000001001011 0000001001100 0000001001101 0000001110010 0000001110011 0000001110100 0000001110101 0000001110110 0000001110111 0000001010010 0000001010011 0000001010100 0000001010101 0000001011010 0000001011011 0000001100100 0000001100101";
// Runs 1792..2560, either colour.
const FAX_LONG: &str = "00000001000 00000001100 00000001101 000000010010 000000010011 000000010100 000000010101 000000010110 000000010111 000000011100 000000011101 000000011110 000000011111";
// VL3 VL2 VL1 V0 VR1 VR2 VR3 pass horizontal.
const FAX_MODES: &str = "0000010 000010 010 1 011 000011 0000011 0001 001";
const FAX_PASS: u64 = 7;
const FAX_HORIZ: u64 = 8;
const FAX_MAX_OUT: u64 = 268435456;

/// Every `bits`-bit window that starts with code i maps to value(i) << 4 | code length; 0 marks an invalid code.
fn fax_codes(t: &mut [u16], codes: &str, bits: u64, first: u64) {
    let s = codes.as_bytes();
    let mut i = first;
    let mut code: u64 = 0;
    let mut len: u64 = 0;
    for at in 0..=s.len() {
        if at < s.len() && s[at] != b' ' {
            code = code << 1 | (s[at] - b'0') as u64;
            len += 1;
            continue;
        }
        let v = if i < 64 { i } else { (i - 63) * 64 };
        let from = code << (bits - len);
        for j in from..from + (1u64 << (bits - len)) {
            t[j as usize] = (v << 4 | len) as u16;
        }
        i += 1;
        code = 0;
        len = 0;
    }
}

fn fax_runs(codes: &str) -> Vec<u16> {
    let mut t = vec![0u16; 8192];
    fax_codes(&mut t, codes, 13, 0);
    fax_codes(&mut t, FAX_LONG, 13, 91);
    t
}

/// The 13 bits at bit `pos`, zero-extended past the end.
#[inline]
fn fax_peek(d: &[u8], pos: u64) -> u64 {
    let i = (pos >> 3) as usize;
    let mut w: u64 = 0;
    if i + 2 < d.len() {
        w = (d[i] as u64) << 16 | (d[i + 1] as u64) << 8 | d[i + 2] as u64;
    } else {
        if i < d.len() {
            w = (d[i] as u64) << 16;
        }
        if i + 1 < d.len() {
            w |= (d[i + 1] as u64) << 8;
        }
    }
    w >> (11 - (pos & 7)) & 8191
}

/// Make-up codes and their terminating code. On a bad or overlong run `ok` turns false and the valid part is returned.
fn fax_run(
    d: &[u8],
    white: &[u16],
    black: &[u16],
    dark: bool,
    pos: &mut u64,
    room: u64,
    ok: &mut bool,
) -> u64 {
    let mut total: u64 = 0;
    loop {
        let k = fax_peek(d, *pos) as usize;
        let e = (if dark { black[k] } else { white[k] }) as u64;
        let r = e >> 4;
        if e == 0 || total + r > room {
            *ok = false;
            return total;
        }
        *pos += e & 15;
        total += r;
        if r < 64 {
            return total;
        }
    }
}

/// Records a colour change; two at one place cancel out, so positions stay strictly increasing and parity stays the colour.
#[inline]
fn fax_turn(cur: &mut Vec<u64>, at: u64) {
    if cur.last() == Some(&at) {
        cur.pop();
    } else {
        cur.push(at);
    }
}

fn fax_black(row: &mut [u8], x0: u64, x1: u64, one: bool) {
    let b0 = (x0 >> 3) as usize;
    let b1 = ((x1 - 1) >> 3) as usize;
    let head = 255u64 >> (x0 & 7);
    let tail = 255u64 << (7 - ((x1 - 1) & 7)) & 255;
    let flip: u8 = if one { 0 } else { 255 };
    if b0 == b1 {
        row[b0] ^= (head & tail) as u8;
        return;
    }
    row[b0] ^= head as u8;
    for b in &mut row[b0 + 1..b1] {
        *b = 255 ^ flip;
    }
    row[b1] ^= tail as u8;
}

/// Rows of ceil(columns/8) bytes, most significant bit first. With `black_is_1` false a 0 bit is black.
/// `rows` ends decoding only without `end_of_block`; otherwise it is the least number of rows returned.
pub fn ccitt_decode(d: &[u8], p: CcittParams) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let cols = p.columns;
    if cols == 0 || cols > FAX_MAX_OUT {
        return out;
    }
    let stride = (cols + 7) / 8;
    let paper: u8 = if p.black_is_1 { 0 } else { 255 };
    let bits = d.len() as u64 * 8;
    let white = fax_runs(FAX_WHITE);
    let black = fax_runs(FAX_BLACK);
    let mut modes = vec![0u16; 128];
    fax_codes(&mut modes, FAX_MODES, 7, 0);
    let max_rows = FAX_MAX_OUT / stride;
    let eols_at_end: u64 = if p.k < 0 { 2 } else { 6 };
    let mut above: Vec<u64> = vec![cols, cols, cols, cols];
    let mut cur: Vec<u64> = Vec::new();
    let mut pos: u64 = 0;
    let mut done: u64 = 0;
    let mut ok = true;
    if p.end_of_line {
        let mut at: u64 = 0;
        while at < bits && fax_peek(d, at) >> 1 != 1 {
            at += 1;
        }
        if at < bits {
            pos = at;
        }
    }
    while ok && done < max_rows && (p.end_of_block || p.rows == 0 || done < p.rows) {
        let mut eols: u64 = 0;
        let mut two_d = p.k < 0;
        while pos < bits && eols < eols_at_end {
            let w = fax_peek(d, pos) >> 1;
            if w > 1 {
                break;
            }
            if w == 0 {
                pos += 1;
                continue;
            }
            pos += 12;
            eols += 1;
            if p.k > 0 {
                two_d = fax_peek(d, pos) >> 12 == 0;
                pos += 1;
            }
        }
        if pos >= bits || eols == eols_at_end {
            break;
        }
        if p.k > 0 && eols == 0 {
            two_d = fax_peek(d, pos) >> 12 == 0;
            pos += 1;
        }
        cur.clear();
        // The first a0 lies just left of the row, so a change at column 0 still counts as being to its right.
        let mut a0: u64 = 0;
        let mut begun = false;
        let mut bi: usize = 0;
        while a0 < cols {
            let dark = cur.len() & 1 == 1;
            let w = fax_peek(d, pos);
            if w >> 1 == 0 {
                pos += 1;
                if pos >= bits {
                    break;
                }
                continue;
            }
            if w >> 1 == 1 {
                break;
            }
            if !two_d {
                a0 += fax_run(d, &white, &black, dark, &mut pos, cols - a0, &mut ok);
                fax_turn(&mut cur, a0);
                if !ok {
                    break;
                }
                continue;
            }
            let e = modes[(w >> 6) as usize] as u64;
            if e == 0 {
                ok = false;
                break;
            }
            pos += e & 15;
            let mode = e >> 4;
            if mode == FAX_HORIZ {
                a0 += fax_run(d, &white, &black, dark, &mut pos, cols - a0, &mut ok);
                fax_turn(&mut cur, a0);
                if !ok {
                    break;
                }
                a0 += fax_run(d, &white, &black, !dark, &mut pos, cols - a0, &mut ok);
                fax_turn(&mut cur, a0);
                if !ok {
                    break;
                }
                begun = true;
                continue;
            }
            while above[bi] < cols && (above[bi] < a0 || begun && above[bi] == a0) {
                bi += 2;
            }
            let b1 = above[bi];
            if mode == FAX_PASS {
                a0 = above[bi + 1];
            } else {
                let a1 = ((b1 + mode).max(3) - 3).min(cols);
                if a1 < a0 {
                    ok = false;
                    break;
                }
                a0 = a1;
                fax_turn(&mut cur, a0);
                bi = if mode < 3 && bi > 0 { bi - 1 } else { bi + 1 };
            }
            begun = true;
        }
        if a0 == 0 && (ok || pos >= bits) {
            continue;
        }
        if a0 < cols && cur.len() & 1 == 1 {
            fax_turn(&mut cur, a0);
        }
        for _ in 0..4 {
            cur.push(cols);
        }
        let base = out.len();
        out.resize(base + stride as usize, paper);
        let mut i = 0;
        while cur[i] < cols {
            fax_black(
                &mut out[base..base + stride as usize],
                cur[i],
                cur[i + 1],
                p.black_is_1,
            );
            i += 2;
        }
        swap(&mut above, &mut cur);
        done += 1;
        if p.byte_align && !p.end_of_line {
            pos = (pos + 7) / 8 * 8;
        }
    }
    let want = p.rows.min(max_rows);
    if done < want {
        out.resize((want * stride) as usize, paper);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t_picture() -> Vec<u8> {
        vec![
            0, 0, 0, 30, 3, 16, 14, 7, 16, 254, 0, 16, 255, 255, 240, 0, 32, 0,
        ]
    }

    #[test]
    fn ccitt_group_4() {
        let d = [152u8, 103, 245, 117, 201, 168, 199, 140, 157, 64, 4, 0, 64];
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    k: -1,
                    columns: 20,
                    black_is_1: true,
                    ..Default::default()
                }
            ),
            t_picture()
        );
    }

    #[test]
    fn ccitt_group_4_without_an_end_marker_stops_at_rows() {
        let d = [152u8, 103, 245, 117, 201, 168, 199, 140, 157, 64, 153, 153];
        let p = CcittParams {
            k: -1,
            rows: 6,
            end_of_block: false,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_group_4_byte_aligned() {
        let d = [
            128u8, 48, 207, 234, 117, 192, 38, 163, 28, 140, 39, 80, 0, 16, 1,
        ];
        let p = CcittParams {
            k: -1,
            byte_align: true,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_group_3_one_dimensional() {
        let d = [
            17u8, 15, 248, 87, 117, 8, 212, 100, 35, 80, 208, 117, 64, 1, 0, 16, 1, 0, 16, 1, 0, 16,
        ];
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    columns: 20,
                    black_is_1: true,
                    ..Default::default()
                }
            ),
            t_picture()
        );
    }

    #[test]
    fn ccitt_group_3_one_dimensional_with_fill_and_end_of_line_codes() {
        let d = [
            0u8, 0, 136, 0, 0, 195, 254, 16, 0, 6, 238, 161, 0, 0, 77, 70, 66, 0, 0, 154, 134, 128,
            0, 9, 213, 0, 4, 0, 64, 4, 0, 64, 4, 0, 64,
        ];
        let p = CcittParams {
            end_of_line: true,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_group_3_one_dimensional_byte_aligned() {
        let d = [
            16u8, 135, 252, 32, 187, 168, 64, 53, 25, 8, 53, 13, 0, 58, 160,
        ];
        let p = CcittParams {
            rows: 6,
            byte_align: true,
            end_of_block: false,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_group_3_mixed() {
        let d = [
            0u8, 24, 128, 1, 24, 103, 245, 0, 19, 174, 0, 34, 106, 49, 192, 6, 106, 26, 0, 4, 78,
            160, 3, 0, 24, 0, 192, 6, 0, 48, 1, 128,
        ];
        let p = CcittParams {
            k: 4,
            end_of_line: true,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_group_3_mixed_without_end_of_line_codes() {
        let d = [
            136u8, 24, 103, 245, 221, 212, 33, 53, 24, 243, 80, 208, 39, 80,
        ];
        let p = CcittParams {
            k: 2,
            rows: 6,
            end_of_block: false,
            columns: 20,
            black_is_1: true,
            ..Default::default()
        };
        assert_eq!(ccitt_decode(&d, p), t_picture());
    }

    #[test]
    fn ccitt_long_runs() {
        let d = [
            152u8, 15, 128, 248, 30, 27, 204, 0, 64, 4, 0, 64, 4, 0, 64, 4,
        ];
        let mut want = vec![255u8; 650];
        want[0] = 0;
        want[649] = 0;
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    columns: 5200,
                    black_is_1: true,
                    ..Default::default()
                }
            ),
            want
        );
        for b in want.iter_mut() {
            *b = 255 ^ *b;
        }
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    columns: 5200,
                    ..Default::default()
                }
            ),
            want
        );
    }

    #[test]
    fn ccitt_a_cut_stream_keeps_its_good_rows_and_pads_with_white() {
        let d = [152u8, 103, 245, 117, 201, 168, 199, 140, 157, 64, 4, 0, 64];
        let whole = t_picture();
        for n in 0..=d.len() {
            let p = CcittParams {
                k: -1,
                rows: 6,
                columns: 20,
                black_is_1: true,
                ..Default::default()
            };
            let got = ccitt_decode(&d[0..n], p);
            assert_eq!(got.len(), 18);
            if n >= 5 {
                assert_eq!(got[0..6], whole[0..6]);
            }
        }
        assert_eq!(
            ccitt_decode(
                &[],
                CcittParams {
                    rows: 2,
                    columns: 9,
                    ..Default::default()
                }
            ),
            [255u8, 255, 255, 255]
        );
    }

    #[test]
    fn ccitt_garbage_never_traps() {
        for seed in 0..4u64 {
            let mut x: u64 = seed * 7919 + 1;
            for round in 0u64..400 {
                let mut d: Vec<u8> = Vec::new();
                for _ in 0..round % 90 {
                    x = (x * 1103515245 + 12345) % 2147483648;
                    d.push((x >> 16 & if round % 3 == 0 { 17 } else { 255 }) as u8);
                }
                let columns = [1u64, 7, 8, 33, 1728, 5000][(round % 6) as usize];
                let rows = round % 4;
                let p = CcittParams {
                    k: (round % 3) as i64 - 1,
                    columns,
                    rows,
                    black_is_1: false,
                    byte_align: round % 5 == 0,
                    end_of_line: round % 7 == 0,
                    end_of_block: round % 2 == 0,
                };
                let n = ccitt_decode(&d, p).len() as u64;
                assert!(n % ((columns + 7) / 8) == 0 && n >= rows * ((columns + 7) / 8));
            }
        }
    }

    #[test]
    fn ccitt_absurd_sizes_are_bounded() {
        let d = vec![255u8; 64];
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    k: -1,
                    columns: 0,
                    rows: 5,
                    ..Default::default()
                }
            )
            .len(),
            0
        );
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    k: -1,
                    columns: u64::MAX,
                    rows: u64::MAX,
                    ..Default::default()
                }
            )
            .len(),
            0
        );
        assert_eq!(
            ccitt_decode(
                &d,
                CcittParams {
                    k: -1,
                    columns: 8,
                    rows: u64::MAX,
                    ..Default::default()
                }
            )
            .len() as u64,
            FAX_MAX_OUT
        );
        assert!(
            ccitt_decode(
                &d,
                CcittParams {
                    k: i64::MIN,
                    columns: 200000000,
                    ..Default::default()
                }
            )
            .len() as u64
                <= FAX_MAX_OUT
        );
    }
}
