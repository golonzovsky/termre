//! Where a document leads: its outline, the links on a page, the destinations they name, and the document's id.
use std::collections::{HashMap, HashSet};

use crate::doc::{bare, Kind, Object, Pdf, R};

#[derive(Clone, Debug)]
pub struct OutlineItem {
    pub title: String,
    pub depth: u32,
    pub page: i64,
    pub x: f64,
    pub y: f64,
    pub uri: String,
}

#[derive(Clone, Debug)]
pub struct Link {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub page: i64,
    pub x: f64,
    pub y: f64,
    pub uri: String,
}

struct Target {
    page: i64,
    x: f64,
    y: f64,
    uri: String,
}

impl Target {
    fn none() -> Target {
        Target {
            page: -1,
            x: 0.0,
            y: 0.0,
            uri: String::new(),
        }
    }
}

struct Nav<'a> {
    /// A page's index by its object number.
    pages: HashMap<u32, i64>,
    dests: Option<&'a Object>,
    names: Option<&'a Object>,
}

const NAV_MAX_ITEMS: usize = 100_000;
const NAV_MAX_DEPTH: u32 = 64;
const PDFDOC_18: [u32; 8] = [0x2D8, 0x2C7, 0x2C6, 0x2D9, 0x2DD, 0x2DB, 0x2DA, 0x2DC];
const PDFDOC_80: [u32; 33] = [
    0x2022, 0x2020, 0x2021, 0x2026, 0x2014, 0x2013, 0x192, 0x2044, 0x2039, 0x203A, 0x2212, 0x2030, 0x201E, 0x201C, 0x201D, 0x2018, 0x2019, 0x201A, 0x2122,
    0xFB01, 0xFB02, 0x141, 0x152, 0x160, 0x178, 0x17D, 0x131, 0x142, 0x153, 0x161, 0x17E, 0, 0x20AC,
];

fn push_text(s: &mut String, c: u32) {
    if (c >= 32 && c != 127) || c == 9 || c == 10 {
        s.push(char::from_u32(c).unwrap_or('\u{FFFD}'));
    }
}

fn utf16_text(b: &[u8], big: bool) -> String {
    let hi = if big { 0 } else { 1 };
    let mut units: Vec<u32> = Vec::new();
    let mut i = 2;
    while i + 1 < b.len() {
        units.push(b[i + hi] as u32 * 256 + b[i + 1 - hi] as u32);
        i += 2;
    }
    let mut out = String::new();
    let n = units.len();
    let mut k = 0;
    while k < n {
        let c = units[k];
        // ESC lang [country] ESC is an embedded language code, not text.
        if c == 27 && k + 2 < n && units[k + 2] == 27 {
            k += 3;
        } else if c == 27 && k + 3 < n && units[k + 3] == 27 {
            k += 4;
        } else if (0xD800..0xDC00).contains(&c) && k + 1 < n && (0xDC00..0xE000).contains(&units[k + 1]) {
            push_text(&mut out, 0x10000 + (c - 0xD800) * 1024 + units[k + 1] - 0xDC00);
            k += 2;
        } else {
            push_text(&mut out, if (0xD800..0xE000).contains(&c) { 0xFFFD } else { c });
            k += 1;
        }
    }
    out
}

pub fn pdf_text(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        return utf16_text(b, true);
    }
    if b.starts_with(&[0xFF, 0xFE]) {
        return utf16_text(b, false);
    }
    let mut out = String::new();
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        for c in String::from_utf8_lossy(&b[3..]).chars() {
            push_text(&mut out, c as u32);
        }
        return out;
    }
    for &x in b {
        let c = x as u32;
        push_text(
            &mut out,
            if (0x18..0x20).contains(&c) {
                PDFDOC_18[(c - 0x18) as usize]
            } else if (0x80..=0xA0).contains(&c) {
                PDFDOC_80[(c - 0x80) as usize]
            } else {
                c
            },
        );
    }
    out
}

fn key_bytes(p: &Pdf, id: &Object) -> Vec<u8> {
    if p.kind(id) == Kind::Name {
        return p.text(id).into_bytes();
    }
    p.bytes(id).to_vec()
}

fn cmp_bytes(a: &[u8], b: &[u8]) -> i64 {
    let n = a.len().min(b.len());
    for i in 0..n {
        if a[i] != b[i] {
            return a[i] as i64 - b[i] as i64;
        }
    }
    a.len() as i64 - b.len() as i64
}

