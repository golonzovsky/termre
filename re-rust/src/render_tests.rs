//! The interpreter's tests: pages of one content stream built in memory, drawn, and read back pixel by pixel.
use crate::doc::tests::{page_pdf, page_pdf_of, page_pdf_with, stream_of};
use crate::doc::Pdf;
use crate::image::{cs_simple, decode_picture, ink_word, reduction, samples_rgba, Pix};
use crate::render::{
    render_page, render_region, source_key, Cache, Kept, Shot, Source, GAP_CLIP, GAP_FONT, GAP_GROUP, GAP_IMAGE, GAP_TILING, KEPT_PIXELS, SOURCE_PIXELS,
};

const WHITE: u32 = 0xFFFF_FFFF;
const BLACK: u32 = 0xFF00_0000;
const RED: u32 = 0xFF00_00FF;
const GREEN: u32 = 0xFF00_FF00;
const BLUE: u32 = 0xFFFF_0000;

/// The first page of `pdf` at a zoom of 1, drawn with nothing kept from before.
fn drawn(pdf: Vec<u8>) -> Shot {
    let p = Pdf::open(pdf).unwrap();
    let shot = render_page(&p, &mut Cache::new(), 0, 1.0).unwrap();
    shot
}

/// An image object of `w` by `h` samples given as hex digits; `kind` is the rest of its dictionary.
fn hex_image(w: u64, h: u64, kind: &str, hex: &str) -> String {
    format!(
        "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} {kind} /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream",
        hex.len() + 1
    )
}

/// Small shapes all over a page of 200.25 by 300.25 points, inside a clip the size of the page. Lengths are quarter
/// points, so that every number stays exact at a zoom of 1.5 and no shape is larger than the margin drawn around a part.
fn dotted_page() -> String {
    let mut s = String::from("0.25 0 0 0.25 0 0 cm\n0 0 801 1201 re W n\n0.2 0.4 0.6 rg\n0.6 0.1 0.1 RG\n");
    for j in 0..44u64 {
        for i in 0..34u64 {
            let x = 5 + i * 23;
            let y = 7 + j * 27;
            let kind = (i + j * 3) % 4;
            if kind == 0 {
                s.push_str(&format!("{x} {y} m {} {} l {} {} l f\n", x + 17, y + 3, x + 6, y + 15));
            } else if kind == 1 {
                s.push_str(&format!(
                    "{} {y} m {} {} {} {} {} {} c {} {} {} {y} {} {y} c f\n",
                    x + 8,
                    x + 19,
                    y + 4,
                    x + 14,
                    y + 16,
                    x + 8,
                    y + 16,
                    x - 2,
                    y + 16,
                    x + 1,
                    x + 8
                ));
            } else if kind == 2 {
                s.push_str(&format!("3 w {x} {} m {} {} l S\n", y + 2, x + 13, y + 11));
            } else {
                s.push_str(&format!("1 w {} {} m {} {} l S\n", x + 2, y + 14, x + 15, y + 1));
            }
        }
    }
    s.push_str("q 101 203 302 158 re W n 0.9 0.6 0.1 rg 90 190 330 180 re f Q\n");
    s
}

#[test]
fn a_part_of_a_page_has_the_pixels_of_the_whole_page() {
    let p = Pdf::open(page_pdf("200.25", "300.25", &dotted_page())).unwrap();
    let mut cache = Cache::new();
    let whole = render_page(&p, &mut cache, 0, 1.5).unwrap();
    assert_eq!((whole.w, whole.h), (301, 451));
    let mut inked: u64 = 0;
    for j in 0..451 {
        for i in 0..301 {
            if whole.word(i, j) != WHITE {
                inked += 1;
            }
        }
    }
    assert!(inked > 20_000, "{inked} pixels drawn on");
    for (x, y, w, h) in [(37usize, 41usize, 120usize, 90usize), (0, 0, 64, 64), (150, 200, 151, 251), (98, 100, 7, 300)] {
        let part = render_region(&p, &mut cache, 0, 1.5, x as i32, y as i32, w as i32, h as i32).unwrap();
        assert_eq!((part.w as usize, part.h as usize), (w, h));
        let mut off: u64 = 0;
        for j in 0..h {
            for i in 0..w {
                if part.word(i, j) != whole.word(i + x, j + y) {
                    off += 1;
                }
            }
        }
        assert_eq!(off, 0, "pixels of the part at {x}, {y} that are not the page's");
    }
}

#[test]
fn a_clip_that_ends_inside_a_pixel_keeps_the_whole_pixel() {
    let p = Pdf::open(page_pdf("20", "20", "2.25 2.25 10.5 10.5 re W n 0 0 0 rg 0 0 20 20 re f")).unwrap();
    let mut cache = Cache::new();
    let shot = render_page(&p, &mut cache, 0, 1.0).unwrap();
    assert_eq!((shot.w, shot.h), (20, 20));
    for j in 0..20 {
        for i in 0..20 {
            let inside = (2..13).contains(&i) && (7..18).contains(&j);
            assert_eq!(shot.word(i, j), if inside { BLACK } else { WHITE }, "at {i}, {j}");
        }
    }
}

#[test]
fn a_picture_covers_every_pixel_it_touches_the_right_way_up() {
    let four = hex_image(2, 2, "/ColorSpace /DeviceRGB /BitsPerComponent 8", "FF0000 00FF00 0000FF 000000");
    let p = Pdf::open(page_pdf_with(
        "20",
        "20",
        "q 10.5 0 0 10.5 2.25 2.25 cm /Im Do Q",
        "/XObject << /Im 5 0 R >>",
        &[&four],
    ))
    .unwrap();
    let mut cache = Cache::new();
    for _ in 0..2 {
        let shot = render_page(&p, &mut cache, 0, 1.0).unwrap();
        for j in 0..20 {
            for i in 0..20 {
                let inside = (2..13).contains(&i) && (7..18).contains(&j);
                assert_eq!(shot.word(i, j) != WHITE, inside, "at {i}, {j}");
                assert_eq!(shot.word(i, j) >> 24, 255, "at {i}, {j}");
            }
        }
        assert_eq!((shot.word(2, 7), shot.word(12, 7)), (RED, GREEN));
        assert_eq!((shot.word(2, 17), shot.word(12, 17)), (BLUE, BLACK));
    }
}

/// Sixteen by sixteen samples: red grows to the right, blue falls from the top.
fn ramp_image() -> String {
    let mut hex = String::new();
    for j in 0..16u64 {
        for i in 0..16u64 {
            hex.push_str(&format!("{:06X}", (i * 16 + j) << 16 | ((i * j * 7) % 256) << 8 | (255 - j * 16)));
        }
    }
    hex_image(16, 16, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &hex)
}

#[test]
fn a_picture_that_lands_on_fewer_pixels_is_kept_at_that_size_and_drawn_the_same_again() {
    let p = Pdf::open(page_pdf_with(
        "20",
        "20",
        "q 11 0 0 9 3 4 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&ramp_image()],
    ))
    .unwrap();
    let mut cache = Cache::new();
    let first = render_page(&p, &mut cache, 0, 1.0).unwrap();
    let kept = cache.images.get(&5).cloned().unwrap();
    assert_eq!((kept.img.w, kept.img.h, kept.full, kept.sized, kept.turned), (11, 9, false, true, false));
    assert!(first.word(8, 6) == WHITE && first.word(3, 7) != WHITE && first.word(13, 15) != WHITE && first.word(8, 16) == WHITE);
    // Its corners are near those of the samples: blue falls from the top, red grows to the right.
    assert!(first.word(3, 7) >> 16 & 255 > 220 && first.word(3, 15) >> 16 & 255 < 60 && first.word(13, 7) & 255 > 200 && first.word(3, 7) & 255 < 40);
    let again = render_page(&p, &mut cache, 0, 1.0).unwrap();
    for j in 0..20 {
        assert_eq!(again.row(j), first.row(j), "row {j}");
    }
    // Far larger, it is read again and kept whole, which then serves a smaller size too; a new cache draws the first again.
    let _ = render_page(&p, &mut cache, 0, 4.0).unwrap();
    let big = cache.images.get(&5).cloned().unwrap();
    assert_eq!((big.img.w, big.img.h, big.full, big.sized), (16, 16, true, false));
    let _ = render_page(&p, &mut cache, 0, 0.5).unwrap();
    let small = cache.images.get(&5).cloned().unwrap();
    assert_eq!((small.img.w, small.sized), (16, false));
    let mut cold = Cache::new();
    let third = render_page(&p, &mut cold, 0, 1.0).unwrap();
    for j in 0..20 {
        assert_eq!(third.row(j), first.row(j), "row {j}");
    }
}

