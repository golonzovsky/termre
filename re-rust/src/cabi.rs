//! The C interface in `re.h`: the functions the reader's shim calls.
use std::cell::Cell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use crate::doc::Pdf;
use crate::extract::extract_page;
use crate::nav::{doc_id, outline, page_links};
use crate::render::{page_text, render_page, render_region, Cache, Shot, Stats};
use crate::text::{Rect, TextPage};

struct Open {
    /// Borrows from `doc`, which is declared after it and so outlives it.
    cache: Cache<'static>,
    text_of: i64,
    text: TextPage,
    drawn: Stats,
    doc: Box<Pdf>,
}

impl Open {
    fn pdf(&self) -> &'static Pdf {
        // The document is on the heap, is never moved or changed, and is dropped after everything that borrows it.
        unsafe { &*(&*self.doc as *const Pdf) }
    }

    /// Makes `self.text` the text of `page`; false if it cannot be read.
    fn read(&mut self, page: u32) -> bool {
        if page as usize >= self.doc.pages.len() {
            return false;
        }
        if self.text_of == page as i64 {
            return true;
        }
        match page_text(self.pdf(), &mut self.cache, page as usize) {
            Ok(t) => {
                self.text = t;
                self.text_of = page as i64;
                true
            }
            Err(_) => false,
        }
    }

    /// Where `y` of page `n`, in PDF space, falls measured down from the page's top; 0 when there is no position.
    fn from_top(&self, n: i64, y: f64) -> f64 {
        if n < 0 || n as usize >= self.doc.pages.len() || y == 0.0 {
            return 0.0;
        }
        match self.doc.page(n as usize) {
            Ok(pg) => pg.y1 - y,
            Err(_) => 0.0,
        }
    }
}

struct Slot(*mut Open);
// A document is used by one call at a time: a call takes it out of the table and puts it back.
unsafe impl Send for Slot {}

static OPENED: Mutex<Option<HashMap<u64, Slot>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);
static QUIET: Once = Once::new();

thread_local! {
    static TRAP: Cell<i32> = const { Cell::new(0) };
}

fn table<T>(f: impl FnOnce(&mut HashMap<u64, Slot>) -> T) -> T {
    let mut g = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

/// Runs `f` on the document behind `handle`, or returns `bad` when there is none or `f` panics.
fn with<T>(handle: u64, bad: T, f: impl FnOnce(&mut Open) -> T) -> T {
    TRAP.with(|t| t.set(0));
    let Some(slot) = table(|t| t.remove(&handle)) else { return bad };
    let state = unsafe { &mut *slot.0 };
    let got = catch_unwind(AssertUnwindSafe(|| f(state)));
    let out = match got {
        Ok(v) => v,
        Err(_) => {
            TRAP.with(|t| t.set(1));
            state.cache = Cache::new();
            state.text_of = -1;
            bad
        }
    };
    table(|t| t.insert(handle, slot));
    out
}

unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    }
}

unsafe fn slice<'a, T>(ptr: *mut T, len: usize) -> &'a mut [T] {
    if ptr.is_null() || len == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(ptr, len)
    }
}

fn put_rgb(s: &Shot, out: &mut [u8]) {
    let w = s.w as usize;
    for (j, line) in out.chunks_exact_mut(w * 3).take(s.h as usize).enumerate() {
        for (o, p) in line.chunks_exact_mut(3).zip(s.row(j).chunks_exact(4)) {
            o.copy_from_slice(&p[..3]);
        }
    }
}

fn put_text(s: &str, out: &mut [u8]) -> i64 {
    if s.len() > out.len() {
        return -(s.len() as i64);
    }
    out[..s.len()].copy_from_slice(s.as_bytes());
    s.len() as i64
}

fn put_rects(rects: &[Rect], out: &mut [f32]) -> i32 {
    let mut n = 0;
    for r in rects {
        if r.x1 <= r.x0 {
            continue;
        }
        if n * 4 + 3 >= out.len() {
            break;
        }
        out[n * 4..n * 4 + 4].copy_from_slice(&[r.x0, r.y0, r.x1, r.y1]);
        n += 1;
    }
    n as i32
}

