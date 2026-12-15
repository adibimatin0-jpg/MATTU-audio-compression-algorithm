//! Try encoder settings: cargo run --release --example tune -- file.wav ...
use mattu_audio::codec::{compress_with, Settings};
fn main() {
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).unwrap();
        let tries: Vec<(&str, Settings)> = vec![
            ("lpc<=4", Settings { orders: (1..=4).collect(), ..Settings::default() }),
            ("lpc<=8", Settings { orders: (1..=8).collect(), ..Settings::default() }),
            ("lpc<=32", Settings { orders: (1..=32).collect(), ..Settings::default() }),
        ];
        println!("{path}");
        for (name, s) in tries {
            let t = std::time::Instant::now();
            let c = compress_with(&data, &s).unwrap();
            println!("  {name:12} {:>10}  {:.1}s", c.len(), t.elapsed().as_secs_f64());
        }
    }
}
