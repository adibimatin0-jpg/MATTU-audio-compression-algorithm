//! Coder tuning: bytes of each bitstream part, and the real file size, at a
//! fixed noise scale, so coder changes can be compared without the rate
//! control moving the quantization.
//!   cargo run --release --example bits -- noise_db lowpass_hz clip.wav [...]
use mattu_audio::lossy::{bit_stats, compress, Options, STAT_NAMES};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let noise_db: f64 = a[1].parse().unwrap();
    let lowpass_hz: f64 = a[2].parse().unwrap();
    let mut total = [0.0f64; 8];
    let mut size = 0usize;
    for p in &a[3..] {
        let d = std::fs::read(p).unwrap();
        let o = Options::new(noise_db, lowpass_hz);
        let st = bit_stats(&d, &o).unwrap();
        size += compress(&d, &o).unwrap().len();
        for (t, v) in total.iter_mut().zip(st) {
            *t += v;
        }
    }
    let sum: f64 = total.iter().sum();
    for (n, v) in STAT_NAMES.iter().zip(total) {
        println!("{n:10} {v:12.0} {:5.1}%", 100.0 * v / sum);
    }
    println!("{:10} {sum:12.0}   (real file bytes {size})", "total");
}