/// A title or address with nothing in it that would break the line it is written on.
fn one_line(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

/// A handle for the PDF at `path`, 0 if it cannot be read.
///
/// # Safety
/// `path_ptr` points to `path_len` readable bytes. The same holds for every pointer and length pair of the
/// functions below, whose pointers must also be writable where they are not `const`.
#[no_mangle]
pub unsafe extern "C" fn re_open(path_ptr: *const u8, path_len: usize) -> u64 {
    QUIET.call_once(|| std::panic::set_hook(Box::new(|_| {})));
    TRAP.with(|t| t.set(0));
    let path = bytes(path_ptr, path_len);
    let got = catch_unwind(|| {
        let name = std::str::from_utf8(path).ok()?;
        let data = std::fs::read(name).ok()?;
        if data.is_empty() {
            return None;
        }
        let doc = Box::new(Pdf::open(data)?);
        Some(Box::new(Open { cache: Cache::new(), text_of: -1, text: TextPage::empty(), drawn: Stats::default(), doc }))
    });
    match got {
        Ok(Some(open)) => {
            let handle = NEXT.fetch_add(1, Ordering::Relaxed);
            table(|t| t.insert(handle, Slot(Box::into_raw(open))));
            handle
        }
        Ok(None) => 0,
        Err(_) => {
            TRAP.with(|t| t.set(1));
            0
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

#[no_mangle]
pub extern "C" fn re_close(handle: u64) {
    if let Some(slot) = table(|t| t.remove(&handle)) {
        let open = unsafe { Box::from_raw(slot.0) };
        let _ = catch_unwind(AssertUnwindSafe(move || drop(open)));
        // A document is many small pieces, and glibc keeps the room of freed ones unless asked to give it back.
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        unsafe {
            malloc_trim(0);
        }
    }
}

#[no_mangle]
pub extern "C" fn re_page_count(handle: u64) -> i32 {
    with(handle, -1, |s| s.doc.pages.len() as i32)
}

/// Writes the page's width and height in points, as shown (after rotation); false if there is no such page.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_page_size(handle: u64, page: u32, out_ptr: *mut f32, out_len: usize) -> bool {
    let out = slice(out_ptr, out_len);
    with(handle, false, |s| {
        if page as usize >= s.doc.pages.len() || out.len() < 2 {
            return false;
        }
        let Ok(pg) = s.doc.page(page as usize) else { return false };
        let sideways = ((pg.rotate % 180) + 180) % 180 == 90;
        let w = (pg.x1 - pg.x0) as f32;
        let h = (pg.y1 - pg.y0) as f32;
        out[0] = if sideways { h } else { w };
        out[1] = if sideways { w } else { h };
        true
    })
}

/// Draws the page at `zoom` into `out` as RGB rows and writes its pixel size to `dims`. Returns the bytes written,
/// the negated size needed when `out` is too small, or 0 on failure.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_render(handle: u64, page: u32, zoom: f32, out_ptr: *mut u8, out_len: usize, dims_ptr: *mut i32, dims_len: usize) -> i64 {
    let out = slice(out_ptr, out_len);
    let dims = slice(dims_ptr, dims_len);
    with(handle, 0, |s| {
        if page as usize >= s.doc.pages.len() || dims.len() < 2 {
            return 0;
        }
        let Ok(shot) = render_page(s.pdf(), &mut s.cache, page as usize, zoom as f64) else { return 0 };
        s.drawn = shot.stats;
        dims[0] = shot.w as i32;
        dims[1] = shot.h as i32;
        let n = shot.w as usize * shot.h as usize * 3;
        if out.len() < n {
            return -(n as i64);
        }
        put_rgb(&shot, out);
        s.cache.give_back(shot);
        n as i64
    })
}

/// Draws the `w` by `h` pixels of the page at `zoom` whose top left is at `x`, `y` into `out` as RGB rows. Returns
/// the bytes written, the negated size needed when `out` is too small, or 0 on failure.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_render_region(handle: u64, page: u32, zoom: f32, x: i32, y: i32, w: i32, h: i32, out_ptr: *mut u8, out_len: usize) -> i64 {
    if w <= 0 || h <= 0 || w > 32768 || h > 32768 {
        return 0;
    }
    let n = w as usize * h as usize * 3;
    if out_len < n {
        return -(n as i64);
    }
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| {
        if page as usize >= s.doc.pages.len() {
            return 0;
        }
        let Ok(shot) = render_region(s.pdf(), &mut s.cache, page as usize, zoom as f64, x, y, w, h) else { return 0 };
        s.drawn = shot.stats;
        if shot.w as usize * shot.h as usize * 3 != n {
            return 0;
        }
        put_rgb(&shot, out);
        s.cache.give_back(shot);
        n as i64
    })
}

