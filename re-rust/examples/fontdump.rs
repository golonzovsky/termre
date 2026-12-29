// The fonts a page names and what their dictionaries say. usage: fontdump FILE PAGE
use re::doc::{Kind, Object, Pdf};

fn show(p: &Pdf, v: &Object, depth: u32) -> String {
    match p.kind(v) {
        Kind::Array => {
            let items = p.items(v);
            let mut s: Vec<String> = items.iter().take(300).filter_map(|i| p.resolve(i)).map(|i| show(p, i, depth + 1)).collect();
            if items.len() > 300 {
                s.push("...".into());
            }
            format!("[{}]", s.join(" "))
        }
        Kind::Dict | Kind::Stream if depth < 2 => {
            let mut s: Vec<String> = p.names(v).iter().filter_map(|(k, held)| p.resolve(held).map(|x| format!("{k}={}", show(p, x, depth + 1)))).collect();
            s.sort();
            format!("<<{}>>", s.join(" "))
        }
        Kind::Dict | Kind::Stream => "<<..>>".into(),
        Kind::Int | Kind::Real => format!("{}", p.num(v)),
        Kind::Bool(b) => format!("{b}"),
        _ => p.text(v),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let p = Pdf::open(std::fs::read(&args[1]).unwrap()).unwrap();
    let page = p.page(args[2].parse::<usize>().unwrap() - 1).unwrap();
    let Some(fonts) = page.res.and_then(|r| p.get(r, "Font")) else { return };
    let mut names: Vec<_> = p.names(fonts).into_iter().collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, held) in names {
        if let Some(f) = p.resolve(held) {
            println!("{name}: {}", show(&p, f, 0));
        }
    }
}
