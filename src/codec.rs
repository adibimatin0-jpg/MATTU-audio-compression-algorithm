//! MAU1: FLAC-style baseline codec.
//!
//! Per frame of `FRAME` samples per channel:
//! - stereo: pick the cheapest of L/R, L/S, R/S, M/S;
//! - per channel: pick the fixed polynomial predictor (order 0-4) with the
//!   smallest residual;
//! - code the residuals with partitioned Rice codes.
//!
//! The original header and trailer bytes are stored, and a CRC-32 of the
//! whole original file is checked after decoding.

use crate::bits::{BitReader, BitWriter};
use crate::crc::crc32;
use crate::wav;

pub const MAGIC: &[u8; 4] = b"MAU1";
pub const VERSION: u8 = 1;
pub const FRAME: usize = 4096;
const MAX_ORDER: usize = 4;
const MAX_PORDER: u32 = 8;
const MIN_PARTITION: usize = 16;
const MAX_K: u32 = 30;

// ---------------------------------------------------------------- prediction

#[inline]
fn predict(x: &[i64], n: usize, order: usize) -> i64 {
    match order.min(n) {
        0 => 0,
        1 => x[n - 1],
        2 => 2 * x[n - 1] - x[n - 2],
        3 => 3 * x[n - 1] - 3 * x[n - 2] + x[n - 3],
        _ => 4 * x[n - 1] - 6 * x[n - 2] + 4 * x[n - 3] - x[n - 4],
    }
}

#[inline]
fn zigzag(e: i64) -> u64 {
    ((e << 1) ^ (e >> 63)) as u64
}

#[inline]
fn unzigzag(u: u64) -> i64 {
    ((u >> 1) as i64) ^ -((u & 1) as i64)
}

fn residuals(x: &[i64], order: usize) -> Vec<u64> {
    (0..x.len()).map(|n| zigzag(x[n] - predict(x, n, order))).collect()
}

// ---------------------------------------------------------------- Rice

#[inline]
fn part_bounds(n: usize, porder: u32, i: usize) -> (usize, usize) {
    let parts = 1usize << porder;
    (i * n / parts, (i + 1) * n / parts)
}

/// Estimated bits to Rice-code a partition with `len` values summing to `sum`,
/// and the best `k` for it.
fn best_k(sum: u64, len: usize) -> (u64, u32) {
    let len = len as u64;
    let mut best = (u64::MAX, 0);
    for k in 0..=MAX_K {
        let bits = len * (k as u64 + 1) + (sum >> k) + 5;
        if bits < best.0 {
            best = (bits, k);
        }
        if (sum >> k) < len {
            break; // larger k only costs more
        }
    }
    best
}

struct RicePlan {
    bits: u64,
    porder: u32,
    ks: Vec<u32>,
}

fn plan_rice(u: &[u64]) -> RicePlan {
    let n = u.len();
    let mut best = RicePlan { bits: u64::MAX, porder: 0, ks: vec![] };
    for porder in 0..=MAX_PORDER {
        let parts = 1usize << porder;
        if porder > 0 && n / parts < MIN_PARTITION {
            break;
        }
        let mut bits = 4u64;
        let mut ks = Vec::with_capacity(parts);
        for i in 0..parts {
            let (a, b) = part_bounds(n, porder, i);
            let sum: u64 = u[a..b].iter().sum();
            let (pb, k) = best_k(sum, b - a);
            bits += pb;
            ks.push(k);
        }
        if bits < best.bits {
            best = RicePlan { bits, porder, ks };
        }
    }
    best
}

// ---------------------------------------------------------------- channels

struct ChannelPlan {
    bits: u64,
    order: usize,
    res: Vec<u64>,
    rice: RicePlan,
}

fn plan_channel(x: &[i64]) -> ChannelPlan {
    let mut best: Option<ChannelPlan> = None;
    for order in 0..=MAX_ORDER {
        let res = residuals(x, order);
        let rice = plan_rice(&res);
        let bits = rice.bits + 3;
        if best.as_ref().is_none_or(|b| bits < b.bits) {
            best = Some(ChannelPlan { bits, order, res, rice });
        }
    }
    best.unwrap()
}

fn write_channel(w: &mut BitWriter, p: &ChannelPlan) {
    w.put(p.order as u64, 3);
    w.put(p.rice.porder as u64, 4);
    let n = p.res.len();
    for (i, &k) in p.rice.ks.iter().enumerate() {
        let (a, b) = part_bounds(n, p.rice.porder, i);
        w.put(k as u64, 5);
        for &u in &p.res[a..b] {
            w.put_unary(u >> k);
            w.put(u, k);
        }
    }
}