/// What the last draw of this document met and could not draw as the page asks, one bit for each kind (the `GAP_`
/// constants; 0 when the page was drawn as written), and into `counts` how often each kind was met, in bit order.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_gaps(handle: u64, counts_ptr: *mut u64, counts_len: usize) -> u32 {
    let counts = slice(counts_ptr, counts_len);
    with(handle, 0, |s| {
        let n = s.drawn.counts();
        for (c, v) in counts.iter_mut().zip(n) {
            *c = v;
        }
        s.drawn.gaps()
    })
}

/// Writes one rectangle (x0, y0, x1, y1 in points from the page's top left) per line of each place `needle` occurs.
/// Returns how many were written.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_search(handle: u64, page: u32, needle_ptr: *const u8, needle_len: usize, quads_ptr: *mut f32, quads_len: usize) -> i32 {
    let needle = std::str::from_utf8(bytes(needle_ptr, needle_len)).unwrap_or("");
    let quads = slice(quads_ptr, quads_len);
    with(handle, 0, |s| {
        if !s.read(page) {
            return 0;
        }
        put_rects(&s.text.search(needle), quads)
    })
}

/// The text of the line nearest to a point within 24 points; returns its length in bytes.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_line_at(handle: u64, page: u32, x: f32, y: f32, out_ptr: *mut u8, out_len: usize) -> i64 {
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| {
        if !s.read(page) {
            return 0;
        }
        put_text(&s.text.line_at(x, y, 24.0), out)
    })
}

/// The text between two points and its rectangles; `count[0]` receives how many rectangles were written.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn re_select(handle: u64, page: u32, ax: f32, ay: f32, bx: f32, by: f32, quads_ptr: *mut f32, quads_len: usize, text_ptr: *mut u8, text_len: usize, count_ptr: *mut i32, count_len: usize) -> i64 {
    let quads = slice(quads_ptr, quads_len);
    let text = slice(text_ptr, text_len);
    let count = slice(count_ptr, count_len);
    if let Some(c) = count.first_mut() {
        *c = 0;
    }
    with(handle, 0, |s| {
        if !s.read(page) {
            return 0;
        }
        let (picked, rects) = s.text.select(ax, ay, bx, by);
        let n = put_rects(&rects, quads);
        if let Some(c) = count.first_mut() {
            *c = n;
        }
        put_text(&picked, text)
    })
}

/// The box around the page's text, clipped to the page; false when it has none.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_text_bounds(handle: u64, page: u32, out_ptr: *mut f32, out_len: usize) -> bool {
    let out = slice(out_ptr, out_len);
    with(handle, false, |s| {
        if out.len() < 4 || !s.read(page) {
            return false;
        }
        let Ok(pg) = s.doc.page(page as usize) else { return false };
        let w = (pg.x1 - pg.x0) as f32;
        let h = (pg.y1 - pg.y0) as f32;
        let b = s.text.bounds();
        let r = Rect { x0: b.x0.max(0.0), y0: b.y0.max(0.0), x1: b.x1.min(w), y1: b.y1.min(h) };
        if r.x1 <= r.x0 || r.y1 <= r.y0 {
            return false;
        }
        out[..4].copy_from_slice(&[r.x0, r.y0, r.x1, r.y1]);
        true
    })
}

