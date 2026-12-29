// Glyphs of a page's TrueType fonts whose stored left bearing is not where their outline starts. usage: bearing FILE PAGE
use re::doc::Pdf;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let p = Pdf::open(std::fs::read(&args[1]).unwrap()).unwrap();
    let page = p.page(args[2].parse::<usize>().unwrap() - 1).unwrap();
    let Some(fonts) = page.res.and_then(|r| p.get(r, "Font")) else { return };
    for (name, held) in p.names(fonts) {
        let Some(f) = p.resolve(held) else { continue };
        let Some(file) = p.get(f, "FontDescriptor").and_then(|d| p.get(d, "FontFile2")) else { continue };
        let Ok(data) = p.stream(file) else { continue };
        let Ok(face) = ttf_parser::Face::parse(&data, 0) else { continue };
        let mut off = Vec::new();
        for g in 0..face.number_of_glyphs() {
            let id = ttf_parser::GlyphId(g);
            if let (Some(b), Some(lsb)) = (face.glyph_bounding_box(id), face.glyph_hor_side_bearing(id)) {
                if b.x_min != lsb {
                    off.push((g, b.x_min, lsb));
                }
            }
        }
        println!("{name}: {} glyphs, {} with a bearing off its outline {:?}", face.number_of_glyphs(), off.len(), &off[..off.len().min(6)]);
    }
}