fn read_channel(r: &mut BitReader, n: usize) -> Result<Vec<i64>, String> {
    let order = r.get(3)? as usize;
    let porder = r.get(4)? as u32;
    if order > MAX_ORDER || porder > MAX_PORDER {
        return Err("corrupt frame header".into());
    }
    let mut x = vec![0i64; n];
    for i in 0..(1usize << porder) {
        let (a, b) = part_bounds(n, porder, i);
        let k = r.get(5)? as u32;
        for j in a..b {
            let q = r.get_unary()?;
            let u = (q << k) | r.get(k)?;
            x[j] = unzigzag(u) + predict(&x, j, order);
        }
    }
    Ok(x)
}

// ---------------------------------------------------------------- stereo

/// Stereo modes: which two signals are stored.
const LR: u64 = 0;
const LS: u64 = 1;
const RS: u64 = 2;
const MS: u64 = 3;

// ---------------------------------------------------------------- file

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn compress(original: &[u8]) -> Result<Vec<u8>, String> {
    let w = wav::parse(original)?;
    let ch = w.channels as usize;
    let frames = w.samples.len() / ch;

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&w.channels.to_le_bytes());
    out.push(w.bits_per_sample as u8);
    put_u32(&mut out, FRAME as u32);
    out.extend_from_slice(&(frames as u64).to_le_bytes());
    put_u32(&mut out, crc32(original));
    put_u32(&mut out, w.header.len() as u32);
    out.extend_from_slice(&w.header);
    put_u32(&mut out, w.trailer.len() as u32);
    out.extend_from_slice(&w.trailer);

    let mut bw = BitWriter::new();
    let mut start = 0;
    while start < frames {
        let n = FRAME.min(frames - start);
        let chan = |c: usize| -> Vec<i64> {
            (0..n).map(|i| w.samples[(start + i) * ch + c] as i64).collect()
        };
        if ch == 2 {
            let l = chan(0);
            let r = chan(1);
            let s: Vec<i64> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
            let m: Vec<i64> = r.iter().zip(&s).map(|(b, d)| b + (d >> 1)).collect();
            let (pl, pr, ps, pm) = (plan_channel(&l), plan_channel(&r), plan_channel(&s), plan_channel(&m));
            let options = [
                (pl.bits + pr.bits, LR),
                (pl.bits + ps.bits, LS),
                (pr.bits + ps.bits, RS),
                (pm.bits + ps.bits, MS),
            ];
            let mode = options.iter().min_by_key(|o| o.0).unwrap().1;
            bw.put(mode, 2);
            let (a, b) = match mode {
                LR => (&pl, &pr),
                LS => (&pl, &ps),
                RS => (&pr, &ps),
                _ => (&pm, &ps),
            };
            write_channel(&mut bw, a);
            write_channel(&mut bw, b);
        } else {
            for c in 0..ch {
                write_channel(&mut bw, &plan_channel(&chan(c)));
            }
        }
        start += n;
    }
    out.extend_from_slice(&bw.finish());
    Ok(out)
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.p + n > self.d.len() {
            return Err("file is truncated".into());
        }
        let s = &self.d[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

pub fn decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut c = Cursor { d: data, p: 0 };
    if c.take(4)? != MAGIC {
        return Err("not a MAU1 file".into());
    }
    let version = c.u8()?;
    if version != VERSION {
        return Err(format!("unsupported version {version}"));
    }
    let channels = c.u16()?;
    let bits = c.u8()?;
    let frame = c.u32()? as usize;
    let frames = c.u64()? as usize;
    let crc = c.u32()?;
    let hlen = c.u32()? as usize;
    let header = c.take(hlen)?.to_vec();
    let tlen = c.u32()? as usize;
    let trailer = c.take(tlen)?.to_vec();
    if channels == 0 || bits != 16 || frame == 0 {
        return Err("corrupt file header".into());
    }

    let ch = channels as usize;
    let mut samples = vec![0i32; frames.checked_mul(ch).ok_or("corrupt length")?];
    let mut r = BitReader::new(&data[c.p..]);
    let mut start = 0;
    while start < frames {
        let n = frame.min(frames - start);
        let mut put = |c: usize, x: &[i64]| {
            for i in 0..n {
                samples[(start + i) * ch + c] = x[i] as i32;
            }
        };
        if ch == 2 {
            let mode = r.get(2)?;
            let a = read_channel(&mut r, n)?;
            let b = read_channel(&mut r, n)?;
            let (l, rr): (Vec<i64>, Vec<i64>) = match mode {
                LR => (a, b),
                LS => {
                    let rr = a.iter().zip(&b).map(|(l, s)| l - s).collect();
                    (a, rr)
                }
                RS => {
                    let l = a.iter().zip(&b).map(|(r, s)| r + s).collect();
                    (l, a)
                }
                _ => {
                    let rr: Vec<i64> = a.iter().zip(&b).map(|(m, s)| m - (s >> 1)).collect();
                    let l = rr.iter().zip(&b).map(|(r, s)| r + s).collect();
                    (l, rr)
                }
            };
            put(0, &l);
            put(1, &rr);
        } else {
            for cc in 0..ch {
                let x = read_channel(&mut r, n)?;
                put(cc, &x);
            }
        }
        start += n;
    }

    let out = wav::write(&wav::Wav {
        sample_rate: 0,
        channels,
        bits_per_sample: 16,
        samples,
        header,
        trailer,
    });
    if crc32(&out) != crc {
        return Err("CRC mismatch: decoded file is NOT identical to the original".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn make_wav(channels: u16, samples: &[i16], extra_data_byte: bool, extra_chunk: bool) -> Vec<u8> {
        let mut data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        if extra_data_byte {
            data.push(0x5A);
        }
        let mut f = b"RIFF\0\0\0\0WAVE".to_vec();
        f.extend_from_slice(b"fmt ");
        f.extend_from_slice(&16u32.to_le_bytes());
        f.extend_from_slice(&1u16.to_le_bytes());
        f.extend_from_slice(&channels.to_le_bytes());
        f.extend_from_slice(&44100u32.to_le_bytes());
        f.extend_from_slice(&(44100u32 * 2 * channels as u32).to_le_bytes());
        f.extend_from_slice(&(2 * channels).to_le_bytes());
        f.extend_from_slice(&16u16.to_le_bytes());
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&data);
        if data.len() % 2 == 1 {
            f.push(0);
        }
        if extra_chunk {
            f.extend_from_slice(b"LIST\x04\0\0\0abcd");
        }
        let len = (f.len() - 8) as u32;
        f[4..8].copy_from_slice(&len.to_le_bytes());
        f
    }

    fn lcg(seed: &mut u64) -> i64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 33) as i64
    }

    fn roundtrip(file: &[u8]) -> usize {
        let c = compress(file).expect("compress");
        let d = decompress(&c).expect("decompress");
        assert_eq!(d, file, "round trip differs");
        c.len()
    }

    #[test]
    fn sine_stereo() {
        let s: Vec<i16> = (0..20000)
            .flat_map(|i| {
                let t = i as f64;
                [(9000.0 * (t / 17.0).sin()) as i16, (8000.0 * (t / 19.0).sin()) as i16]
            })
            .collect();
        let f = make_wav(2, &s, false, true);
        let size = roundtrip(&f);
        assert!(size < f.len() / 3, "sine should compress well: {size}");
    }

    #[test]
    fn noise_and_extremes() {
        let mut seed = 1;
        let mut s: Vec<i16> = (0..30001 * 2).map(|_| lcg(&mut seed) as i16).collect();
        s[0] = i16::MIN;
        s[1] = i16::MAX;
        s[2] = i16::MAX;
        s[3] = i16::MIN;
        for i in 100..200 {
            s[i] = if i % 2 == 0 { i16::MIN } else { i16::MAX };
        }
        roundtrip(&make_wav(2, &s, true, true));
    }

    #[test]
    fn mono_silence_short_and_empty() {
        roundtrip(&make_wav(1, &vec![0i16; 10000], false, false));
        roundtrip(&make_wav(1, &[5, -5, 7], true, false));
        roundtrip(&make_wav(2, &[], false, false));
        roundtrip(&make_wav(2, &[1, 2, 3], false, true)); // half a frame left over
    }

    #[test]
    fn multichannel() {
        let mut seed = 7;
        let s: Vec<i16> = (0..6 * 5000).map(|i| ((i as i64 / 6) * 3 + lcg(&mut seed) % 50) as i16).collect();
        roundtrip(&make_wav(6, &s, false, false));
    }

    #[test]
    fn corruption_is_detected() {
        let s: Vec<i16> = (0..8000).map(|i| (i * 7 % 3000) as i16).collect();
        let f = make_wav(2, &s, false, false);
        let mut c = compress(&f).unwrap();
        let last = c.len() - 10;
        c[last] ^= 0x10;
        assert!(decompress(&c).is_err());
    }
}