#[test]
fn a_picture_that_lands_upside_down_is_kept_turned_over_and_one_drawn_larger_at_its_landing_size() {
    let up = Pdf::open(page_pdf_with(
        "20",
        "20",
        "q 11 0 0 9 3 4 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&ramp_image()],
    ))
    .unwrap();
    let down = Pdf::open(page_pdf_with(
        "20",
        "20",
        "q 11 0 0 -9 3 13 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&ramp_image()],
    ))
    .unwrap();
    let mut c0 = Cache::new();
    let mut c1 = Cache::new();
    let a = render_page(&up, &mut c0, 0, 1.0).unwrap();
    for _ in 0..2 {
        let b = render_page(&down, &mut c1, 0, 1.0).unwrap();
        let kept = c1.images.get(&5).cloned().unwrap();
        assert_eq!((kept.sized, kept.turned, kept.full, kept.img.w, kept.img.h), (true, true, false, 11, 9));
        for j in 0..20 {
            assert_eq!(b.row(j), a.row(if (7..16).contains(&j) { 22 - j } else { j }), "row {j}");
        }
    }
    // Twice the zoom: 22 by 18 pixels from 16 by 16 samples.
    let big = render_page(&up, &mut c0, 0, 2.0).unwrap();
    let kept = c0.images.get(&5).cloned().unwrap();
    assert_eq!((kept.sized, kept.turned, kept.full, kept.img.w, kept.img.h), (true, false, false, 22, 18));
    assert!(big.word(6, 14) >> 16 & 255 > 220 && big.word(6, 31) >> 16 & 255 < 60 && big.word(27, 14) & 255 > 200 && big.word(6, 13) == WHITE);
    let again = render_page(&up, &mut c0, 0, 2.0).unwrap();
    for j in 0..40 {
        assert_eq!(again.row(j), big.row(j), "row {j}");
    }
}

#[test]
fn a_picture_that_lands_at_two_sizes_in_one_draw_is_kept_as_it_is() {
    let content = "q 11 0 0 9 3 4 cm /P Do Q q 13 0 0 12 20 20 cm /P Do Q q 11 0 0 9 23 4 cm /P Do Q";
    let p = Pdf::open(page_pdf_with("40", "40", content, "/XObject << /P 5 0 R >>", &[&ramp_image()])).unwrap();
    let mut cache = Cache::new();
    let first = render_page(&p, &mut cache, 0, 1.0).unwrap();
    let kept = cache.images.get(&5).cloned().unwrap();
    assert_eq!((kept.sized, kept.full, kept.img.w, kept.img.h), (false, true, 16, 16));
    assert!(first.word(5, 30) != WHITE && first.word(25, 12) != WHITE && first.word(28, 30) != WHITE);
    let again = render_page(&p, &mut cache, 0, 1.0).unwrap();
    for j in 0..40 {
        for i in 0..40 {
            for c in [0u32, 8, 16] {
                let x = again.word(i, j) >> c & 255;
                let y = first.word(i, j) >> c & 255;
                assert!(x <= y + 3 && y <= x + 3, "at {i}, {j}: {x} and {y}");
            }
        }
    }
}

#[test]
fn a_stencil_kept_in_one_colour_is_not_drawn_in_another() {
    let mask = hex_image(8, 8, "/ImageMask true /BitsPerComponent 1", "00 00 00 00 0F 0F 0F 0F");
    let content = "1 0 0 rg q 8 0 0 8 0 12 cm /M Do Q 0 0 1 rg q 8 0 0 8 10 12 cm /M Do Q 1 0 0 rg q 8 0 0 8 0 2 cm /M Do Q";
    let p = Pdf::open(page_pdf_with("20", "20", content, "/XObject << /M 5 0 R >>", &[&mask])).unwrap();
    let mut cache = Cache::new();
    for _ in 0..2 {
        let shot = render_page(&p, &mut cache, 0, 1.0).unwrap();
        assert_eq!((shot.word(3, 2), shot.word(13, 2), shot.word(3, 12)), (RED, BLUE, RED));
        // The lower half of the stencil is ink only in its left half.
        assert_eq!((shot.word(1, 6), shot.word(6, 6), shot.word(16, 6)), (RED, WHITE, WHITE));
    }
}

#[test]
fn a_part_of_a_page_with_pictures_has_the_pixels_of_the_whole_page() {
    let mut hex = String::new();
    for j in 0..16u64 {
        for i in 0..16u64 {
            hex.push_str(&format!("{:06X}", (i * 16 + j) << 16 | ((i * j * 7) % 256) << 8 | (255 - j * 16)));
        }
    }
    let photo = hex_image(16, 16, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &hex);
    let bits = hex_image(16, 4, "/ImageMask true /BitsPerComponent 1", "A5A5 0FF0 3C3C 81BD");
    let content = "q 37.3 0 0 21.7 10.2 60.4 cm /P Do Q q 9 0 0 9 60.5 20.25 cm /P Do Q 0.2 0.5 0.3 rg q 50 0 0 12.5 20 100 cm /B Do Q q 40 30 -30 40 110 30 cm /P Do Q q 120 0 0 90 3.1 2.9 cm /P Do Q";
    let p = Pdf::open(page_pdf_with("140.5", "130.25", content, "/XObject << /P 5 0 R /B 6 0 R >>", &[&photo, &bits])).unwrap();
    let mut cache = Cache::new();
    let whole = render_page(&p, &mut cache, 0, 1.5).unwrap();
    assert_eq!((whole.w, whole.h), (211, 196));
    let mut inked: u64 = 0;
    for j in 0..196 {
        for i in 0..211 {
            if whole.word(i, j) != WHITE {
                inked += 1;
            }
        }
    }
    assert!(inked > 10_000, "{inked} pixels drawn on");
    for (x, y, w, h) in [(11usize, 13usize, 90usize, 70usize), (0, 0, 64, 64), (100, 90, 111, 106), (58, 3, 9, 190)] {
        let part = render_region(&p, &mut cache, 0, 1.5, x as i32, y as i32, w as i32, h as i32).unwrap();
        // A stretched picture is sampled in floats from where the canvas starts: a level may round the other way.
        let mut near: u64 = 0;
        let mut far: u64 = 0;
        for j in 0..h {
            for i in 0..w {
                let got = part.word(i, j);
                let want = whole.word(i + x, j + y);
                if got == want {
                    continue;
                }
                near += 1;
                for c in [0u32, 8, 16] {
                    let a = got >> c & 255;
                    let b = want >> c & 255;
                    if a > b + 1 || b > a + 1 {
                        far += 1;
                    }
                }
            }
        }
        assert!(
            far == 0 && near * 200 < (w * h) as u64,
            "the part at {x}, {y}: {near} pixels differ, {far} of their colours by more than a level"
        );
    }
}

/// A picture of two by two black pixels.
fn two_by_two(c: &mut Cache) -> Kept {
    let img = c.image_of(Pix {
        w: 2,
        h: 2,
        px: vec![BLACK; 4],
        opaque: true,
    });
    Kept {
        img,
        full: true,
        fill: 0,
        sized: false,
        turned: false,
    }
}

/// The store whose numbers run out is not part of this engine, so the last of what the name says is not checked.
#[test]
fn pictures_are_let_go_oldest_first_and_all_of_them_once_the_store_is_full_of_numbers() {
    let mut c = Cache::new();
    for num in 1..4u32 {
        let k = two_by_two(&mut c);
        c.keep(num, k);
    }
    c.trim();
    assert_eq!((c.images.len(), c.image_px), (3, 12));
    // One kept again is as new as that: the second is now the oldest.
    let k = two_by_two(&mut c);
    c.keep(1, k);
    assert_eq!((c.images.len(), c.image_px), (3, 12));
    c.image_px = KEPT_PIXELS + 3;
    c.trim();
    assert!(c.images.len() == 2 && !c.images.contains_key(&2) && c.image_px == KEPT_PIXELS - 1);
}

