//! Compare encoder settings by compressed size:
//! cargo run --release --example tune -- file.wav ...
use mattu_audio::codec::{compress_with, Settings};
use mattu_audio::lms::Stage2Settings;


fn s2x(f: impl Fn(&mut Stage2Settings)) -> Settings {
    let mut s = Settings::default();
    f(&mut s.stage2);
    s
}

fn main() {
    let tries: Vec<(&str, Settings)> = vec![
        ("default", Settings::default()),
        ("v4 cascade", s2x(|s| s.filters = vec![(512, 16), (16, 14)])),
        ("lpc<=4", Settings { orders: (1..=4).collect(), ..Settings::default() }),
        ("frame 8192", Settings { frame: 8192, ..Settings::default() }),
    ];
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).unwrap();
        println!("{path}");
        for (name, s) in &tries {
            let t = std::time::Instant::now();
            let c = compress_with(&data, s).unwrap();
            println!("  {name:16} {:>10}  {:.1}s", c.len(), t.elapsed().as_secs_f64());
        }
    }
}