fn cmp_key(p: &Pdf, id: &Object, key: &[u8]) -> i64 {
    match p.resolve(id) {
        Some(k) => cmp_bytes(p.bytes(k), key),
        None => -1,
    }
}

fn name_lookup<'a>(p: &'a Pdf, node: &'a Object, key: &[u8], depth: u64, fuel: &mut u64) -> Option<&'a Object> {
    if depth > 32 || *fuel == 0 {
        return None;
    }
    *fuel -= 1;
    if let Some(names) = p.get(node, "Names") {
        let kv = p.items(names);
        let n = kv.len() / 2;
        let mut lo = 0;
        let mut hi = n;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let c = cmp_key(p, &kv[mid * 2], key);
            if c == 0 {
                return Some(&kv[mid * 2 + 1]);
            }
            if c < 0 {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        // Some producers leave the leaf unsorted.
        for i in 0..n {
            if cmp_key(p, &kv[i * 2], key) == 0 {
                return Some(&kv[i * 2 + 1]);
            }
        }
    }
    if let Some(kids) = p.get(node, "Kids") {
        for k in p.items(kids) {
            let Some(kid) = p.resolve(k) else { continue };
            if let Some(l) = p.get(kid, "Limits") {
                let lim = p.items(l);
                if lim.len() == 2 && (cmp_key(p, &lim[0], key) > 0 || cmp_key(p, &lim[1], key) < 0) {
                    continue;
                }
            }
            if let Some(v) = name_lookup(p, kid, key, depth + 1, fuel) {
                return Some(v);
            }
        }
    }
    None
}

impl<'a> Nav<'a> {
    fn open(p: &'a Pdf) -> Nav<'a> {
        let mut pages: HashMap<u32, i64> = HashMap::new();
        for (i, page) in p.pages.iter().enumerate() {
            let num = page.id.0;
            if num != 0 {
                pages.entry(num).or_insert(i as i64);
            }
        }
        let mut nav = Nav {
            pages,
            dests: None,
            names: None,
        };
        if let Some(root) = p.catalog() {
            nav.dests = p.get(root, "Dests");
            if let Some(names) = p.get(root, "Names") {
                nav.names = p.get(names, "Dests");
            }
        }
        nav
    }
}

fn coord(p: &Pdf, a: &[Object], i: usize) -> f64 {
    match a.get(i).and_then(|v| p.resolve(v)) {
        Some(v) => p.num(v),
        None => 0.0,
    }
}

fn explicit_dest(p: &Pdf, nav: &Nav, a: &[Object]) -> Target {
    let mut t = Target::none();
    if a.is_empty() {
        return t;
    }
    match p.kind(&a[0]) {
        Kind::Ref(num) => {
            t.page = nav.pages.get(&num).copied().unwrap_or(-1);
            if t.page < 0 {
                if let Some(v) = p.resolve(&a[0]) {
                    if p.kind(v) == Kind::Int {
                        t.page = p.num(v) as i64;
                    }
                }
            }
        }
        Kind::Int => t.page = p.num(&a[0]) as i64,
        _ => {}
    }
    if t.page < 0 || t.page >= p.pages.len() as i64 {
        return Target::none();
    }
    if a.len() < 2 {
        return t;
    }
    let Some(f) = p.resolve(&a[1]) else { return t };
    match bare(&p.text(f)).as_str() {
        "XYZ" => {
            t.x = coord(p, a, 2);
            t.y = coord(p, a, 3);
        }
        "FitH" | "FitBH" => t.y = coord(p, a, 2),
        "FitV" | "FitBV" => t.x = coord(p, a, 2),
        "FitR" => {
            t.x = coord(p, a, 2);
            t.y = coord(p, a, 5);
        }
        _ => {}
    }
    t
}

fn dest_target<'a>(p: &'a Pdf, nav: &Nav<'a>, id: &'a Object, depth: u64) -> Target {
    if depth > 8 {
        return Target::none();
    }
    match p.kind(id) {
        Kind::Array => explicit_dest(p, nav, p.items(id)),
        Kind::Dict => match p.get(id, "D") {
            Some(d) => dest_target(p, nav, d, depth + 1),
            None => Target::none(),
        },
        Kind::Name | Kind::Str => {
            let key = key_bytes(p, id);
            let mut hit: Option<&Object> = None;
            if let Some(d) = nav.dests {
                hit = std::str::from_utf8(&key).ok().and_then(|k| p.raw(d, k));
            }
            if hit.is_none() {
                let mut fuel: u64 = 100_000;
                if let Some(tree) = nav.names {
                    hit = name_lookup(p, tree, &key, 0, &mut fuel);
                }
            }
            match hit.and_then(|raw| p.resolve(raw)) {
                Some(v) => dest_target(p, nav, v, depth + 1),
                None => Target::none(),
            }
        }
        _ => Target::none(),
    }
}

fn target_of<'a>(p: &'a Pdf, nav: &Nav<'a>, item: &'a Object) -> Target {
    if let Some(d) = p.get(item, "Dest") {
        return dest_target(p, nav, d, 0);
    }
    let Some(a) = p.get(item, "A") else { return Target::none() };
    let s = bare(&p.name_of(a, "S"));
    if s == "GoTo" {
        if let Some(d) = p.get(a, "D") {
            return dest_target(p, nav, d, 0);
        }
    }
    if s == "URI" {
        if let Some(u) = p.get(a, "URI") {
            return Target {
                uri: uri_text(p.bytes(u)),
                ..Target::none()
            };
        }
    }
    Target::none()
}