/// The box around everything that leaves a mark on the page, found by drawing it small; false for a blank page.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_content_bounds(handle: u64, page: u32, out_ptr: *mut f32, out_len: usize) -> bool {
    let out = slice(out_ptr, out_len);
    with(handle, false, |s| {
        if out.len() < 4 || page as usize >= s.doc.pages.len() {
            return false;
        }
        let Ok(shot) = render_page(s.pdf(), &mut s.cache, page as usize, 1.0) else { return false };
        let (w, h) = (shot.w as usize, shot.h as usize);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for y in 0..h {
            for (x, v) in shot.row(y).chunks_exact(4).enumerate() {
                if v[0] < 250 || v[1] < 250 || v[2] < 250 {
                    x0 = x0.min(x);
                    x1 = x1.max(x + 1);
                    y0 = y0.min(y);
                    y1 = y + 1;
                }
            }
        }
        s.cache.give_back(shot);
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        out[..4].copy_from_slice(&[x0 as f32, y0 as f32, x1 as f32, y1 as f32]);
        true
    })
}

/// The document's ID as lowercase hex; returns its length, 0 when the file has none.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_doc_id(handle: u64, out_ptr: *mut u8, out_len: usize) -> i64 {
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| put_text(&doc_id(&s.doc), out))
}

/// The outline as lines of `depth<TAB>page<TAB>y<TAB>uri<TAB>title`: page is 0-based or -1, y is in points from the
/// target page's top. Returns the length, or the negated length needed.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_outline(handle: u64, out_ptr: *mut u8, out_len: usize) -> i64 {
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| {
        let mut text = String::new();
        for o in outline(&s.doc) {
            let y = s.from_top(o.page, o.y);
            text.push_str(&format!("{}\t{}\t{}\t{}\t{}\n", o.depth, o.page, y, one_line(&o.uri), one_line(&o.title)));
        }
        put_text(&text, out)
    })
}

/// The page's links as lines of `x0 y0 x1 y1 page y uri`, in points from the page's top left; page is 0-based or -1.
/// Returns the length, or the negated length needed.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
pub unsafe extern "C" fn re_links(handle: u64, page: u32, out_ptr: *mut u8, out_len: usize) -> i64 {
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| {
        if page as usize >= s.doc.pages.len() {
            return 0;
        }
        let Ok(pg) = s.doc.page(page as usize) else { return 0 };
        let Ok(links) = page_links(&s.doc, page as usize) else { return 0 };
        let mut text = String::new();
        for l in links {
            let y = s.from_top(l.page, l.y);
            text.push_str(&format!("{} {} {} {} {} {} {}\n", l.x0 - pg.x0, pg.y1 - l.y1, l.x1 - pg.x0, pg.y1 - l.y0, l.page, y, one_line(&l.uri)));
        }
        put_text(&text, out)
    })
}

/// The events of one page for the Markdown writer (see `extract_page`), with pictures written into `dir`.
/// `images[0]` is how many pictures earlier pages wrote and receives the new total. Returns the length, the negated
/// length needed, or 0 on failure.
///
/// # Safety
/// See `re_open`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn re_extract_page(handle: u64, page: u32, scale: f32, black: u32, white: u32, dir_ptr: *const u8, dir_len: usize, images_ptr: *mut u32, images_len: usize, out_ptr: *mut u8, out_len: usize) -> i64 {
    let dir = std::str::from_utf8(bytes(dir_ptr, dir_len)).unwrap_or(".");
    let images = slice(images_ptr, images_len);
    let out = slice(out_ptr, out_len);
    with(handle, 0, |s| {
        if page as usize >= s.doc.pages.len() || images.is_empty() {
            return 0;
        }
        let mut events = Vec::new();
        let Ok(made) = extract_page(s.pdf(), &mut s.cache, page as usize, scale, black, white, dir, images[0], &mut events) else { return 0 };
        if events.len() > out.len() {
            return -(events.len() as i64);
        }
        out[..events.len()].copy_from_slice(&events);
        images[0] += made;
        events.len() as i64
    })
}

// The names the reader's shim and the measuring tools call for the Blood runtime.
#[no_mangle]
pub extern "C" fn blood_thread_enter() -> i32 {
    0
}

#[no_mangle]
pub extern "C" fn blood_thread_leave() {}

/// 1 when the last call on this thread ended in a panic that was caught, else 0.
#[no_mangle]
pub extern "C" fn blood_last_trap_code() -> i32 {
    TRAP.with(|t| t.get())
}

