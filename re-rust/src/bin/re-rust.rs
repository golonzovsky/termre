use re::doc::Pdf;
use re::extract::png_bytes;
use re::nav::{doc_id, outline, page_links};
use re::render::{page_text, render_page, Cache};
use std::time::Instant;

fn open_file(path: &str) -> Option<Pdf> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{path}: {e}");
            return None;
        }
    };
    let p = Pdf::open(data);
    if p.is_none() {
        eprintln!("{path}: not a PDF that can be read");
    }
    p
}

fn page_arg(args: &[String], i: usize) -> usize {
    args.get(i).and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).max(1) - 1
}

fn render_cmd(args: &[String]) -> u8 {
    if args.len() < 4 {
        return 2;
    }
    let page = page_arg(args, 1);
    let zoom: f64 = args[2].parse().unwrap_or(1.0);
    let t0 = Instant::now();
    let Some(p) = open_file(&args[0]) else { return 3 };
    let t1 = Instant::now();
    let mut cache = Cache::new();
    let shot = match render_page(&p, &mut cache, page, zoom) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e:?}");
            return 3;
        }
    };
    let t2 = Instant::now();
    let st = shot.stats;
    let Some(png) = png_bytes(&shot.rgba(), shot.w, shot.h) else { return 4 };
    if std::fs::write(&args[3], png).is_err() {
        return 4;
    }
    println!(
        "pages={} size={}x{} open_ms={} render_ms={} glyphs={} missing={} fonts_failed={} images={} drawn={} shadings={} errors={} tilings={} groups={} masks={} clips={} gaps={}",
        p.pages.len(),
        shot.w,
        shot.h,
        (t1 - t0).as_millis(),
        (t2 - t1).as_millis(),
        st.glyphs,
        st.missing,
        st.fonts_failed,
        st.images,
        st.drawn,
        st.shadings,
        st.errors,
        st.tilings,
        st.groups,
        st.masks,
        st.clips,
        st.gaps()
    );
    0
}

fn text_cmd(args: &[String], query: &str) -> u8 {
    if args.len() < 2 {
        return 2;
    }
    let page = page_arg(args, 1);
    let Some(p) = open_file(&args[0]) else { return 3 };
    let t0 = Instant::now();
    let mut cache = Cache::new();
    let t = match page_text(&p, &mut cache, page) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{e:?}");
            return 3;
        }
    };
    let ms = t0.elapsed().as_millis();
    if query.is_empty() {
        print!("{}", t.text());
        return 0;
    }
    let mut out = String::new();
    let mut n = 0;
    for r in t.search(query) {
        if r.x1 <= r.x0 {
            n += 1;
        } else {
            out.push_str(&format!("{} {} {} {}\n", r.x0, r.y0, r.x1, r.y1));
        }
    }
    print!("hits={n} extract_ms={ms}\n{out}");
    0
}

fn nav_cmd(args: &[String], links: bool) -> u8 {
    if args.is_empty() {
        return 2;
    }
    let Some(p) = open_file(&args[0]) else { return 3 };
    let mut out = String::new();
    if links {
        if let Ok(all) = page_links(&p, page_arg(args, 1)) {
            for l in all {
                out.push_str(&format!("{} {} {} {} page={} {}\n", l.x0, l.y0, l.x1, l.y1, l.page + 1, l.uri));
            }
        }
    } else {
        out.push_str(&format!("id={}\n", doc_id(&p)));
        for o in outline(&p) {
            out.push_str(&format!("{}\t{}\t{}\n", o.depth, o.page + 1, o.title));
        }
    }
    print!("{out}");
    0
}

/// Draws `count` pages from `first` `passes` times with one cache, for timing.
fn bench_cmd(args: &[String]) -> u8 {
    if args.len() < 5 {
        return 2;
    }
    let Some(p) = open_file(&args[0]) else { return 3 };
    if p.pages.is_empty() {
        return 3;
    }
    let first = page_arg(args, 1);
    let count: usize = args[2].parse().unwrap_or(1);
    let zoom: f64 = args[3].parse().unwrap_or(2.0);
    let passes: usize = args[4].parse().unwrap_or(1);
    let mut cache = Cache::new();
    let mut sum: u64 = 0;
    for pass in 0..passes {
        let t0 = Instant::now();
        for i in 0..count {
            let n = (first + i).min(p.pages.len() - 1);
            if let Ok(shot) = render_page(&p, &mut cache, n, zoom) {
                sum += (shot.word(shot.w as usize / 2, shot.h as usize / 2) & 255) as u64;
                cache.give_back(shot);
            }
        }
        eprintln!("pass {pass}: {} ms for {count} pages; fonts {} glyph paths {} image px {}", t0.elapsed().as_millis(), cache.font_count(), cache.glyph_path_count(), cache.image_pixels());
    }
    println!("{sum}");
    0
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: re-rust [render] FILE PAGE ZOOM OUT.png | re-rust text FILE PAGE | re-rust search FILE PAGE QUERY | re-rust outline FILE | re-rust links FILE PAGE | re-rust bench FILE FIRST COUNT ZOOM PASSES");
        return 2.into();
    }
    let rest = &args[1..];
    let code = match args[0].as_str() {
        "text" => text_cmd(rest, ""),
        "search" if args.len() >= 4 => text_cmd(rest, &args[3]),
        "bench" => bench_cmd(rest),
        "outline" => nav_cmd(rest, false),
        "links" => nav_cmd(rest, true),
        "render" => render_cmd(rest),
        _ => render_cmd(&args),
    };
    code.into()
}