fn uri_text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => pdf_text(b),
    }
}

fn walk_outline<'a>(p: &'a Pdf, nav: &Nav<'a>, parent: &'a Object, depth: u32, seen: &mut HashSet<u32>, out: &mut Vec<OutlineItem>) {
    if depth >= NAV_MAX_DEPTH {
        return;
    }
    let mut from = parent;
    let mut key = "First";
    while out.len() < NAV_MAX_ITEMS {
        let num = p.ref_num(from, key);
        if num != 0 && !seen.insert(num) {
            return;
        }
        let Some(item) = p.get(from, key) else { return };
        if p.kind(item) != Kind::Dict {
            return;
        }
        let title = match p.get(item, "Title") {
            Some(t) => pdf_text(p.bytes(t)),
            None => String::new(),
        };
        let t = target_of(p, nav, item);
        out.push(OutlineItem {
            title,
            depth,
            page: t.page,
            x: t.x,
            y: t.y,
            uri: t.uri,
        });
        walk_outline(p, nav, item, depth + 1, seen, out);
        from = item;
        key = "Next";
    }
}

pub fn outline(p: &Pdf) -> Vec<OutlineItem> {
    let mut out: Vec<OutlineItem> = Vec::new();
    let Some(root) = p.catalog() else { return out };
    let Some(top) = p.get(root, "Outlines") else { return out };
    let nav = Nav::open(p);
    let mut seen: HashSet<u32> = HashSet::new();
    walk_outline(p, &nav, top, 0, &mut seen, &mut out);
    out
}

/// The smaller of two: the first when they are equal, the other when one is not a number.
fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        b
    } else if b.is_nan() || b >= a {
        a
    } else {
        b
    }
}

/// The larger of two: the first when they are equal, the other when one is not a number.
fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() {
        b
    } else if b.is_nan() || b <= a {
        a
    } else {
        b
    }
}

fn link_of<'a>(p: &'a Pdf, nav: &Nav<'a>, annot: &'a Object) -> Option<Link> {
    let a = p.resolve(annot)?;
    if bare(&p.name_of(a, "Subtype")) != "Link" {
        return None;
    }
    let r = p.nums(p.get(a, "Rect")?);
    if r.len() < 4 {
        return None;
    }
    let t = target_of(p, nav, a);
    Some(Link {
        x0: min(r[0], r[2]),
        y0: min(r[1], r[3]),
        x1: max(r[0], r[2]),
        y1: max(r[1], r[3]),
        page: t.page,
        x: t.x,
        y: t.y,
        uri: t.uri,
    })
}

pub fn page_links(p: &Pdf, n: usize) -> R<Vec<Link>> {
    let mut out: Vec<Link> = Vec::new();
    if n >= p.pages.len() {
        return Ok(out);
    }
    let page = p.page(n)?.obj;
    let Some(annots) = p.get(page, "Annots") else { return Ok(out) };
    let nav = Nav::open(p);
    for it in p.items(annots) {
        if let Some(l) = link_of(p, &nav, it) {
            out.push(l);
        }
    }
    Ok(out)
}

