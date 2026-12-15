fn main() {
    let p = std::env::args().nth(1).unwrap();
    let d = std::fs::read(&p).unwrap();
    let n = mattu_audio::lossy::window_stats(&d).unwrap();
    println!("long {} start {} short {} stop {}", n[0], n[1], n[2], n[3]);
}
