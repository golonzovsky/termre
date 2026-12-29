// Which pictures of a page cannot be decoded, and what they are. usage: imgcheck FILE PAGE
use re::doc::{Kind, Object, Pdf};
use re::image::load_image;
use re::raster::BLACK;

fn walk(p: &Pdf, res: Option<&Object>, depth: u32, seen: &mut Vec<usize>) {
    let Some(xs) = res.and_then(|r| p.get(r, "XObject")) else { return };
    for (name, held) in p.names(xs) {
        let Some(x) = p.resolve(held) else { continue };
        if seen.contains(&re::doc::key(x)) {
            continue;
        }
        seen.push(re::doc::key(x));
        if p.name_of(x, "Subtype").contains("Form") {
            if depth < 6 {
                walk(p, p.get(x, "Resources").or(res), depth + 1, seen);
            }
            continue;
        }
        let mut bits = Vec::new();
        let got = load_image(p, res, x, BLACK, 0, 1, &mut bits);
        let ok = matches!(got, Ok(Some(_)));
        if !ok {
            let mut line = format!("{name}: {}", if got.is_err() { "error" } else { "none" });
            for k in ["Width", "Height", "BitsPerComponent", "Filter", "ColorSpace", "ImageMask", "SMask", "Mask", "Decode", "DecodeParms", "Length"] {
                if let Some(v) = p.get(x, k) {
                    let text = match p.kind(v) {
                        Kind::Array => format!("[{}]", p.items(v).iter().filter_map(|i| p.resolve(i)).map(|i| p.text(i)).collect::<Vec<_>>().join(" ")),
                        Kind::Dict | Kind::Stream => format!("<<{}>>", p.names(v).keys().cloned().collect::<Vec<_>>().join(" ")),
                        Kind::Int | Kind::Real => format!("{}", p.num(v)),
                        Kind::Bool(b) => format!("{b}"),
                        _ => p.text(v),
                    };
                    line.push_str(&format!(" {k}={text}"));
                }
            }
            println!("{line}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let p = Pdf::open(std::fs::read(&args[1]).unwrap()).unwrap();
    let page = p.page(args[2].parse::<usize>().unwrap() - 1).unwrap();
    let mut seen = Vec::new();
    walk(&p, page.res, 0, &mut seen);
    println!("xobjects seen: {}", seen.len());
}
