use mattu_audio::{codec, wav};
use std::{env, fs, process::exit, time::Instant};

fn usage() -> ! {
    eprintln!(
        "usage:\n  mattu-audio c input.wav output.mau   compress\n  mattu-audio d input.mau output.wav   decompress\n  mattu-audio info input.wav"
    );
    exit(2)
}

fn read(path: &str) -> Vec<u8> {
    fs::read(path).unwrap_or_else(|e| {
        eprintln!("cannot read {path}: {e}");
        exit(1)
    })
}

fn write(path: &str, data: &[u8]) {
    fs::write(path, data).unwrap_or_else(|e| {
        eprintln!("cannot write {path}: {e}");
        exit(1)
    })
}

fn fail(e: String) -> ! {
    eprintln!("error: {e}");
    exit(1)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        usage();
    }
    let t = Instant::now();
    match args[1].as_str() {
        "c" if args.len() == 4 => {
            let input = read(&args[2]);
            let out = codec::compress(&input).unwrap_or_else(|e| fail(e));
            write(&args[3], &out);
            println!(
                "{} -> {} bytes ({:.2}%) in {:.2} s",
                input.len(),
                out.len(),
                100.0 * out.len() as f64 / input.len().max(1) as f64,
                t.elapsed().as_secs_f64()
            );
        }
        "d" if args.len() == 4 => {
            let input = read(&args[2]);
            let out = codec::decompress(&input).unwrap_or_else(|e| fail(e));
            write(&args[3], &out);
            println!("{} -> {} bytes, CRC ok, in {:.2} s", input.len(), out.len(), t.elapsed().as_secs_f64());
        }
        "info" => {
            let bytes = read(&args[2]);
            let w = wav::parse(&bytes).unwrap_or_else(|e| fail(e));
            let frames = w.samples.len() / w.channels as usize;
            println!("file size     : {} bytes", bytes.len());
            println!("sample rate   : {} Hz", w.sample_rate);
            println!("channels      : {}", w.channels);
            println!("bits/sample   : {}", w.bits_per_sample);
            println!("duration      : {:.2} s", frames as f64 / w.sample_rate.max(1) as f64);
            println!("header/trailer: {} / {} bytes", w.header.len(), w.trailer.len());
        }
        _ => usage(),
    }
}
