use mattu_audio::{codec, wav};
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};
use std::{env, fs, process::exit, time::Instant};

fn usage() -> ! {
    eprintln!(
        "usage:\n  mattu-audio c input.wav output.mau   compress\n  mattu-audio d input.mau output.wav   decompress\n  mattu-audio play input.mau          play (via ffplay, aplay, paplay or afplay)\n  mattu-audio info input.wav|input.mau\n  mattu-audio lc input.wav output.mal [kbps]   lossy compress (default 128 kbps)\n  mattu-audio ld input.mal output.wav   lossy decompress"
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
        "lc" if args.len() == 4 || args.len() == 5 => {
            let kbps: f64 = args.get(4).map_or(128.0, |v| v.parse().unwrap_or_else(|_| usage()));
            let input = read(&args[2]);
            let (out, noise_db) = mattu_audio::lossy::compress_kbps(&input, kbps).unwrap_or_else(|e| fail(e));
            write(&args[3], &out);
            let w = wav::parse(&input).unwrap_or_else(|e| fail(e));
            let secs = (w.samples.len() / w.channels as usize) as f64 / w.sample_rate.max(1) as f64;
            println!(
                "{} -> {} bytes ({:.1} kbps, noise {:+.1} dB) in {:.2} s",
                input.len(),
                out.len(),
                out.len() as f64 * 8.0 / secs / 1000.0,
                noise_db,
                t.elapsed().as_secs_f64()
            );
        }
        "ld" if args.len() == 4 => {
            let input = read(&args[2]);
            let out = mattu_audio::lossy::decompress(&input).unwrap_or_else(|e| fail(e));
            write(&args[3], &out);
            println!("{} -> {} bytes in {:.2} s", input.len(), out.len(), t.elapsed().as_secs_f64());
        }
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
        "play" if args.len() == 3 => play(&args[2]),
        "info" if args[2].ends_with(".mau") => {
            let bytes = read(&args[2]);
            let d = codec::StreamDecoder::new(&bytes).unwrap_or_else(|e| fail(e));
            let i = &d.info;
            let wav_size = i.header.len() as u64 + 2 * i.frames * i.channels as u64 + i.trailer.len() as u64;
            println!("file size     : {} bytes ({:.2}% of the WAV)", bytes.len(), 100.0 * bytes.len() as f64 / wav_size.max(1) as f64);
            println!("WAV size      : {wav_size} bytes");
            println!("sample rate   : {} Hz", i.sample_rate);
            println!("channels      : {}", i.channels);
            println!("duration      : {}", clock(i.frames as f64 / i.sample_rate.max(1) as f64));
            println!("bitrate       : {:.0} kbps", bitrate(bytes.len(), i));
            println!("WAV CRC-32    : {:08x}", i.crc);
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

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn bitrate(bytes: usize, i: &codec::Info) -> f64 {
    let secs = i.frames as f64 / i.sample_rate.max(1) as f64;
    if secs > 0.0 { bytes as f64 * 8.0 / secs / 1000.0 } else { 0.0 }
}

/// Audio players that read a WAV stream on stdin, in order of preference.
/// `MATTU_PLAYER` (a command line) overrides them.
fn players() -> Vec<Vec<String>> {
    if let Ok(p) = env::var("MATTU_PLAYER") {
        return vec![p.split_whitespace().map(String::from).collect()];
    }
    [
        &["ffplay", "-nodisp", "-autoexit", "-loglevel", "error", "-i", "-"][..],
        &["aplay", "-q", "-"][..],
        &["paplay"][..],
    ]
    .iter()
    .map(|c| c.iter().map(|s| s.to_string()).collect())
    .collect()
}

/// Decode a .mau file and stream it to an audio player while decoding, so
/// playback starts at once. The CRC is checked when decoding ends.
fn play(path: &str) {
    let data = read(path);
    let mut d = codec::StreamDecoder::new(&data).unwrap_or_else(|e| fail(e));
    let info = d.info.clone();
    let secs = info.frames as f64 / info.sample_rate.max(1) as f64;
    let name = std::path::Path::new(path).file_name().map_or(path.into(), |n| n.to_string_lossy());
    println!(
        "{name}  {}  {} Hz  {} ch  {:.0} kbps",
        clock(secs),
        info.sample_rate,
        info.channels,
        bitrate(data.len(), &info)
    );

    let mut child = None;
    for cmd in players() {
        if cmd.is_empty() {
            continue;
        }
        match Command::new(&cmd[0]).args(&cmd[1..]).stdin(Stdio::piped()).spawn() {
            Ok(c) => {
                println!("playing with {}  (Ctrl+C to stop)", cmd[0]);
                child = Some(c);
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => fail(format!("cannot start {}: {e}", cmd[0])),
        }
    }
    let Some(mut child) = child else {
        // macOS: afplay cannot read stdin, so decode to a temporary file.
        let out = codec::decompress(&data).unwrap_or_else(|e| fail(e));
        let tmp = env::temp_dir().join(format!("mattu-play-{}.wav", std::process::id()));
        write(tmp.to_str().unwrap(), &out);
        println!("decoded, CRC ok; playing with afplay  (Ctrl+C to stop)");
        let st = Command::new("afplay").arg(&tmp).status();
        let _ = fs::remove_file(&tmp);
        match st {
            Ok(_) => return,
            Err(_) => fail("no audio player found: install ffmpeg (ffplay) or set MATTU_PLAYER".into()),
        }
    };

    let mut pipe = child.stdin.take().unwrap();
    let t = Instant::now();
    let mut buf = Vec::new();
    let mut bytes = Vec::new();
    let mut ok = pipe.write_all(&info.header).is_ok();
    while ok {
        buf.clear();
        let n = d.next_frame(&mut buf).unwrap_or_else(|e| fail(e));
        if n == 0 {
            break;
        }
        bytes.clear();
        bytes.extend(buf.iter().flat_map(|&s| (s as i16).to_le_bytes()));
        ok = pipe.write_all(&bytes).is_ok();
    }
    drop(pipe); // end of stream: the player finishes what it has
    if ok {
        match d.finish() {
            Ok(crc) => eprintln!("decoded in {:.1} s, CRC-32 {crc:08x} ok: bit-exact", t.elapsed().as_secs_f64()),
            Err(e) => eprintln!("warning: {e}"),
        }
    }
    let _ = child.wait();
}
