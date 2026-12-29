// The content stream of a page and of every form it draws, each under a line naming it. usage: pagedump FILE PAGE
use re::doc::{Object, Pdf};

fn forms(p: &Pdf, res: Option<&Object>, depth: u32, path: &str, seen: &mut Vec<usize>, out: &mut Vec<u8>) {
    let Some(xs) = res.and_then(|r| p.get(r, "XObject")) else { return };
    for (name, held) in p.names(xs) {
        let Some(x) = p.resolve(held) else { continue };
        if !p.name_of(x, "Subtype").contains("Form") || seen.contains(&re::doc::key(x)) || depth > 6 {
            continue;
        }
        seen.push(re::doc::key(x));
        let here = format!("{path}/{name}");
        let m = p.get(x, "Matrix").map(|v| p.nums(v)).unwrap_or_default();
        let b = p.get(x, "BBox").map(|v| p.nums(v)).unwrap_or_default();
        out.extend_from_slice(format!("\n%%%% form {here} matrix {m:?} bbox {b:?} group {}\n", p.get(x, "Group").is_some()).as_bytes());
        out.extend_from_slice(&p.stream(x).unwrap_or_default());
        forms(p, p.get(x, "Resources").or(res), depth + 1, &here, seen, out);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let p = Pdf::open(std::fs::read(&args[1]).unwrap()).unwrap();
    let page = p.page(args[2].parse::<usize>().unwrap() - 1).unwrap();
    let mut out = p.contents(page).unwrap();
    forms(&p, page.res, 0, "", &mut Vec::new(), &mut out);
    if let Some(all) = p.get(page.obj, "Annots") {
        for (i, item) in p.items(all).iter().enumerate() {
            let Some(a) = p.resolve(item) else { continue };
            let Some(n) = p.get(a, "AP").and_then(|ap| p.get(ap, "N")) else { continue };
            let rect = p.get(a, "Rect").map(|v| p.nums(v)).unwrap_or_default();
            out.extend_from_slice(format!("\n%%%% annot {i} {} rect {rect:?}\n", p.name_of(a, "Subtype")).as_bytes());
            out.extend_from_slice(&p.stream(n).unwrap_or_default());
            forms(&p, p.get(n, "Resources"), 1, &format!("/annot{i}"), &mut Vec::new(), &mut out);
        }
    }
    std::io::Write::write_all(&mut std::io::stdout(), &out).unwrap();
}