#[test]
fn a_picture_is_found_by_name_among_many_the_last_of_a_name_twice() {
    let mut names = String::new();
    let mut content = String::new();
    let mut pictures: Vec<String> = Vec::new();
    for i in 0..70u64 {
        names.push_str(&format!("/I{i} {} 0 R ", i + 5));
        content.push_str(&format!("q 2 0 0 2 {} {} cm /I{i} Do Q\n", i % 10 * 2, i / 10 * 2));
        pictures.push(hex_image(
            1,
            1,
            "/ColorSpace /DeviceRGB /BitsPerComponent 8",
            &format!("{:06X}", i * 3 << 16 | (255 - i * 3) << 8 | i),
        ));
    }
    names.push_str("/I3 10 0 R");
    let more: Vec<&str> = pictures.iter().map(|s| s.as_str()).collect();
    let p = Pdf::open(page_pdf_with("20", "14", &content, &format!("/XObject << {names} >>"), &more)).unwrap();
    let mut cache = Cache::new();
    let shot = render_page(&p, &mut cache, 0, 1.0).unwrap();
    for i in 0..70usize {
        // The name given twice means the object given last, as it does to mupdf; the Blood engine takes the first.
        let k = if i == 3 { 5 } else { i };
        let want = (k * 3) as u32 | ((255 - k * 3) as u32) << 8 | (k as u32) << 16 | 0xFF00_0000;
        for (dx, dy) in [(0usize, 0usize), (1, 1)] {
            let got = shot.word(i % 10 * 2 + dx, 13 - i / 10 * 2 - dy);
            assert_eq!(got, want, "picture {i} is {got:08x}, not {want:08x}");
        }
    }
}

/// 192 by 192 samples, smooth: red grows to the right, blue falls from the top.
fn wide_ramp() -> String {
    let mut hex = String::new();
    for j in 0..192u64 {
        for i in 0..192u64 {
            hex.push_str(&format!("{:06X}", (i + j / 4) << 16 | ((i + j) / 2) << 8 | (255 - j)));
        }
    }
    hex_image(192, 192, "/ColorSpace /DeviceRGB /BitsPerComponent 8", &hex)
}

/// How many levels the pages differ by at most, and in how many pixels.
fn apart(a: &Shot, b: &Shot) -> (u32, u64) {
    let mut worst: u32 = 0;
    let mut count: u64 = 0;
    if a.w != b.w || a.h != b.h {
        return (255, 1);
    }
    for j in 0..a.h as usize {
        for i in 0..a.w as usize {
            let (x, y) = (a.word(i, j), b.word(i, j));
            if x == y {
                continue;
            }
            count += 1;
            for c in [0u32, 8, 16] {
                let u = x >> c & 255;
                let v = y >> c & 255;
                worst = worst.max(u.abs_diff(v));
            }
        }
    }
    (worst, count)
}

/// A decoded picture of `side` by `side` pixels in one colour, as it is kept to make other sizes from.
fn source_of(side: i32, word: u32) -> Source {
    Source {
        pix: Pix {
            w: side,
            h: side,
            px: vec![word; (side * side) as usize],
            opaque: true,
        },
        bits: Vec::new(),
        fill: 0,
        stamp: 0,
    }
}

#[test]
fn a_picture_drawn_at_another_size_is_made_from_the_one_decoded_before() {
    let p = Pdf::open(page_pdf_with(
        "200",
        "200",
        "q 120 0 0 120 40 40 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&wide_ramp()],
    ))
    .unwrap();
    let mut cache = Cache::new();
    let _ = render_page(&p, &mut cache, 0, 1.0).unwrap();
    let kept = cache.images.get(&5).cloned().unwrap();
    assert_eq!((kept.sized, kept.img.w, kept.img.h), (true, 120, 120));
    assert!(cache.sources.len() == 1 && cache.sources.contains_key(&source_key(5, 1)) && cache.source_px == 192 * 192);
    // Larger and smaller with the same reduction: the same pixels as a first draw at that size.
    for zoom in [1.25f64, 0.9, 1.0] {
        let warm = render_page(&p, &mut cache, 0, zoom).unwrap();
        let mut cold = Cache::new();
        let fresh = render_page(&p, &mut cold, 0, zoom).unwrap();
        assert_eq!(apart(&warm, &fresh), (0, 0), "at a zoom of {zoom}");
        assert!(cache.sources.len() == 1 && cache.source_px == 192 * 192);
    }
    // A third of the size: the samples averaged in threes, as decoding them so gives; both are kept.
    let warm = render_page(&p, &mut cache, 0, 0.5).unwrap();
    let mut cold = Cache::new();
    let fresh = render_page(&p, &mut cold, 0, 0.5).unwrap();
    assert_eq!(apart(&warm, &fresh), (0, 0));
    assert!(cache.sources.len() == 2 && cache.sources.contains_key(&source_key(5, 3)) && cache.source_px == 192 * 192 + 64 * 64);
    assert!(cold.sources.len() == 1 && cold.sources.contains_key(&source_key(5, 3)));
    // What is kept is what is drawn: a green picture in its place shows at the next size.
    cache.lend(source_key(5, 1), source_of(192, GREEN));
    let green = render_page(&p, &mut cache, 0, 1.5).unwrap();
    assert_eq!((green.word(150, 150), green.word(61, 61), green.word(150, 58)), (GREEN, GREEN, WHITE));
    // And averaged in threes for a third of the size.
    let mut other = Cache::new();
    let _ = render_page(&p, &mut other, 0, 1.0).unwrap();
    other.lend(source_key(5, 1), source_of(192, GREEN));
    let small = render_page(&p, &mut other, 0, 0.5).unwrap();
    assert_eq!((small.word(50, 50), small.word(21, 21), small.word(50, 18)), (GREEN, GREEN, WHITE));
    assert!(other.sources.len() == 2 && other.sources.contains_key(&source_key(5, 3)));
}

#[test]
fn a_jpeg_is_reduced_by_halves_other_pictures_by_any_number() {
    let jpeg = "<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length 2 >>\nstream\nxx\nendstream";
    let plain = hex_image(1, 1, "/ColorSpace /DeviceRGB /BitsPerComponent 8", "000000");
    let p = Pdf::open(page_pdf_with("20", "20", "", "/XObject << /J 5 0 R /P 6 0 R >>", &[jpeg, &plain])).unwrap();
    let page = p.page(0).unwrap();
    let res = page.res.unwrap();
    let xs = p.get(res, "XObject").unwrap();
    let j = p.get(xs, "J").unwrap();
    let q = p.get(xs, "P").unwrap();
    let want: [u64; 17] = [1, 2, 2, 4, 4, 4, 4, 8, 8, 8, 8, 8, 8, 8, 8, 16, 17];
    for s in 1..18u64 {
        assert_eq!(reduction(&p, j, s), want[s as usize - 1], "a JPEG asked for {s}");
        assert_eq!(reduction(&p, q, s), s);
    }
    assert_eq!(reduction(&p, j, 64), 64);
}

#[test]
fn a_picture_decoded_with_less_detail_serves_a_size_just_below_it() {
    let p = Pdf::open(page_pdf_with(
        "200",
        "200",
        "q 120 0 0 120 40 40 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&wide_ramp()],
    ))
    .unwrap();
    let mut cache = Cache::new();
    // Halved for 84 pixels; 60 pixels would have it in thirds, and take the halves instead.
    let _ = render_page(&p, &mut cache, 0, 0.7).unwrap();
    assert!(cache.sources.len() == 1 && cache.sources.contains_key(&source_key(5, 2)));
    let warm = render_page(&p, &mut cache, 0, 0.5).unwrap();
    assert!(cache.sources.len() == 1 && cache.sources.contains_key(&source_key(5, 2)) && cache.source_px == 96 * 96);
    let kept = cache.images.get(&5).cloned().unwrap();
    assert_eq!((kept.sized, kept.img.w, kept.img.h), (true, 60, 60));
    let mut cold = Cache::new();
    let fresh = render_page(&p, &mut cold, 0, 0.5).unwrap();
    let (worst, count) = apart(&warm, &fresh);
    assert!(worst <= 4 && count > 0, "{count} pixels differ, by {worst} at most");
    // More detail than is kept is decoded.
    let _ = render_page(&p, &mut cache, 0, 1.0).unwrap();
    assert!(cache.sources.len() == 2 && cache.sources.contains_key(&source_key(5, 1)));
}