#[no_mangle]
pub extern "C" fn blood_last_trap_msg() -> *const std::ffi::c_char {
    if TRAP.with(|t| t.get()) != 0 {
        c"panic".as_ptr()
    } else {
        c"".as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn blood_cdylib_last_trap() -> i32 {
    TRAP.with(|t| t.get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Stats;

    #[test]
    fn rows_go_out_as_three_bytes_a_pixel_whatever_the_width() {
        for w in [1usize, 7, 8, 9, 16, 21] {
            let (h, m) = (3usize, 2usize);
            let px: Vec<u8> = (0..(w + 2 * m) * (h + 2 * m)).flat_map(|i| ((i as u64 * 2654435761 % 4294967296) as u32).to_le_bytes()).collect();
            let shot = Shot { w: w as u32, h: h as u32, px, stats: Stats::default(), margin: m as u32 };
            let mut out = vec![0xAAu8; w * h * 3 + 2];
            put_rgb(&shot, &mut out[..w * h * 3]);
            for j in 0..h {
                for i in 0..w {
                    let (at, word) = ((j * w + i) * 3, shot.word(i, j));
                    assert_eq!((out[at] as u32, out[at + 1] as u32, out[at + 2] as u32), (word & 255, word >> 8 & 255, word >> 16 & 255));
                }
            }
            assert_eq!((out[w * h * 3], out[w * h * 3 + 1]), (0xAA, 0xAA));
        }
    }

    #[test]
    fn a_file_is_opened_measured_drawn_and_closed_through_the_c_interface() {
        let pdf = crate::doc::tests::page_pdf("40", "30", "1 0 0 rg 10 10 20 10 re f");
        let path = std::env::temp_dir().join(format!("re-cabi-{}.pdf", std::process::id()));
        std::fs::write(&path, pdf).unwrap();
        let name = path.to_str().unwrap().as_bytes();
        unsafe {
            let h = re_open(name.as_ptr(), name.len());
            assert_ne!(h, 0);
            assert_eq!(re_page_count(h), 1);
            let mut size = [0f32; 2];
            assert!(re_page_size(h, 0, size.as_mut_ptr(), 2));
            assert_eq!(size, [40.0, 30.0]);
            assert!(!re_page_size(h, 1, size.as_mut_ptr(), 2));
            let mut dims = [0i32; 2];
            let mut small = [0u8; 16];
            assert_eq!(re_render(h, 0, 2.0, small.as_mut_ptr(), small.len(), dims.as_mut_ptr(), 2), -(80 * 60 * 3));
            let mut out = vec![0u8; 80 * 60 * 3];
            assert_eq!(re_render(h, 0, 2.0, out.as_mut_ptr(), out.len(), dims.as_mut_ptr(), 2), 80 * 60 * 3);
            assert_eq!(dims, [80, 60]);
            let at = |x: usize, y: usize| (out[(y * 80 + x) * 3], out[(y * 80 + x) * 3 + 1], out[(y * 80 + x) * 3 + 2]);
            assert_eq!((at(5, 5), at(30, 30), at(70, 30)), ((255, 255, 255), (255, 0, 0), (255, 255, 255)));
            let mut part = vec![0u8; 10 * 10 * 3];
            assert_eq!(re_render_region(h, 0, 2.0, 25, 25, 10, 10, part.as_mut_ptr(), part.len()), 300);
            assert_eq!((part[0], part[1], part[2]), (255, 0, 0));
            let mut bounds = [0f32; 4];
            assert!(re_content_bounds(h, 0, bounds.as_mut_ptr(), 4));
            assert_eq!(bounds, [10.0, 10.0, 30.0, 20.0]);
            let mut counts = [0u64; 8];
            assert_eq!(re_gaps(h, counts.as_mut_ptr(), 8), 0);
            re_close(h);
            assert_eq!(re_page_count(h), -1);
            assert_eq!(re_render(h, 0, 2.0, out.as_mut_ptr(), out.len(), dims.as_mut_ptr(), 2), 0);
            let missing = b"/nonexistent/re-cabi.pdf";
            assert_eq!(re_open(missing.as_ptr(), missing.len()), 0);
        }
        std::fs::remove_file(&path).unwrap();
    }
}
