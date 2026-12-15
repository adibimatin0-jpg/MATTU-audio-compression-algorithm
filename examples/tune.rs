//! Try encoder settings: cargo run --release --example tune -- file.wav
use mattu_audio::codec::{compress_with, Settings};
fn main() {
    let path = std::env::args().nth(1).expect("file.wav");
    let data = std::fs::read(&path).unwrap();
    let tries: Vec<(&str, Settings)> = vec![
        ("default", Settings::default()),
        ("q12", Settings { qbits: vec![12], ..Settings::default() }),
        ("q12,15", Settings { qbits: vec![12, 15], ..Settings::default() }),
        ("orders<=12", Settings { orders: (1..=12).collect(), ..Settings::default() }),
        ("win .1 .5 .9", Settings { windows: vec![0.1, 0.5, 0.9], ..Settings::default() }),
    ];
    for (name, s) in tries {
        let t = std::time::Instant::now();
        let c = compress_with(&data, &s).unwrap();
        println!("{name:14} {:>10}  {:.1}s", c.len(), t.elapsed().as_secs_f64());
    }
}