fn to_hex(b: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(DIGITS[(x >> 4) as usize] as char);
        s.push(DIGITS[(x & 15) as usize] as char);
    }
    s
}

/// The first string of the trailer's `/ID` in lowercase hex; "" when the file has none.
pub fn doc_id(p: &Pdf) -> String {
    let Some(arr) = p.trailer_get("ID") else { return String::new() };
    let two = p.items(arr);
    if two.len() == 2 {
        let id = p.bytes(&two[0]);
        if !id.is_empty() {
            return to_hex(id);
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAV_PDF: &str = "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Names << /Dests << /Kids [12 0 R 13 0 R] >> >> /Dests << /Old [4 0 R /FitH 300] >> >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 400] >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /Annots [9 0 R 10 0 R 11 0 R] >>\nendobj\n4 0 obj\n<< /Type /Page /Parent 2 0 R >>\nendobj\n5 0 obj\n<< /Type /Outlines /First 6 0 R /Last 8 0 R /Count 3 >>\nendobj\n6 0 obj\n<< /Title (One) /Parent 5 0 R /First 7 0 R /Last 7 0 R /Next 8 0 R /Dest [3 0 R /XYZ 10 390.5 null] >>\nendobj\n7 0 obj\n<< /Title <FEFF00C4D83DDE00> /Parent 6 0 R /A << /S /GoTo /D (chap.2) >> >>\nendobj\n8 0 obj\n<< /Title (Loop) /Parent 5 0 R /Next 6 0 R /Dest /Old >>\nendobj\n9 0 obj\n<< /Type /Annot /Subtype /Link /Rect [110 40 10 20] /A << /S /URI /URI (https://example.com/a?b=1) >> >>\nendobj\n10 0 obj\n<< /Type /Annot /Subtype /Link /Rect [10 50 110 70] /A << /S /GoTo /D [4 0 R /FitR 5 6 7 8] >> >>\nendobj\n11 0 obj\n<< /Type /Annot /Subtype /Text /Rect [0 0 1 1] >>\nendobj\n12 0 obj\n<< /Limits [(a) (b)] /Names [(a) [3 0 R /Fit] (b) [3 0 R /Fit]] >>\nendobj\n13 0 obj\n<< /Limits [(chap.1) (chap.3)] /Names [(chap.3) [3 0 R /Fit] (chap.1) [3 0 R /Fit] (chap.2) << /D [4 0 R /XYZ null 222 0] >>] >>\nendobj\nxref\n0 14\n0000000000 65535 f \n0000000009 00000 n \n0000000158 00000 n \n0000000245 00000 n \n0000000322 00000 n \n0000000369 00000 n \n0000000440 00000 n \n0000000558 00000 n \n0000000649 00000 n \n0000000721 00000 n \n0000000841 00000 n \n0000000955 00000 n \n0000001021 00000 n \n0000001104 00000 n \ntrailer\n<< /Size 14 /Root 1 0 R /ID [<0AFf10> (x)] >>\nstartxref\n1249\n%%EOF\n";

    /// A PDF of `objs`, numbered from 1 with the catalog first; `trailer` is added to the trailer.
    fn pdf_of(objs: &[&str], trailer: &str) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, o).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for a in at {
            out.extend_from_slice(format!("{:010} 00000 n \n", a).as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R {} >>\nstartxref\n{}\n%%EOF\n", objs.len() + 1, trailer, xref).as_bytes());
        out
    }

    /// Three pages, an outline of two levels, a name tree of two leaves and four annotations on the first page.
    fn book() -> Pdf {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Names << /Dests 12 0 R >> >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 500] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [15 0 R 16 0 R 17 0 R 18 0 R 19 0 R 20 0 R] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Outlines /First 7 0 R /Last 11 0 R /Count 5 >>",
            "<< /Title (Part One) /Parent 6 0 R /First 8 0 R /Last 9 0 R /Count 2 /Next 10 0 R /Dest [3 0 R /XYZ 72 720.25 0] >>",
            "<< /Title (Named) /Parent 7 0 R /Next 9 0 R /Dest (sec:two) >>",
            "<< /Title (Action) /Parent 7 0 R /Prev 8 0 R /A << /S /GoTo /D [5 0 R /FitH 444] >> >>",
            "<< /Title (Web) /Parent 6 0 R /Prev 7 0 R /Next 11 0 R /A << /S /URI /URI (https://example.org/toc) >> >>",
            "<< /Title <FEFF042D043F0438043B043E0433> /Parent 6 0 R /Prev 10 0 R /A << /S /GoTo /D (sec:three) >> >>",
            "<< /Kids [13 0 R 14 0 R] >>",
            "<< /Limits [(app:a) (app:b)] /Names [(app:a) [3 0 R /Fit] (app:b) [3 0 R /Fit]] >>",
            "<< /Limits [(sec:one) (sec:two)] /Names [(sec:one) [3 0 R /Fit] (sec:three) << /D [5 0 R /XYZ 10 20 0] >> (sec:two) [4 0 R /FitV 33]] >>",
            "<< /Type /Annot /Subtype /Link /Rect [200 700 100 680] /A << /S /URI /URI (https://example.org/x) >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 20 110 40] /Dest (sec:two) >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 50 110 70] /A << /S /GoTo /D [5 0 R /XYZ 5 6 0] >> >>",
            "<< /Type /Annot /Subtype /Widget /Rect [0 0 1 1] >>",
            "<< /Type /Annot /Subtype /Link /Rect [1 2 3 4] /Dest [1 /FitBH 9] >>",
            "<< /Type /Annot /Subtype /Link /Rect [1 2 3 4] /Dest (sec:none) >>",
        ];
        Pdf::open(pdf_of(&objs, "/ID [<00A1b2C3D4E5F6FF> <1234>]")).unwrap()
    }

    #[test]
    fn pdf_text_decodes_utf_16_in_both_byte_orders() {
        assert_eq!(pdf_text(&[0xFE, 0xFF, 0, b'A', 0xD8, 0x3D, 0xDE, 0x00, 0, b'z']), "A\u{1F600}z");
        assert_eq!(pdf_text(&[0xFF, 0xFE, b'A', 0, 0x3D, 0xD8, 0x00, 0xDE]), "A\u{1F600}");
        assert_eq!(pdf_text(&[0xFE, 0xFF, 0xD8, 0x3D, 0, b'z', 0]), "\u{FFFD}z");
        assert_eq!(pdf_text(&[0xFE, 0xFF, 0, 27, b'e', b'n', 0, 27, 0, b'A']), "A");
    }

    #[test]
    fn pdf_text_decodes_utf_8_and_pdfdocencoding() {
        assert_eq!(pdf_text(&[0xEF, 0xBB, 0xBF, 0xC3, 0xA9]), "\u{E9}");
        assert_eq!(
            pdf_text(&[0x18, 0x1F, 0x80, 0x85, 0x8A, 0x92, 0x93, 0x9E, 0x9F, 0xA0, 0xE9]),
            "\u{2D8}\u{2DC}\u{2022}\u{2013}\u{2212}\u{2122}\u{FB01}\u{17E}\u{20AC}\u{E9}"
        );
        assert_eq!(pdf_text(b"Plain (ASCII) ~"), "Plain (ASCII) ~");
        assert_eq!(pdf_text(&[b'a', 0, 13, 9, 127, 10, b'b']), "a\t\nb");
        assert_eq!(pdf_text(&[]), "");
    }

    #[test]
    fn outline_is_depth_first_resolves_names_and_stops_at_a_cycle() {
        let p = Pdf::open(NAV_PDF.as_bytes().to_vec()).unwrap();
        let o = outline(&p);
        assert_eq!(o.len(), 3);
        assert!(o[0].title == "One" && o[0].depth == 0 && o[0].page == 0 && o[0].x == 10.0 && o[0].y == 390.5);
        assert!(o[1].title == "\u{C4}\u{1F600}" && o[1].depth == 1 && o[1].page == 1 && o[1].x == 0.0 && o[1].y == 222.0);
        assert!(o[2].title == "Loop" && o[2].depth == 0 && o[2].page == 1 && o[2].y == 300.0);
    }

    #[test]
    fn page_links_reads_uri_and_goto_links() {
        let p = Pdf::open(NAV_PDF.as_bytes().to_vec()).unwrap();
        let l = page_links(&p, 0).unwrap();
        assert_eq!(l.len(), 2);
        assert!(l[0].x0 == 10.0 && l[0].y0 == 20.0 && l[0].x1 == 110.0 && l[0].y1 == 40.0);
        assert!(l[0].page == -1 && l[0].uri == "https://example.com/a?b=1");
        assert!(l[1].page == 1 && l[1].x == 5.0 && l[1].y == 8.0 && l[1].uri.is_empty());
        assert_eq!(page_links(&p, 1).unwrap().len(), 0);
        assert_eq!(page_links(&p, 9).unwrap().len(), 0);
    }

    #[test]
    fn doc_id_is_the_first_id_string_in_hex() {
        let p = Pdf::open(NAV_PDF.as_bytes().to_vec()).unwrap();
        assert_eq!(doc_id(&p), "0aff10");
        let q = Pdf::open(NAV_PDF.replace("/ID [", "/IX [").into_bytes()).unwrap();
        assert_eq!(doc_id(&q), "");
    }

    #[test]
    fn an_outline_of_two_levels_reaches_pages_by_array_name_and_action() {
        let p = book();
        assert_eq!(p.pages.len(), 3);
        let o = outline(&p);
        let got: Vec<(&str, u32, i64, f64, f64, &str)> = o.iter().map(|i| (i.title.as_str(), i.depth, i.page, i.x, i.y, i.uri.as_str())).collect();
        assert_eq!(
            got,
            vec![
                ("Part One", 0, 0, 72.0, 720.25, ""),
                ("Named", 1, 1, 33.0, 0.0, ""),
                ("Action", 1, 2, 0.0, 444.0, ""),
                ("Web", 0, -1, 0.0, 0.0, "https://example.org/toc"),
                ("\u{42d}\u{43f}\u{438}\u{43b}\u{43e}\u{433}", 0, 2, 10.0, 20.0, ""),
            ]
        );
    }

    #[test]
    fn a_page_has_links_of_both_kinds_and_other_annotations_are_left_out() {
        let p = book();
        let l = page_links(&p, 0).unwrap();
        let got: Vec<(f64, f64, f64, f64, i64, f64, f64, &str)> = l.iter().map(|k| (k.x0, k.y0, k.x1, k.y1, k.page, k.x, k.y, k.uri.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (100.0, 680.0, 200.0, 700.0, -1, 0.0, 0.0, "https://example.org/x"),
                (10.0, 20.0, 110.0, 40.0, 1, 33.0, 0.0, ""),
                (10.0, 50.0, 110.0, 70.0, 2, 5.0, 6.0, ""),
                (1.0, 2.0, 3.0, 4.0, 1, 0.0, 9.0, ""),
                (1.0, 2.0, 3.0, 4.0, -1, 0.0, 0.0, ""),
            ]
        );
        assert!(page_links(&p, 1).unwrap().is_empty());
        assert!(page_links(&p, 2).unwrap().is_empty());
        assert!(page_links(&p, 3).unwrap().is_empty());
    }

    #[test]
    fn doc_id_is_lowercase_hex_of_a_pair_whose_first_is_not_empty() {
        assert_eq!(doc_id(&book()), "00a1b2c3d4e5f6ff");
        let page = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] >>",
        ];
        assert_eq!(doc_id(&Pdf::open(pdf_of(&page, "/ID [(\\000Az\\377) (b)]")).unwrap()), "00417aff");
        assert_eq!(doc_id(&Pdf::open(pdf_of(&page, "/ID [() (b)]")).unwrap()), "");
        assert_eq!(doc_id(&Pdf::open(pdf_of(&page, "/ID [<01> <02> <03>]")).unwrap()), "");
        assert_eq!(doc_id(&Pdf::open(pdf_of(&page, "")).unwrap()), "");
        assert!(outline(&Pdf::open(pdf_of(&page, "")).unwrap()).is_empty());
    }

    #[test]
    fn a_name_tree_is_searched_within_its_limits_and_its_fuel() {
        let p = book();
        let nav = Nav::open(&p);
        assert_eq!(nav.pages.len(), 3);
        assert_eq!(nav.pages.get(&4), Some(&1));
        let tree = nav.names.unwrap();
        let mut fuel = 100;
        assert!(name_lookup(&p, tree, b"sec:three", 0, &mut fuel).is_some());
        assert_eq!(fuel, 98);
        assert!(name_lookup(&p, tree, b"app:b", 0, &mut fuel).is_some());
        assert!(name_lookup(&p, tree, b"sec:zzz", 0, &mut fuel).is_none());
        assert!(name_lookup(&p, tree, b"sec", 0, &mut fuel).is_none());
        let mut none = 0;
        assert!(name_lookup(&p, tree, b"app:b", 0, &mut none).is_none());
        assert_eq!(cmp_bytes(b"abc", b"abd"), -1);
        assert_eq!(cmp_bytes(b"abc", b"ab"), 1);
        assert_eq!(cmp_bytes(b"\xff", b"\x01"), 254);
        assert_eq!(cmp_bytes(b"", b""), 0);
    }

    #[test]
    fn a_damaged_outline_ends() {
        let mut objs: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R /Names << /Dests 5 0 R >> >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 9 9] /Annots [<< /Subtype /Link /Rect [0 0 1 1] /Dest (lost) >> << /Subtype /Link /Rect [0 0 1] >> 77 0 R null] >>".to_string(),
            "<< /First 6 0 R >>".to_string(),
            "<< /Kids [5 0 R 5 0 R 5 0 R] >>".to_string(),
            "<< /Title (Self) /First 6 0 R /Next 7 0 R /Dest (lost) >>".to_string(),
            "<< /Title (Deep) /Dest [3 0 R] /First 8 0 R /Next 6 0 R >>".to_string(),
        ];
        for i in 0..80 {
            objs.push(format!("<< /Title (L{}) /Dest [0 /XYZ 1 2] /First {} 0 R >>", i, 9 + i));
        }
        let refs: Vec<&str> = objs.iter().map(|s| s.as_str()).collect();
        let p = Pdf::open(pdf_of(&refs, "")).unwrap();
        let o = outline(&p);
        assert_eq!(o.len(), 2 + 63);
        assert!(o[0].title == "Self" && o[0].depth == 0 && o[0].page == -1);
        assert!(o[1].title == "Deep" && o[1].depth == 0 && o[1].page == 0);
        assert!(o[2].title == "L0" && o[2].depth == 1 && o[2].page == 0 && o[2].x == 1.0 && o[2].y == 2.0);
        assert_eq!(o.last().unwrap().depth, NAV_MAX_DEPTH - 1);
        let l = page_links(&p, 0).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].page, -1);
    }

    #[test]
    fn a_destination_is_followed_through_dictionaries_names_and_numbers_but_not_for_ever() {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Dests 6 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 9 9] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /First << /Title (a) /Dest /Twice /Next << /Title (b) /Dest /Round /Next << /Title (c) /Dest [7 0 R /FitV 4] /Next << /Title (d) /Dest [2 /Fit] /Next << /Title (e) /Dest (Str) /Next << /Title (f) /A << /S /Launch >> /Next << /Title <feff> >> >> >> >> >> >> >> >>",
            "<< /Twice /Once /Once << /D [4 0 R /FitBV 7 8] >> /Round /Round /Str [3 0 R /FitR 1 2 3 4] >>",
            "1",
        ];
        let p = Pdf::open(pdf_of(&objs, "")).unwrap();
        let o = outline(&p);
        let got: Vec<(&str, i64, f64, f64)> = o.iter().map(|i| (i.title.as_str(), i.page, i.x, i.y)).collect();
        assert_eq!(
            got,
            vec![
                ("a", 1, 7.0, 0.0),
                ("b", -1, 0.0, 0.0),
                ("c", 1, 4.0, 0.0),
                ("d", -1, 0.0, 0.0),
                ("e", 0, 1.0, 4.0),
                ("f", -1, 0.0, 0.0),
                ("", -1, 0.0, 0.0)
            ]
        );
        assert!(o.iter().all(|i| i.depth == 0 && i.uri.is_empty()));
    }

    #[test]
    fn a_uri_that_is_not_utf_8_is_read_as_a_text_string() {
        assert_eq!(uri_text(b"https://example.org/\xc3\xa9"), "https://example.org/\u{e9}");
        assert_eq!(uri_text(b"https://example.org/\xe9"), "https://example.org/\u{e9}");
        assert_eq!(uri_text(b"a\x01b"), "a\u{1}b");
        assert_eq!(to_hex(&[0x00, 0x9a, 0xff]), "009aff");
        assert_eq!(min(1.0, f64::NAN), 1.0);
        assert_eq!(max(f64::NAN, 1.0), 1.0);
        assert_eq!((min(3.0, 2.0), max(3.0, 2.0)), (2.0, 3.0));
    }
}