#[test]
fn a_one_bit_pictures_decoded_stream_is_kept_and_serves_every_size() {
    // 512 by 512: stripes four samples wide in the upper half, a checkerboard of 64 in the lower.
    let mut hex = String::new();
    for j in 0..512u64 {
        for i in 0..64u64 {
            let v: u64 = if j < 256 {
                0xF0
            } else if (i / 8 + j / 64) % 2 == 0 {
                0xFF
            } else {
                0
            };
            hex.push_str(&format!("{v:02X}"));
        }
    }
    let bits = hex_image(512, 512, "/ColorSpace /DeviceGray /BitsPerComponent 1", &hex);
    let p = Pdf::open(page_pdf_with(
        "300",
        "300",
        "q 250 0 0 250 20 20 cm /B Do Q",
        "/XObject << /B 5 0 R >>",
        &[&bits],
    ))
    .unwrap();
    let mut cache = Cache::new();
    let _ = render_page(&p, &mut cache, 0, 1.0).unwrap();
    assert!(cache.sources.len() == 2 && cache.sources.contains_key(&source_key(5, 0)) && cache.sources.contains_key(&source_key(5, 2)));
    assert_eq!(cache.source_px, 512 * 512 / 8 / 4 + 256 * 256);
    for zoom in [1.5f64, 0.6, 0.3, 2.5] {
        let warm = render_page(&p, &mut cache, 0, zoom).unwrap();
        let mut cold = Cache::new();
        let fresh = render_page(&p, &mut cold, 0, zoom).unwrap();
        assert_eq!(apart(&warm, &fresh), (0, 0), "at a zoom of {zoom}");
        assert!(cache.sources.contains_key(&source_key(5, 0)));
    }
    // The stream that is kept is the one read: with every bit set the picture comes out white.
    let mut other = Cache::new();
    let dark = render_page(&p, &mut other, 0, 1.0).unwrap();
    assert_ne!(dark.word(40, 200), WHITE);
    other.lend(
        source_key(5, 0),
        Source {
            pix: Pix {
                w: 0,
                h: 0,
                px: Vec::new(),
                opaque: true,
            },
            bits: vec![255u8; 512 * 64],
            fill: 0,
            stamp: 0,
        },
    );
    let white = render_page(&p, &mut other, 0, 1.5).unwrap();
    for j in 0..450 {
        for i in 0..450 {
            assert_eq!(white.word(i, j), WHITE, "at {i}, {j}");
        }
    }
}

fn flat(side: i32) -> Source {
    source_of(side, BLACK)
}

#[test]
fn decoded_pictures_are_let_go_oldest_first_and_small_ones_are_not_kept() {
    let mut c = Cache::new();
    c.lend(source_key(1, 1), flat(63));
    assert!(c.sources.is_empty() && c.source_px == 0);
    for num in 1..4u32 {
        c.lend(source_key(num, 1), flat(100));
    }
    assert!(c.sources.len() == 3 && c.source_px == 30_000);
    // Taken out and kept again, the first is the newest.
    let first = c.borrow(source_key(1, 1), 0).unwrap();
    assert!(c.sources.len() == 2 && c.source_px == 20_000);
    c.lend(source_key(1, 1), first);
    c.source_px = SOURCE_PIXELS - 5_000;
    c.lend(source_key(4, 2), flat(100));
    assert!(
        c.sources.len() == 3
            && !c.sources.contains_key(&source_key(2, 1))
            && c.sources.contains_key(&source_key(1, 1))
            && c.sources.contains_key(&source_key(3, 1))
    );
    assert_eq!(c.source_px, SOURCE_PIXELS - 5_000);
    c.source_px = 30_000;
    // A stencil's picture serves its own colour only; a stream serves any.
    c.lend(
        source_key(7, 1),
        Source {
            fill: RED,
            ..source_of(100, 0)
        },
    );
    assert!(c.borrow(source_key(7, 1), BLUE).is_none() && c.finer(7, 2, BLUE) == 0 && c.finer(7, 2, RED) == 1);
    assert!(c.finer(4, 2, 0) == 0 && c.finer(4, 5, 0) == 2 && c.finer(9, 64, 0) == 0);
    // The list of ages does not grow with every use.
    for _ in 0..2_000u64 {
        let s = c.borrow(source_key(3, 1), 0).unwrap();
        c.lend(source_key(3, 1), s);
    }
    assert!(c.source_order.len() <= c.sources.len() * 2 + 257);
}

fn t1_encrypt(d: &[u8], key: u32, lead: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut r = key;
    for i in 0..lead + d.len() {
        let c = (if i < lead { 0 } else { d[i - lead] as u32 }) ^ (r >> 8);
        out.push(c as u8);
        r = ((c + r) * 52845 + 22719) & 0xFFFF;
    }
    out
}

fn t1_code(o: &mut Vec<u8>, head: &str, code: &[u8], tail: &str, iv: i64) {
    let c = if iv < 0 { code.to_vec() } else { t1_encrypt(code, 4330, iv as usize) };
    o.extend_from_slice(format!("{head} {} -| ", c.len()).as_bytes());
    o.extend_from_slice(&c);
    o.extend_from_slice(tail.as_bytes());
}

/// A Type 1 font program of `glyphs`, its private part encrypted and then written in hex when `hex`.
fn t1_make(clear: &str, iv: i64, hex: bool, glyphs: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut p: Vec<u8> = Vec::new();
    p.extend_from_slice(format!("dup /Private 9 dict dup begin % it's (\n/lenIV {iv} def /Subrs 5 array\n").as_bytes());
    t1_code(&mut p, "dup 0", &[142, 139, 12, 16, 12, 17, 12, 17, 12, 33, 11], " noaccess put\n", iv);
    t1_code(&mut p, "dup 1", &[139, 140, 12, 16, 11], " |\n", iv);
    t1_code(&mut p, "dup 2", &[139, 141, 12, 16, 11], " |\n", iv);
    t1_code(&mut p, "dup 4", &[143, 10], " |\n", iv);
    p.extend_from_slice(b"|-\n2 index /CharStrings 9 dict dup begin\n");
    for (name, code) in glyphs {
        t1_code(&mut p, &format!("/{name}"), code, " |-\n", iv);
    }
    p.extend_from_slice(b"end\nend\n");
    let e = t1_encrypt(&p, 55665, 4);
    let mut o: Vec<u8> = Vec::new();
    o.extend_from_slice(format!("%!FontType1\n{clear}\ncurrentfile eexec\n").as_bytes());
    if hex {
        for b in e {
            o.extend_from_slice(format!("{b:02X}").as_bytes());
        }
    } else {
        o.extend_from_slice(&e);
    }
    o
}

/// hsbw at `sb`, then a square of side 10 at (sb, 0).
fn t1_square(sb: u8) -> Vec<u8> {
    vec![139 + sb, 239, 13, 139, 22, 149, 6, 149, 7, 129, 6, 9, 14]
}

/// A page of 100 points whose font has one glyph, a square ten units wide, drawn 40 points wide at (30, 30).
fn square_text(how: &str) -> Vec<u8> {
    let program = String::from_utf8_lossy(&t1_make("", 4, true, &[("A", t1_square(5))])).into_owned();
    let content = format!("BT {how} /F 1 Tf 4000 0 0 4000 10 30 Tm (A) Tj ET");
    page_pdf_with(
        "100",
        "100",
        &content,
        "/Font << /F 5 0 R >>",
        &[
            "<< /Type /Font /Subtype /Type1 /BaseFont /Sq /Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 65 /Widths [100] /FontDescriptor 6 0 R >>",
            "<< /Type /FontDescriptor /FontName /Sq /Flags 32 /FontFile 7 0 R >>",
            &format!("<< /Length {} >>\nstream\n{program}\nendstream", program.len()),
        ],
    )
}

#[test]
fn the_outline_of_a_letter_is_as_wide_as_the_line_width_says_whatever_the_size_of_the_text() {
    let filled = Pdf::open(square_text("0 Tr")).unwrap();
    let mut cache = Cache::new();
    let full = render_page(&filled, &mut cache, 0, 1.0).unwrap();
    assert_eq!((full.word(50, 50), full.word(25, 50), full.word(75, 50)), (BLACK, WHITE, WHITE));
    let ring = drawn(square_text("1 Tr 2 w"));
    // Two points of line on each edge of the square, nothing inside it and nothing farther out.
    for at in [(29usize, 50usize), (30, 50), (69, 50), (70, 50), (50, 29), (50, 30), (50, 69), (50, 70)] {
        assert_eq!(ring.word(at.0, at.1), BLACK, "at {at:?}");
    }
    for at in [
        (50usize, 50usize),
        (33, 50),
        (66, 50),
        (50, 33),
        (50, 66),
        (26, 50),
        (73, 50),
        (50, 26),
        (50, 73),
        (5, 5),
        (95, 95),
    ] {
        assert_eq!(ring.word(at.0, at.1), WHITE, "at {at:?}");
    }
    let two = drawn(square_text("2 Tr 2 w 1 0 0 rg"));
    assert_eq!((two.word(50, 50), two.word(30, 50), two.word(26, 50)), (RED, BLACK, WHITE));
}

