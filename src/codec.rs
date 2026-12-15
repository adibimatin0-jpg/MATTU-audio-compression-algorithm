//! MAU5: LPC + adaptive LMS prediction, context-mixing residual coder.
//!
//! Per frame of `FRAME` samples per channel:
//! - stereo: pick the cheapest of L/R, L/S, R/S, M/S;
//! - per channel: pick the cheapest predictor: fixed polynomial (order 0-4)
//!   or LPC (order 1-32, quantized coefficients stored in the frame);
//! - code the residuals with the context-mixing model (`model.rs`) and a
//!   binary arithmetic coder. (Rice cost is still used to choose predictors.)
//!
//! Prediction continues across frames: the first samples of a frame are
//! predicted from the end of the previous frame (converted to the frame's
//! stereo mode), so frames need no warm-up samples.
//!
//! The encoder may use floating point to *choose* coefficients, but the
//! prediction itself (encoder and decoder) is integer only, so decoding is
//! exact on every machine.
//!
//! The original header and trailer bytes are stored, and a CRC-32 of the
//! whole original file is checked after decoding.

use crate::cm::{Coder, Decoder, Encoder};
use crate::lms::{Stage2, Stage2Settings};
use crate::model::{bucket, ResidualModel};
use crate::crc::{crc32, Crc32};
use crate::wav;

pub const MAGIC: &[u8; 4] = b"MAU5";
pub const VERSION: u8 = 5;
pub const FRAME: usize = 4096;
/// Samples of history carried from the previous frame.
const HIST: usize = 32;
const MAX_FIXED: usize = 4;
const MAX_LPC: usize = 32;
const LPC_KIND: u64 = 5;
const MAX_PORDER: u32 = 8;
const MIN_PARTITION: usize = 16;
const MAX_K: u32 = 30;
/// Rice parameter value meaning "every residual in this partition is zero".
const ZERO_K: u32 = 31;

// ---------------------------------------------------------------- predictors

#[derive(Clone, Debug)]
enum Predictor {
    Fixed(usize),
    Lpc { coefs: Vec<i32>, qbits: u32, shift: u32 },
}

#[inline]
fn fixed_pred(x: &[i64], j: usize, order: usize) -> i64 {
    match order.min(j) {
        0 => 0,
        1 => x[j - 1],
        2 => 2 * x[j - 1] - x[j - 2],
        3 => 3 * x[j - 1] - 3 * x[j - 2] + x[j - 3],
        _ => 4 * x[j - 1] - 6 * x[j - 2] + 4 * x[j - 3] - x[j - 4],
    }
}

