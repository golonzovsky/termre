use std::time::Instant;
fn rss_mb() -> u64 {
    let s = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    s.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 4096 / 1_000_000
}
fn main() {
    let mut total = 0.0;
    for (i, path) in std::env::args().skip(1).enumerate() {
        let data = match std::fs::read(&path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let size = data.len();
        let t0 = Instant::now();
        let p = re::doc::Pdf::open(data);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        total += ms;
        match p {
            Some(p) => println!("{} size_mb={:.1} pages={} open_ms={:.0} rss_mb={}", i, size as f64 / 1e6, p.pages.len(), ms, rss_mb()),
            None => println!("{} size_mb={:.1} FAILED open_ms={:.0}", i, size as f64 / 1e6, ms),
        }
    }
    println!("total_ms={:.0}", total);
}