/// A page of 40 points that fills itself with black under soft mask `mask`, whose group draws `group`, then does `after`.
fn veiled(mask: &str, group: &str, content: &str) -> Vec<u8> {
    veiled_in("0 0 40 40", mask, group, content)
}

/// The same with the group's box given.
fn veiled_in(bbox: &str, mask: &str, group: &str, content: &str) -> Vec<u8> {
    page_pdf_with(
        "40",
        "40",
        content,
        "/ExtGState << /M 5 0 R /N 6 0 R >>",
        &[
            &format!("<< /Type /ExtGState /SMask << /Type /Mask {mask} /G 7 0 R >> >>"),
            "<< /Type /ExtGState /SMask /None >>",
            &format!(
                "<< /Type /XObject /Subtype /Form /BBox [{bbox}] /Group << /S /Transparency /CS /DeviceGray >> /Length {} >>\nstream\n{group}\nendstream",
                group.len()
            ),
        ],
    )
}

#[test]
fn a_soft_mask_lets_through_as_much_as_its_group_is_light_until_the_state_that_set_it_ends() {
    let red = "1 0 0 rg 0 0 40 5 re f";
    let black = "0 g 0 0 40 40 re f";
    // The group is white on the left and nothing, which counts as black, on the right.
    // The mask lies where the page's space was when it was set, not where it is when the mask ends.
    let shrunk = format!("q /M gs 0.5 0 0 0.5 0 0 cm 0 g 0 0 80 80 re f Q {red}");
    for content in [
        format!("q /M gs {black} Q {red}"),
        format!("/M gs {black} /N gs {red}"),
        format!("q /M gs q {black} Q q 0 0 1 rg 0 0 40 40 re f Q {black} Q {red}"),
        shrunk,
    ] {
        let shot = drawn(veiled("/S /Luminosity", "1 g 0 0 20 40 re f", &content));
        assert_eq!(shot.stats.errors, 0);
        for j in 0..40 {
            for i in 0..40 {
                let want = if j >= 35 {
                    RED
                } else if i < 20 {
                    BLACK
                } else {
                    WHITE
                };
                assert_eq!(shot.word(i, j), want, "at {i}, {j} of {content}");
            }
        }
    }
    // A mask nothing ends is over with the page; half light is half of the ink.
    let shot = drawn(veiled("/S /Luminosity", "0.5 g 0 0 20 40 re f", &format!("/M gs {black}")));
    let half = shot.word(10, 20) & 255;
    assert!(
        (126..=129).contains(&half) && shot.word(10, 20) == 0xFF00_0000 | half * 0x010101 && shot.word(30, 20) == WHITE,
        "{:08x} and {:08x}",
        shot.word(10, 20),
        shot.word(30, 20)
    );
    // Around what the group draws, and around the group, the mask is the backdrop's lightness when one is given.
    let shot = drawn(veiled("/S /Luminosity /BC [1]", "0 g 0 0 20 40 re f", &format!("q /M gs {black} Q")));
    assert_eq!((shot.word(10, 20), shot.word(30, 20)), (WHITE, BLACK));
    let shot = drawn(veiled_in(
        "0 0 20 40",
        "/S /Luminosity /BC [1]",
        "0 g 0 0 20 40 re f",
        &format!("q /M gs {black} Q"),
    ));
    assert_eq!((shot.word(10, 20), shot.word(30, 20)), (WHITE, BLACK));
    // The other kind of mask goes by how opaque the group is, whatever its colour.
    let shot = drawn(veiled("/S /Alpha", "0 g 0 0 20 40 re f", &format!("q /M gs {black} Q {red}")));
    assert_eq!((shot.word(10, 20), shot.word(30, 20), shot.word(30, 37)), (BLACK, WHITE, RED));
    // A mask set where there is no room to end it properly, inside a form, ends with the form.
    let inner = "/M gs 0 g 0 0 40 40 re f";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 40 40] /Resources << /ExtGState << /M 5 0 R >> >> /Length {} >>\nstream\n{inner}\nendstream",
        inner.len()
    );
    let shot = drawn(page_pdf_with(
        "40",
        "40",
        &format!("/F Do {red}"),
        "/XObject << /F 8 0 R >>",
        &[
            "<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G 7 0 R >> >>",
            "<< /Type /ExtGState /SMask /None >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 40 40] /Group << /S /Transparency /CS /DeviceGray >> /Length 18 >>\nstream\n1 g 0 0 20 40 re f\nendstream",
            &form,
        ],
    ));
    assert_eq!((shot.word(10, 20), shot.word(30, 20), shot.word(30, 37)), (BLACK, WHITE, RED));
}

#[test]
fn a_fill_in_inks_has_the_colour_of_a_picture_in_the_same_inks() {
    let pic = hex_image(1, 1, "/ColorSpace /DeviceCMYK /BitsPerComponent 8", "FFE00000");
    let shot = drawn(page_pdf_with(
        "20",
        "10",
        "1 0.88 0 0 k 0 0 10 10 re f q 10 0 0 10 10 0 cm /P Do Q",
        "/XObject << /P 5 0 R >>",
        &[&pic],
    ));
    assert_eq!(shot.word(5, 5), shot.word(15, 5));
    assert_eq!(shot.word(5, 5), 0xFF00_0000 | ink_word(255, 224, 0, 0));
}

/// A page of 40 points whose `content` paints form `/F`, which draws `inner` and has `dict` beside its box; `/H` is half
/// opacity, `/O` full opacity and `/X` the multiplying blend mode.
fn grouped(dict: &str, inner: &str, content: &str) -> Vec<u8> {
    page_pdf_with(
        "40",
        "40",
        content,
        "/ExtGState << /H 5 0 R /O 6 0 R /X 7 0 R >> /XObject << /F 8 0 R >>",
        &[
            "<< /Type /ExtGState /ca 0.5 /CA 0.5 >>",
            "<< /Type /ExtGState /ca 1 /CA 1 /BM /Normal >>",
            "<< /Type /ExtGState /BM /Multiply >>",
            &format!("<< /Type /XObject /Subtype /Form /BBox [0 0 40 30] {dict} /Resources << /ExtGState << /H 5 0 R /O 6 0 R /X 7 0 R >> >> /Length {} >>\nstream\n{inner}\nendstream", inner.len()),
        ],
    )
}