/// Prediction of x[j] from x[..j]. Shared by encoder and decoder.
#[inline]
fn predict(p: &Predictor, x: &[i64], j: usize) -> i64 {
    match p {
        Predictor::Fixed(o) => fixed_pred(x, j, *o),
        Predictor::Lpc { coefs, shift, .. } => {
            if j < coefs.len() {
                return fixed_pred(x, j, 2);
            }
            let mut s: i64 = 0;
            for (i, &c) in coefs.iter().enumerate() {
                s += c as i64 * x[j - 1 - i];
            }
            s >> shift
        }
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

/// Residuals for x[h..], using x[..h] as history.
fn residuals(x: &[i64], h: usize, p: &Predictor) -> Vec<u64> {
    (h..x.len()).map(|j| zigzag(x[j] - predict(p, x, j))).collect()
}

// ---------------------------------------------------------------- LPC analysis

/// Tukey window with the given taper fraction.
fn tukey(n: usize, alpha: f64) -> Vec<f64> {
    let taper = ((alpha * (n as f64 - 1.0)) / 2.0).floor() as usize;
    (0..n)
        .map(|i| {
            let d = i.min(n - 1 - i);
            if taper == 0 || d >= taper {
                1.0
            } else {
                0.5 * (1.0 - (std::f64::consts::PI * d as f64 / taper as f64).cos())
            }
        })
        .collect()
}

/// LPC coefficients for every order 1..=max (index o-1), from a windowed
/// autocorrelation via Levinson-Durbin. Prediction: x[n] ~ sum a[i] x[n-1-i].
fn lpc_all_orders(x: &[i64], window: &[f64], max: usize) -> Vec<Vec<f64>> {
    let n = x.len();
    let max = max.min(n.saturating_sub(1));
    let w: Vec<f64> = x.iter().zip(window).map(|(&v, &k)| v as f64 * k).collect();
    let mut r = vec![0.0f64; max + 1];
    for lag in 0..=max {
        r[lag] = (lag..n).map(|i| w[i] * w[i - lag]).sum();
    }
    if r[0] == 0.0 {
        return vec![];
    }
    r[0] *= 1.0 + 1e-9; // tiny regularization
    let mut out = Vec::with_capacity(max);
    let mut a: Vec<f64> = vec![];
    let mut err = r[0];
    for o in 1..=max {
        let mut acc = r[o];
        for i in 0..a.len() {
            acc -= a[i] * r[o - 1 - i];
        }
        let k = acc / err;
        let mut na = a.clone();
        na.push(k);
        for i in 0..a.len() {
            na[i] = a[i] - k * a[a.len() - 1 - i];
        }
        a = na;
        err *= 1.0 - k * k;
        out.push(a.clone());
        if err <= 0.0 {
            break;
        }
    }
    out
}

/// Quantize to signed `qbits`-bit integers with a right shift, carrying the
/// rounding error forward (as FLAC does).
fn quantize(a: &[f64], qbits: u32) -> Option<(Vec<i32>, u32)> {
    let cmax = a.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    if cmax <= 0.0 || !cmax.is_finite() {
        return None;
    }
    let limit = (1i64 << (qbits - 1)) - 1;
    let log2 = cmax.log2().floor() as i32 + 1; // cmax < 2^log2
    let shift = (qbits as i32 - 1 - log2).clamp(0, 31) as u32;
    let scale = (1u64 << shift) as f64;
    let mut err = 0.0;
    let mut q = Vec::with_capacity(a.len());
    for &v in a {
        err += v * scale;
        let c = (err.round() as i64).clamp(-limit - 1, limit);
        q.push(c as i32);
        err -= c as f64;
    }
    Some((q, shift))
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
    if sum == 0 {
        return (5, ZERO_K);
    }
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

/// Estimated Rice-coded size in bits (best partitioning). Used only to
/// choose between predictors; the residuals are coded by the CM model.
fn rice_bits(u: &[u64]) -> u64 {
    let n = u.len();
    let mut best = u64::MAX;
    for porder in 0..=MAX_PORDER {
        let parts = 1usize << porder;
        if porder > 0 && n / parts < MIN_PARTITION {
            break;
        }
        let mut bits = 4u64;
        for i in 0..parts {
            let (a, b) = part_bounds(n, porder, i);
            let sum: u64 = u[a..b].iter().sum();
            bits += best_k(sum, b - a).0;
        }
        best = best.min(bits);
    }
    best
}

// ---------------------------------------------------------------- channels

struct ChannelPlan {
    bits: u64,
    pred: Predictor,
    res: Vec<u64>,
}

fn header_bits(p: &Predictor) -> u64 {
    match p {
        Predictor::Fixed(_) => 3,
        Predictor::Lpc { coefs, qbits, .. } => 3 + 5 + 4 + 5 + coefs.len() as u64 * *qbits as u64,
    }
}

/// Encoder search settings.
pub struct Settings {
    /// LPC orders to try.
    pub orders: Vec<usize>,
    /// Coefficient precisions to try.
    pub qbits: Vec<u32>,
    /// Tukey window tapers to try.
    pub windows: Vec<f64>,
    /// Adaptive filter layout. Only the default can be decoded: other values
    /// are for measuring compressed size in experiments.
    pub stage2: Stage2Settings,
    /// Samples per channel per frame (stored in the file).
    pub frame: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            orders: (1..=8).collect(),
            qbits: vec![15],
            windows: vec![0.5],
            stage2: Stage2Settings::default(),
            frame: FRAME,
        }
    }
}

/// `x` = history (`h` samples) followed by the frame's samples.
fn plan_channel(x: &[i64], h: usize, s: &Settings) -> ChannelPlan {
    let mut best: Option<ChannelPlan> = None;
    let mut consider = |pred: Predictor| {
        let res = residuals(x, h, &pred);
        let bits = rice_bits(&res) + header_bits(&pred);
        if best.as_ref().is_none_or(|b| bits < b.bits) {
            best = Some(ChannelPlan { bits, pred, res });
        }
    };
    for o in 0..=MAX_FIXED {
        consider(Predictor::Fixed(o));
    }
    let frame = &x[h..];
    for &alpha in &s.windows {
        let win = tukey(frame.len(), alpha);
        let all = lpc_all_orders(frame, &win, MAX_LPC);
        for &o in &s.orders {
            if o == 0 || o > all.len() {
                continue;
            }
            for &qb in &s.qbits {
                if let Some((coefs, shift)) = quantize(&all[o - 1], qb) {
                    consider(Predictor::Lpc { coefs, qbits: qb, shift });
                }
            }
        }
    }
    best.unwrap()
}

fn code_pred_header<C: Coder>(c: &mut C, p: Option<&Predictor>) -> Result<Predictor, String> {
    let kind = c.raw(match p {
        Some(Predictor::Fixed(o)) => *o as u64,
        Some(Predictor::Lpc { .. }) => LPC_KIND,
        None => 0,
    }, 3);
    if kind <= MAX_FIXED as u64 {
        return Ok(Predictor::Fixed(kind as usize));
    }
    if kind != LPC_KIND {
        return Err("corrupt frame header".into());
    }
    let (ec, eq, es) = match p {
        Some(Predictor::Lpc { coefs, qbits, shift }) => (coefs.clone(), *qbits, *shift),
        _ => (vec![], 1, 0),
    };
    let order = c.raw(ec.len().saturating_sub(1) as u64, 5) as usize + 1;
    let qbits = c.raw(eq as u64 - 1, 4) as u32 + 1;
    let shift = c.raw(es as u64, 5) as u32;
    let mut coefs = Vec::with_capacity(order);
    for i in 0..order {
        let v = c.raw(ec.get(i).map_or(0, |&x| x as u32 as u64), qbits);
        coefs.push((((v << (64 - qbits)) as i64) >> (64 - qbits)) as i32);
    }
    Ok(Predictor::Lpc { coefs, qbits, shift })
}

/// Codes one channel of a frame; returns its final residuals.
fn write_channel(
    e: &mut Encoder,
    m: &mut ResidualModel,
    s2: &mut Stage2,
    slot: usize,
    p: &ChannelPlan,
    other: Option<&[i64]>,
) -> Vec<i64> {
    code_pred_header(e, Some(&p.pred)).unwrap();
    let mut out = Vec::with_capacity(p.res.len());
    for (j, &u) in p.res.iter().enumerate() {
        let o = other.map(|v| v[j]);
        let r = s2.encode(unzigzag(u), o);
        m.code(e, slot, zigzag(r), o.map_or(0, |v| bucket(zigzag(v))));
        out.push(r);
    }
    out
}

/// Decode `n` samples into `x[h..h+n]`; `x[..h]` holds the history.
/// Returns the residual buckets (context for the second channel).
#[allow(clippy::too_many_arguments)]
fn read_channel(
    d: &mut Decoder,
    m: &mut ResidualModel,
    s2: &mut Stage2,
    slot: usize,
    x: &mut Vec<i64>,
    h: usize,
    n: usize,
    other: Option<&[i64]>,
) -> Result<Vec<i64>, String> {
    let pred = code_pred_header(d, None)?;
    x.truncate(h);
    x.resize(h + n, 0);
    let mut out = Vec::with_capacity(n);
    for j in 0..n {
        let o = other.map(|v| v[j]);
        let u = m.code(d, slot, 0, o.map_or(0, |v| bucket(zigzag(v))));
        let r = unzigzag(u);
        let e1 = s2.decode(r, o);
        x[h + j] = e1.wrapping_add(predict(&pred, x, h + j));
        out.push(r);
    }
    if d.overrun > 4 {
        return Err("file is truncated".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------- stereo

/// Stereo modes: which two signals are stored.
const LR: u64 = 0;
const LS: u64 = 1;
const RS: u64 = 2;
const MS: u64 = 3;

#[inline]
fn side(l: i64, r: i64) -> i64 {
    l - r
}
#[inline]
fn mid(l: i64, r: i64) -> i64 {
    r + ((l - r) >> 1)
}

// ---------------------------------------------------------------- file

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn compress(original: &[u8]) -> Result<Vec<u8>, String> {
    compress_with(original, &Settings::default())
}

pub fn compress_with(original: &[u8], settings: &Settings) -> Result<Vec<u8>, String> {
    let w = wav::parse(original)?;
    let ch = w.channels as usize;
    let frames = w.samples.len() / ch;

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&w.channels.to_le_bytes());
    out.push(w.bits_per_sample as u8);
    let frame = settings.frame.max(1);
    put_u32(&mut out, frame as u32);
    out.extend_from_slice(&(frames as u64).to_le_bytes());
    put_u32(&mut out, crc32(original));
    put_u32(&mut out, w.header.len() as u32);
    out.extend_from_slice(&w.header);
    put_u32(&mut out, w.trailer.len() as u32);
    out.extend_from_slice(&w.trailer);

    let mut enc = Encoder::new();
    let mut model = ResidualModel::new();
    let mut s2: Vec<Stage2> = (0..ch).map(|_| Stage2::new(&settings.stage2)).collect();
    let mut start = 0;
    while start < frames {
        let n = frame.min(frames - start);
        let h = HIST.min(start);
        // history + frame, per input channel
        let chan = |c: usize| -> Vec<i64> {
            (start - h..start + n).map(|i| w.samples[i * ch + c] as i64).collect()
        };
        if ch == 2 {
            let l = chan(0);
            let r = chan(1);
            let s: Vec<i64> = l.iter().zip(&r).map(|(&a, &b)| side(a, b)).collect();
            let m: Vec<i64> = l.iter().zip(&r).map(|(&a, &b)| mid(a, b)).collect();
            let pl = plan_channel(&l, h, settings);
            let pr = plan_channel(&r, h, settings);
            let ps = plan_channel(&s, h, settings);
            let pm = plan_channel(&m, h, settings);
            let options = [
                (pl.bits + pr.bits, LR),
                (pl.bits + ps.bits, LS),
                (pr.bits + ps.bits, RS),
                (pm.bits + ps.bits, MS),
            ];
            let mode = options.iter().min_by_key(|o| o.0).unwrap().1;
            enc.raw(mode, 2);
            let (a, b) = match mode {
                LR => (&pl, &pr),
                LS => (&pl, &ps),
                RS => (&pr, &ps),
                _ => (&pm, &ps),
            };
            let ra = write_channel(&mut enc, &mut model, &mut s2[0], 0, a, None);
            write_channel(&mut enc, &mut model, &mut s2[1], 1, b, Some(&ra));
        } else {
            for c in 0..ch {
                let p = plan_channel(&chan(c), h, settings);
                write_channel(&mut enc, &mut model, &mut s2[c], c.min(1), &p, None);
            }
        }
        start += n;
    }
    out.extend_from_slice(&enc.finish());
    Ok(out)
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.d.len() - self.p {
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

/// What a `.mau` file header says about the audio.
#[derive(Debug, Clone)]
pub struct Info {
    pub channels: u16,
    /// From the stored WAV header (0 if it cannot be read).
    pub sample_rate: u32,
    /// Sample frames (one sample per channel).
    pub frames: u64,
    /// Samples per channel in a coded frame.
    pub frame_size: usize,
    /// CRC-32 of the original WAV file.
    pub crc: u32,
    /// Original WAV bytes before the samples.
    pub header: Vec<u8>,
    /// Original WAV bytes after the samples.
    pub trailer: Vec<u8>,
    /// Size of the `.mau` file.
    pub file_size: usize,
}

/// Decodes a `.mau` file one coded frame at a time, so a player can start
/// before the whole file is decoded. The CRC of the original WAV is computed
/// along the way and checked by `finish`.
pub struct StreamDecoder<'a> {
    pub info: Info,
    r: Decoder<'a>,
    body: usize,
    model: ResidualModel,
    s2: Vec<Stage2>,
    a: Vec<i64>,
    b: Vec<i64>,
    /// The last (up to) HIST decoded sample frames, interleaved.
    hist: Vec<i32>,
    buf: Vec<i32>,
    start: usize,
    crc: Crc32,
}

impl<'a> StreamDecoder<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, String> {
        let mut c = Cursor { d: data, p: 0 };
        if c.take(4)? != MAGIC {
            return Err("not a MAU5 file".into());
        }
        let version = c.u8()?;
        if version != VERSION {
            return Err(format!("unsupported version {version}"));
        }
        let channels = c.u16()?;
        let bits = c.u8()?;
        let frame_size = c.u32()? as usize;
        let frames = c.u64()?;
        let crc = c.u32()?;
        let hlen = c.u32()? as usize;
        let header = c.take(hlen)?.to_vec();
        let tlen = c.u32()? as usize;
        let trailer = c.take(tlen)?.to_vec();
        if channels == 0 || bits != 16 || frame_size == 0 || frame_size > 1 << 20 {
            return Err("corrupt file header".into());
        }
        let ch = channels as usize;
        let total = (frames as usize).checked_mul(ch).ok_or("corrupt length")?;
        if total / 4 > data.len().saturating_mul(64) {
            return Err("corrupt length".into()); // more samples than the data could hold
        }
        let mut crc32 = Crc32::new();
        crc32.update(&header);
        Ok(StreamDecoder {
            info: Info {
                channels,
                sample_rate: wav::sample_rate_of_header(&header).unwrap_or(0),
                frames,
                frame_size,
                crc,
                header,
                trailer,
                file_size: data.len(),
            },
            r: Decoder::new(&data[c.p..]),
            body: c.p,
            model: ResidualModel::new(),
            s2: (0..ch).map(|_| Stage2::new(&Stage2Settings::default())).collect(),
            a: Vec::with_capacity(HIST + frame_size),
            b: Vec::with_capacity(HIST + frame_size),
            hist: Vec::with_capacity(HIST * ch),
            buf: Vec::new(),
            start: 0,
            crc: crc32,
        })
    }

    /// Sample frames decoded so far.
    pub fn position(&self) -> u64 {
        self.start as u64
    }

    /// Bytes of the `.mau` file consumed so far (approximate to a few bytes,
    /// since the arithmetic decoder reads ahead).
    pub fn bytes_read(&self) -> usize {
        (self.body + self.r.bytes_read()).min(self.info.file_size)
    }

    /// Decode the next coded frame and append its interleaved samples to
    /// `out`. Returns the number of sample frames added (0 at the end).
    pub fn next_frame(&mut self, out: &mut Vec<i32>) -> Result<usize, String> {
        let frames = self.info.frames as usize;
        let start = self.start;
        if start >= frames {
            return Ok(0);
        }
        let ch = self.info.channels as usize;
        let n = self.info.frame_size.min(frames - start);
        let h = self.hist.len() / ch;
        let (r, a, b, hist) = (&mut self.r, &mut self.a, &mut self.b, &self.hist);
        let buf = &mut self.buf;
        buf.clear();
        buf.resize(n * ch, 0);
        if ch == 2 {
            let mode = r.raw(0, 2);
            a.clear();
            b.clear();
            for i in 0..h {
                let (l, rr) = (hist[i * 2] as i64, hist[i * 2 + 1] as i64);
                let (x, y) = match mode {
                    LR => (l, rr),
                    LS => (l, side(l, rr)),
                    RS => (rr, side(l, rr)),
                    _ => (mid(l, rr), side(l, rr)),
                };
                a.push(x);
                b.push(y);
            }
            let ra = read_channel(r, &mut self.model, &mut self.s2[0], 0, a, h, n, None)?;
            read_channel(r, &mut self.model, &mut self.s2[1], 1, b, h, n, Some(&ra))?;
            for i in 0..n {
                let (x, y) = (a[h + i], b[h + i]);
                let (l, rr) = match mode {
                    LR => (x, y),
                    LS => (x, x - y),
                    RS => (x + y, x),
                    _ => {
                        let rr = x - (y >> 1);
                        (rr + y, rr)
                    }
                };
                buf[i * 2] = l as i32;
                buf[i * 2 + 1] = rr as i32;
            }
        } else {
            for cc in 0..ch {
                a.clear();
                for i in 0..h {
                    a.push(hist[i * ch + cc] as i64);
                }
                read_channel(r, &mut self.model, &mut self.s2[cc], cc.min(1), a, h, n, None)?;
                for i in 0..n {
                    buf[i * ch + cc] = a[h + i] as i32;
                }
            }
        }
        // keep the last HIST sample frames as history for the next frame
        let keep = HIST.min(h + n);
        let mut nh = Vec::with_capacity(keep * ch);
        let from_old = keep.saturating_sub(n);
        nh.extend_from_slice(&self.hist[(h - from_old) * ch..]);
        nh.extend_from_slice(&buf[(n - (keep - from_old)) * ch..]);
        self.hist = nh;
        for &s in buf.iter() {
            self.crc.update(&(s as i16).to_le_bytes());
        }
        out.extend_from_slice(buf);
        self.start += n;
        Ok(n)
    }

    /// Call after the last frame: checks the CRC-32 of the whole restored
    /// WAV file against the one stored by the encoder.
    pub fn finish(&mut self) -> Result<u32, String> {
        if self.start < self.info.frames as usize {
            return Err("decoding is not finished".into());
        }
        let mut c = self.crc.clone();
        c.update(&self.info.trailer);
        let got = c.value();
        if got != self.info.crc {
            return Err("CRC mismatch: decoded file is NOT identical to the original".into());
        }
        Ok(got)
    }
}

pub fn decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut d = StreamDecoder::new(data)?;
    let total = d.info.frames as usize * d.info.channels as usize;
    let mut out = Vec::with_capacity(d.info.header.len() + 2 * total + d.info.trailer.len());
    out.extend_from_slice(&d.info.header);
    let mut buf = Vec::with_capacity(d.info.frame_size * d.info.channels as usize);
    loop {
        buf.clear();
        if d.next_frame(&mut buf)? == 0 {
            break;
        }
        for &s in &buf {
            out.extend_from_slice(&(s as i16).to_le_bytes());
        }
    }
    out.extend_from_slice(&d.info.trailer);
    d.finish()?;
    Ok(out)
}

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
    fn streaming_decoder() {
        let s: Vec<i16> = (0..2 * 9000).map(|i| ((i as f64 / 7.0).sin() * 5000.0) as i16).collect();
        let f = make_wav(2, &s, false, true);
        let c = compress(&f).unwrap();
        let mut d = StreamDecoder::new(&c).unwrap();
        assert_eq!(d.info.sample_rate, 44100);
        assert_eq!(d.info.frames, 9000);
        assert!(d.finish().is_err(), "finish before the end must fail");
        let mut got = vec![];
        let mut sizes = vec![];
        loop {
            let n = d.next_frame(&mut got).unwrap();
            if n == 0 {
                break;
            }
            sizes.push(n);
        }
        assert_eq!(sizes, vec![FRAME, FRAME, 9000 - 2 * FRAME]);
        assert!(got.iter().zip(&s).all(|(&a, &b)| a == b as i32) && got.len() == s.len());
        assert_eq!(d.finish().unwrap(), crc32(&f));
        assert!(d.bytes_read() <= c.len());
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
