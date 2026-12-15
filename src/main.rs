mod wav;

use std::{env, fs, process::exit};

fn usage() -> ! {
    eprintln!("usage:\n  mattu-audio info input.wav\n  (c / d / play: coming soon)");
    exit(2)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        usage();
    }
    match args[1].as_str() {
        "info" => {
            let bytes = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("cannot read {}: {e}", args[2]);
                exit(1)
            });
            let w = wav::parse(&bytes).unwrap_or_else(|e| {
                eprintln!("{e}");
                exit(1)
            });
            let frames = w.samples.len() / w.channels.max(1) as usize;
            println!("file size     : {} bytes", bytes.len());
            println!("sample rate   : {} Hz", w.sample_rate);
            println!("channels      : {}", w.channels);
            println!("bits/sample   : {}", w.bits_per_sample);
            println!("duration      : {:.2} s", frames as f64 / w.sample_rate as f64);
            println!("header/trailer: {} / {} bytes", w.header.len(), w.trailer.len());
        }
        _ => usage(),
    }
}