#[test]
fn a_transparency_group_is_painted_as_one_picture_and_a_form_that_is_not_one_piece_by_piece() {
    let group = "/Group << /S /Transparency >>";
    let two = "0 g 0 0 30 30 re f 10 0 30 30 re f";
    // Two squares that overlap, at half opacity: one grey when they are a group, darker where they overlap when not.
    let shot = drawn(grouped(group, two, "/H gs /F Do"));
    let v = shot.word(5, 20) & 255;
    assert!(
        (126..=129).contains(&v) && shot.word(5, 20) == shot.word(20, 20) && shot.word(35, 20) == shot.word(20, 20) && shot.stats.gaps() == 0,
        "{:08x} {:08x} {:08x}",
        shot.word(5, 20),
        shot.word(20, 20),
        shot.word(35, 20)
    );
    assert_eq!(shot.word(20, 5), WHITE);
    let shot = drawn(grouped("", two, "/H gs /F Do"));
    let w = shot.word(20, 20) & 255;
    let u = shot.word(5, 20) & 255;
    assert!((126..=129).contains(&u) && (62..=65).contains(&w), "{u} and {w}");
    // The group begins at full opacity whatever it is painted with, and what it sets ends with it.
    let shot = drawn(grouped(group, &format!("/O gs {two}"), "/H gs /F Do 0 0 1 rg 0 30 40 10 re f"));
    assert!(shot.word(5, 20) & 255 == v && shot.word(20, 20) & 255 == v);
    let above = shot.word(20, 5);
    assert!((126..=129).contains(&(above & 255)) && (above >> 16) & 255 == 255, "{above:08x}");
    // Painted with a blend mode, it is the finished group that blends: white over blue leaves the red page red.
    let shot = drawn(grouped(
        group,
        "0 0 1 rg 0 0 40 30 re f 1 g 0 0 40 30 re f",
        "1 0 0 rg 0 0 40 40 re f /X gs /F Do",
    ));
    assert_eq!(shot.word(20, 20), RED);
    let shot = drawn(grouped("", "0 0 1 rg 0 0 40 30 re f 1 g 0 0 40 30 re f", "1 0 0 rg 0 0 40 40 re f /X gs /F Do"));
    assert_eq!(shot.word(20, 20), BLACK);
    // What blends inside a group that stands alone does not blend with the page; in one that does not, it does.
    let mixing = "/X gs 0 0 1 rg 0 0 40 30 re f";
    let shot = drawn(grouped("/Group << /S /Transparency /I true >>", mixing, "1 0 0 rg 0 0 40 40 re f /F Do"));
    assert_eq!((shot.word(20, 20), shot.stats.gaps()), (BLUE, 0));
    let shot = drawn(grouped(group, mixing, "1 0 0 rg 0 0 40 40 re f /F Do"));
    assert_eq!((shot.word(20, 20), shot.stats.gaps()), (BLACK, 0));
    // The one case a layer cannot give: blending with the page from inside a group painted at half opacity.
    let shot = drawn(grouped(group, mixing, "1 0 0 rg 0 0 40 40 re f /H gs /F Do"));
    assert_eq!((shot.stats.gaps(), shot.stats.groups), (GAP_GROUP, 1));
}

#[test]
fn a_form_cannot_restore_what_its_page_saved_nor_leave_its_own_saves_behind() {
    // More restores than saves: the page's colour and its space are still there after the form.
    let shot = drawn(grouped(
        "",
        "Q Q 0 g 0 0 5 5 re f",
        "q 1 0 0 rg 0.5 0 0 0.5 0 0 cm /F Do 0 0 40 40 re f Q 30 30 10 10 re f",
    ));
    assert_eq!((shot.word(5, 35), shot.word(35, 5), shot.word(35, 35)), (RED, BLACK, WHITE));
    // A save left open: the form's clip to its box, its space and its colour end with it all the same.
    let shot = drawn(grouped(
        "",
        "q q 0 0 1 rg 0.5 0 0 0.5 0 0 cm",
        "1 0 0 rg /F Do 0 0 40 40 re f 0 g q 0 0 40 40 re f Q",
    ));
    assert_eq!((shot.word(35, 5), shot.word(5, 35)), (BLACK, BLACK));
    // Nor can the page restore what the form saved.
    let shot = drawn(grouped("", "q 0 0 1 rg q 0.5 0 0 0.5 0 0 cm", "1 0 0 rg /F Do Q 0 0 40 40 re f"));
    assert_eq!((shot.word(35, 5), shot.word(5, 35)), (RED, RED));
}

/// A page of `w` by `h` points whose content is `parts` one after the other.
fn page_of_parts(w: &str, h: &str, parts: &[&[u8]]) -> Vec<u8> {
    page_pdf_of(w, h, &parts.concat(), "", &[])
}

/// `d` as a zlib stream of one block that is not compressed.
fn stored(d: &[u8]) -> Vec<u8> {
    let n = d.len();
    let mut out: Vec<u8> = vec![0x78, 0x01, 0x01, (n & 255) as u8, (n >> 8) as u8, (!n & 255) as u8, ((!n >> 8) & 255) as u8];
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for x in d {
        out.push(*x);
        a = (a + *x as u32) % 65521;
        b = (b + a) % 65521;
    }
    for sh in [8u32, 0] {
        out.push(((b >> sh) & 255) as u8);
    }
    for sh in [8u32, 0] {
        out.push(((a >> sh) & 255) as u8);
    }
    out
}

/// Twenty by six one-bit samples, which `fax` below holds as a fax.
fn t_picture() -> Vec<u8> {
    vec![0, 0, 0, 30, 3, 16, 14, 7, 16, 254, 0, 16, 255, 255, 240, 0, 32, 0]
}

#[test]
fn a_picture_written_inside_the_content_is_drawn_a_stencil_packed_samples_with_a_predictor_a_fax() {
    // A stencil paints where its bits are 0, or where they are 1 when its range is turned round; `true` is a
    // value like any other, wherever it stands.
    for (keys, edges) in [
        ("/W 8 /H 8 /IM true /BPC 1", true),
        ("/IM true /W 8 /H 8 /BPC 1", true),
        ("/W 8 /H 8 /BPC 1 /D [1 0] /IM true", false),
    ] {
        let shot = drawn(page_pdf("8", "8", &format!("0 0 1 rg q 8 0 0 8 0 0 cm BI {keys} ID ~~~~~~~~\nEI Q")));
        assert_eq!((shot.stats.gaps(), shot.stats.drawn), (0, 1), "{keys}");
        for i in 0..8 {
            assert_eq!(shot.word(i, 4), if (i == 0 || i == 7) == edges { BLUE } else { WHITE }, "at {i} of {keys}");
        }
    }
    // Rows with a tag in front of each, the second given as steps from the pixel to its left; a line end before
    // `EI` is not part of the data.
    let rows: [u8; 14] = [0, 255, 0, 0, 0, 255, 0, 1, 0, 0, 255, 255, 255, 0];
    let head = "q 2 0 0 2 0 0 cm BI /W 2 /H 2 /CS /RGB /BPC 8 /F /Fl /DP << /Predictor 15 /Colors 3 /Columns 2 >> ID ";
    let shot = drawn(page_of_parts("2", "2", &[head.as_bytes(), &stored(&rows), b"\nEI Q"]));
    assert_eq!(shot.stats.gaps(), 0);
    assert_eq!((shot.word(0, 0), shot.word(1, 0), shot.word(0, 1), shot.word(1, 1)), (RED, GREEN, BLUE, WHITE));
    // A fax, with what it needs to be read given beside it.
    let fax: [u8; 13] = [152, 103, 245, 117, 201, 168, 199, 140, 157, 64, 4, 0, 64];
    let head = "q 20 0 0 6 0 0 cm BI /W 20 /H 6 /CS /G /BPC 1 /F /CCF /DP << /K -1 /Columns 20 /BlackIs1 true >> ID ";
    let shot = drawn(page_of_parts("20", "6", &[head.as_bytes(), &fax, b"\nEI Q"]));
    let want = samples_rgba(&cs_simple(0), 20, 6, 1, false, &t_picture(), 1);
    assert_eq!(shot.stats.gaps(), 0);
    let mut dark: u64 = 0;
    for j in 0..6 {
        for i in 0..20 {
            assert_eq!(shot.word(i, j), want.px[j * 20 + i], "at {i}, {j}");
            if want.px[j * 20 + i] != WHITE {
                dark += 1;
            }
        }
    }
    assert!(dark > 20 && dark < 100, "{dark} dark pixels");
    // A way of packing that is not read leaves the picture out and says so.
    let shot = drawn(page_pdf("8", "8", "q 8 0 0 8 0 0 cm BI /W 8 /H 8 /BPC 8 /CS /G /F /LZW ID abcdefgh\nEI Q"));
    assert_eq!(shot.stats.gaps(), GAP_IMAGE);
}

/// The order in which the 64 numbers of a block of a JPEG are written.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29,
    22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// What each number of a block is divided by at a quality of 50, and the code lengths and symbols of the tables its
/// numbers are written with: the ones the JPEG standard gives for brightness.
const QUANT: [u32; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109,
    103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42,
    0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35,
    0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67,
    0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98,
    0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
    0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4,
    0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];

/// The code and its length for each symbol of a table given as the JPEG file holds it.
fn huffman(bits: &[u8; 16], vals: &[u8]) -> Vec<(u32, u32)> {
    let mut out = vec![(0u32, 0u32); 256];
    let mut code: u32 = 0;
    let mut k = 0;
    for (len, n) in bits.iter().enumerate() {
        for _ in 0..*n {
            out[vals[k] as usize] = (code, len as u32 + 1);
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    out
}

/// The bits of a JPEG's picture data: a byte of ones is followed by one of zeros.
struct BitsOut {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitsOut {
    fn put(&mut self, code: u32, len: u32) {
        for i in (0..len).rev() {
            self.acc = self.acc << 1 | (code >> i & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                if self.acc == 0xFF {
                    self.out.push(0);
                }
                self.acc = 0;
                self.n = 0;
            }
        }
    }

    /// A number of a block: the symbol of `run` zeros before it and of its size, then its bits.
    fn number(&mut self, table: &[(u32, u32)], run: u32, v: i32) {
        let size = 32 - v.unsigned_abs().leading_zeros();
        let (code, len) = table[(run << 4 | size) as usize];
        self.put(code, len);
        self.put((if v < 0 { v - 1 } else { v }) as u32 & ((1 << size) - 1), size);
    }
}

/// A JPEG of `w` by `h` pixels given as red, green, blue and alpha bytes, the alpha left out, as Blood's
/// `image.jpeg_encode` writes one: three components at full size, one after the other block by block.
fn jpeg_encode(w: usize, h: usize, rgba: &[u8], quality: u32) -> Vec<u8> {
    let scale = if quality < 50 { 5000 / quality.max(1) } else { 200 - 2 * quality.min(100) };
    let quant: Vec<u32> = QUANT.iter().map(|q| ((q * scale + 50) / 100).clamp(1, 255)).collect();
    let mut out: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0];
    out.extend_from_slice(&[0xFF, 0xDB, 0, 67, 0]);
    out.extend(ZIGZAG.iter().map(|z| quant[*z] as u8));
    out.extend_from_slice(&[
        0xFF,
        0xC0,
        0,
        17,
        8,
        (h >> 8) as u8,
        h as u8,
        (w >> 8) as u8,
        w as u8,
        3,
        1,
        0x11,
        0,
        2,
        0x11,
        0,
        3,
        0x11,
        0,
    ]);
    for (class, bits, vals) in [(0x00u8, &DC_BITS, &DC_VALS[..]), (0x10, &AC_BITS, &AC_VALS[..])] {
        let len = 2 + 1 + 16 + vals.len();
        out.extend_from_slice(&[0xFF, 0xC4, (len >> 8) as u8, len as u8, class]);
        out.extend_from_slice(bits);
        out.extend_from_slice(vals);
    }
    out.extend_from_slice(&[0xFF, 0xDA, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
    let dc = huffman(&DC_BITS, &DC_VALS);
    let ac = huffman(&AC_BITS, &AC_VALS);
    let mut data = BitsOut { out: Vec::new(), acc: 0, n: 0 };
    let mut last = [0i32; 3];
    let wave =
        |x: usize, u: usize| ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos() * if u == 0 { std::f64::consts::FRAC_1_SQRT_2 } else { 1.0 };
    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            for (c, before) in last.iter_mut().enumerate() {
                // The block's samples around zero, the picture's last row and column repeated past its edges.
                let mut s = [0f64; 64];
                for y in 0..8 {
                    for x in 0..8 {
                        let at = ((by + y).min(h - 1) * w + (bx + x).min(w - 1)) * 4;
                        let (r, g, b) = (rgba[at] as f64, rgba[at + 1] as f64, rgba[at + 2] as f64);
                        s[y * 8 + x] = match c {
                            0 => 0.299 * r + 0.587 * g + 0.114 * b - 128.0,
                            1 => -0.168736 * r - 0.331264 * g + 0.5 * b,
                            _ => 0.5 * r - 0.418688 * g - 0.081312 * b,
                        };
                    }
                }
                let mut q = [0i32; 64];
                for v in 0..8 {
                    for u in 0..8 {
                        let mut sum = 0.0;
                        for y in 0..8 {
                            for x in 0..8 {
                                sum += s[y * 8 + x] * wave(x, u) * wave(y, v);
                            }
                        }
                        q[v * 8 + u] = (sum / 4.0 / quant[v * 8 + u] as f64).round() as i32;
                    }
                }
                data.number(&dc, 0, q[0] - *before);
                *before = q[0];
                let mut run = 0;
                for z in &ZIGZAG[1..] {
                    if q[*z] == 0 {
                        run += 1;
                        continue;
                    }
                    while run > 15 {
                        data.put(ac[0xF0].0, ac[0xF0].1);
                        run -= 16;
                    }
                    data.number(&ac, run, q[*z]);
                    run = 0;
                }
                if run > 0 {
                    data.put(ac[0].0, ac[0].1);
                }
            }
        }
    }
    while data.n != 0 {
        data.put(1, 1);
    }
    out.extend_from_slice(&data.out);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

#[test]
fn a_jpeg_written_here_is_read_with_the_colours_it_was_given() {
    // Flat halves, as the tests below use them, come back as they went in.
    let mut halves: Vec<u8> = Vec::new();
    for _ in 0..8 {
        for i in 0..16 {
            halves.extend_from_slice(if i < 8 { &[128, 64, 32, 255] } else { &[255, 255, 255, 255] });
        }
    }
    let pix = decode_picture(&jpeg_encode(16, 8, &halves, 98)).unwrap();
    assert_eq!((pix.w, pix.h), (16, 8));
    for (i, v) in pix.px.iter().enumerate() {
        let want: [u32; 3] = if i % 16 < 8 { [128, 64, 32] } else { [255, 255, 255] };
        for (c, w) in want.iter().enumerate() {
            assert!((v >> (c * 8) & 255).abs_diff(*w) <= 2, "pixel {i} is {v:08x}");
        }
    }
    // A picture that does not end with a block, with slopes in it: every number of its blocks is written.
    let (w, h) = (21usize, 13usize);
    let mut slopes: Vec<u8> = Vec::new();
    for j in 0..h {
        for i in 0..w {
            slopes.extend_from_slice(&[(i * 12) as u8, (j * 19) as u8, (255 - i * 6 - j * 9) as u8, 255]);
        }
    }
    let pix = decode_picture(&jpeg_encode(w, h, &slopes, 95)).unwrap();
    assert_eq!((pix.w, pix.h), (21, 13));
    for (i, v) in pix.px.iter().enumerate() {
        for c in 0..3 {
            assert!(
                (v >> (c * 8) & 255).abs_diff(slopes[i * 4 + c] as u32) <= 6,
                "pixel {i} is {v:08x}, not {:?}",
                &slopes[i * 4..i * 4 + 3]
            );
        }
    }
}

#[test]
fn an_ink_has_the_colours_its_table_gives_in_fills_shadings_and_pictures() {
    // No ink is white paper and all of it a pure blue, by a table of two entries; the shading runs along x.
    let space = "/ColorSpace << /S [/Separation /Spot /DeviceRGB 5 0 R] /T [/Separation /Spot /DeviceGray 5 0 R] >> /Shading << /A << /ShadingType 2 /ColorSpace [/Separation /Spot /DeviceRGB 5 0 R] /Coords [0 0 40 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >> >> /XObject << /P 6 0 R /J 7 0 R /Q 8 0 R /K 9 0 R >>";
    let table = "<< /FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample 8 /Filter /ASCIIHexDecode /Length 13 >>\nstream\nFFFFFF0000FF>\nendstream";
    let mut grey: Vec<u8> = Vec::new();
    for _ in 0..8 {
        for i in 0..16 {
            let v = if i < 8 { 0u8 } else { 255u8 };
            grey.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let jpeg = jpeg_encode(16, 8, &grey, 95);
    assert!(jpeg.len() > 100);
    let content = "/S cs 1 scn 0 30 10 10 re f 0.5 scn 10 30 10 10 re f 0 scn 20 30 10 10 re f /T cs 1 scn 30 30 10 10 re f q 0 20 40 10 re W n /A sh Q q 20 0 0 10 0 10 cm /P Do Q q 16 0 0 8 0 0 cm /J Do Q q 20 0 0 10 20 10 cm /Q Do Q q 16 0 0 8 20 0 cm /K Do Q";
    let ink = "/ColorSpace [/Separation /Spot /DeviceRGB 5 0 R] /BitsPerComponent 8";
    let shot = drawn(page_pdf_of(
        "40",
        "40",
        content.as_bytes(),
        space,
        &[
            table.as_bytes().to_vec(),
            hex_image(2, 1, ink, "00FF").into_bytes(),
            stream_of(&format!("/Type /XObject /Subtype /Image /Width 16 /Height 8 {ink} /Filter /DCTDecode"), &jpeg),
            hex_image(2, 1, &format!("{ink} /Decode [1 0]"), "00FF").into_bytes(),
            stream_of(
                "/Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8 /Decode [1 0] /Filter /DCTDecode",
                &jpeg,
            ),
        ],
    ));
    assert_eq!(shot.stats.gaps(), 0);
    assert_eq!((shot.word(5, 5), shot.word(25, 5)), (BLUE, WHITE));
    // The same table read as grey, for a space that says so: its first number alone.
    assert_eq!(shot.word(35, 5), BLACK);
    let half = shot.word(15, 5);
    assert!(
        half >> 16 == 0xFFFF && (126..=129).contains(&(half & 255)) && ((half >> 8) & 255) == (half & 255),
        "{half:08x}"
    );
    // The shading goes from paper to the full ink.
    let left = shot.word(2, 15) & 255;
    let right = shot.word(37, 15) & 255;
    assert!(
        left > 230 && right < 25 && shot.word(2, 15) >> 16 == 0xFFFF && shot.word(37, 15) >> 16 == 0xFFFF,
        "{:08x} and {:08x}",
        shot.word(2, 15),
        shot.word(37, 15)
    );
    // Samples are amounts of ink: none is paper.
    assert_eq!((shot.word(2, 25), shot.word(17, 25)), (WHITE, BLUE));
    // A JPEG of one ink: its dark half is no ink, which is paper.
    let none = shot.word(3, 36);
    let full = shot.word(12, 36);
    assert!((none & 255) > 245 && (full & 255) < 10 && full >> 16 == 0xFFFF, "{none:08x} and {full:08x}");
    // Samples and a grey JPEG whose range is turned round.
    assert_eq!((shot.word(22, 25), shot.word(37, 25)), (BLUE, WHITE));
    assert!(
        (shot.word(23, 36) & 255) > 245 && (shot.word(32, 36) & 255) < 10 && (shot.word(32, 36) >> 16) == 0xFF00,
        "{:08x} and {:08x}",
        shot.word(23, 36),
        shot.word(32, 36)
    );
}

#[test]
fn what_a_page_asks_for_and_does_not_get_is_counted_one_kind_beside_another() {
    // A tile to fill with, which is left out.
    let tile = "<< /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 4 4] /XStep 4 /YStep 4 /Resources << >> /Length 12 >>\nstream\n0 0 2 2 re f\nendstream";
    let shot = drawn(page_pdf_with(
        "20",
        "20",
        "/Pattern cs /T scn 0 0 20 20 re f",
        "/Pattern << /T 5 0 R >>",
        &[tile],
    ));
    assert_eq!((shot.stats.gaps(), shot.stats.counts()[0]), (GAP_TILING, 1));
    // Text that is to bound what follows, which is drawn without bounding it.
    let shot = drawn(square_text("7 Tr"));
    assert_eq!((shot.stats.gaps(), shot.stats.counts()[7]), (GAP_CLIP, 1));
    let shot = drawn(square_text("0 Tr"));
    assert_eq!(shot.stats.gaps(), 0);
    // A font with nothing to draw its glyphs from, met twice: the second time it comes from the cache.
    let content = "BT /F 10 Tf (A) Tj ET BT /F 10 Tf (A) Tj ET q 8 0 0 8 0 0 cm BI /W 8 /H 8 /BPC 8 /CS /G /F /LZW ID abcdefgh\nEI Q";
    let shot = drawn(page_pdf_with(
        "20",
        "20",
        content,
        "/Font << /F 5 0 R >>",
        &["<< /Type /Font /Subtype /Type0 /BaseFont /None /Encoding /Identity-H /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /None >>] >>"],
    ));
    assert_eq!(shot.stats.gaps(), GAP_FONT | GAP_IMAGE);
    assert_eq!((shot.stats.counts()[3], shot.stats.counts()[2]), (2, 1));
}

fn t_be32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn t_fixed(out: &mut Vec<u8>, v: f64) {
    let whole = (v * 65536.0 + if v < 0.0 { -0.5 } else { 0.5 }) as i64;
    t_be32(out, whole as u32);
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

/// A profile for colours of kind `space` holding `tags`.
fn t_profile(space: &str, tags: &[(&str, Vec<u8>)]) -> Vec<u8> {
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
fn t_rgb_profile(wide: bool, curve: Vec<u8>) -> Vec<u8> {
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

#[test]
fn colours_with_a_profile_are_shown_as_the_profile_says_fills_samples_a_table_a_jpeg_grey() {
    let wide = t_rgb_profile(true, t_curve(&[563]));
    let soft = t_profile("GRAY", &[("kTRC", t_curve(&[461]))]);
    let flat: Vec<u8> = [128u8, 64, 32, 255].repeat(128);
    let jpeg = jpeg_encode(16, 8, &flat, 98);
    let mid = vec![128u8; 512];
    let grey_jpeg = jpeg_encode(16, 8, &mid, 98);
    assert!(jpeg.len() > 100 && grey_jpeg.len() > 100);
    let space = "/ColorSpace << /W [/ICCBased 5 0 R] /S [/ICCBased 6 0 R] >> /XObject << /P 7 0 R /I 8 0 R /J 9 0 R /G 10 0 R /K 11 0 R /L 12 0 R >>";
    let content = "/W cs 0.50196 0.25098 0.12549 sc 0 30 10 10 re f /S cs 0.50196 sc 10 30 10 10 re f q 10 0 0 10 0 20 cm /P Do Q q 10 0 0 10 10 20 cm /I Do Q q 10 0 0 10 20 20 cm /J Do Q q 10 0 0 10 30 20 cm /G Do Q q 10 0 0 10 0 10 cm /K Do Q q 10 0 0 10 20 10 cm /L Do Q q 10 0 0 10 10 10 cm BI /W 1 /H 1 /BPC 8 /CS /W ID `@0\nEI Q";
    let shot = drawn(page_pdf_of(
        "40",
        "40",
        content.as_bytes(),
        space,
        &[
            stream_of("/N 3", &wide),
            stream_of("/N 1", &soft),
            hex_image(1, 1, "/ColorSpace [/ICCBased 5 0 R] /BitsPerComponent 8", "804020").into_bytes(),
            hex_image(2, 1, "/ColorSpace [/Indexed [/ICCBased 5 0 R] 1 <000000 804020>] /BitsPerComponent 8", "0101").into_bytes(),
            stream_of(
                "/Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace [/ICCBased 5 0 R] /BitsPerComponent 8 /Filter /DCTDecode",
                &jpeg,
            ),
            hex_image(1, 1, "/ColorSpace [/ICCBased 6 0 R] /BitsPerComponent 8", "80").into_bytes(),
            hex_image(2, 1, "/ColorSpace [/Indexed [/ICCBased 6 0 R] 1 <00 80>] /BitsPerComponent 8", "0101").into_bytes(),
            stream_of(
                "/Type /XObject /Subtype /Image /Width 16 /Height 8 /ColorSpace [/ICCBased 6 0 R] /BitsPerComponent 8 /Filter /DCTDecode",
                &grey_jpeg,
            ),
        ],
    ));
    assert_eq!(shot.stats.gaps(), 0);
    // 128, 64, 32 of the wide profile is 139, 57, 11; a grey of 128 with the soft curve is 146.
    for (x, y, tol) in [(5usize, 5usize, 1u32), (5, 15, 1), (15, 15, 1), (25, 15, 4)] {
        let v = shot.word(x, y);
        for (sh, want) in [(0u32, 139u32), (8, 57), (16, 11)] {
            let got = (v >> sh) & 255;
            assert!(got + tol >= want && got <= want + tol, "at {x}, {y}: {v:08x}");
        }
    }
    for (x, y) in [(15usize, 5usize), (35, 15), (5, 25)] {
        assert_eq!(shot.word(x, y), 0xFF92_9292, "at {x}, {y}");
    }
    let seen = shot.word(25, 25);
    assert!(
        (143..=149).contains(&(seen & 255)) && seen == (seen & 255) * 0x010101 | 0xFF00_0000,
        "{seen:08x}"
    );
    // Written inside the content: 96, 64, 48 is 102, 60, 41.
    let v = shot.word(15, 25);
    for (sh, want) in [(0u32, 102u32), (8, 60), (16, 41)] {
        let got = (v >> sh) & 255;
        assert!(got + 1 >= want && got <= want + 1, "{v:08x}");
    }
}
