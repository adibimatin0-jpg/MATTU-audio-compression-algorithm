//! Context-mixing building blocks: binary arithmetic coder, adaptive
//! counters, logistic mixer. Integer math only, so every machine produces
//! and decodes exactly the same bits.

// ---------------------------------------------------------------- squash / stretch

/// Logistic function: stretch domain (-2047..2047) -> probability (0..4095).
pub fn squash(d: i32) -> i32 {
    const T: [i32; 33] = [
        1, 2, 3, 6, 10, 16, 27, 45, 73, 120, 194, 310, 488, 747, 1101, 1546, 2047, 2549, 2994, 3348,
        3607, 3785, 3901, 3975, 4022, 4050, 4068, 4079, 4085, 4089, 4092, 4093, 4094,
    ];
    if d > 2047 {
        return 4095;
    }
    if d < -2047 {
        return 1;
    }
    let w = d & 127;
    let i = ((d >> 7) + 16) as usize;
    (T[i] * (128 - w) + T[i + 1] * w + 64) >> 7
}

/// Inverse of squash: probability (0..4095) -> stretch domain.
pub struct Stretch(Vec<i16>);

impl Stretch {
    pub fn new() -> Self {
        let mut t = vec![0i16; 4096];
        let mut pi = 0usize;
        for x in -2047..=2047 {
            let v = squash(x) as usize;
            for j in pi..=v {
                t[j] = x as i16;
            }
            pi = v + 1;
        }
        for j in pi..4096 {
            t[j] = 2047;
        }
        Stretch(t)
    }
    #[inline]
    pub fn get(&self, p12: i32) -> i32 {
        self.0[p12 as usize] as i32
    }
}

// ---------------------------------------------------------------- arithmetic coder

/// Shared interface so a model is written once for both directions.
/// `code` takes the bit (ignored when decoding) and P(bit = 1) in 16 bits,
/// and returns the actual bit.
pub trait Coder {
    fn code(&mut self, bit: u32, p16: u32) -> u32;

    /// Category of the bits that follow, for bit accounting (ignored by
    /// the real coders).
    #[inline]
    fn cat(&mut self, _c: usize) {}

    /// `n` bits with probability 1/2 each, most significant first.
    fn raw(&mut self, v: u64, n: u32) -> u64 {
        let mut out = 0;
        for i in (0..n).rev() {
            out = (out << 1) | self.code(((v >> i) & 1) as u32, 32768) as u64;
        }
        out
    }
}

#[inline]
fn split(x1: u32, x2: u32, p16: u32) -> u32 {
    let p = p16.clamp(1, 65535) as u64;
    x1 + (((x2 - x1) as u64 * p) >> 16) as u32
}

pub struct Encoder {
    x1: u32,
    x2: u32,
    pub out: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Self {
        Encoder { x1: 0, x2: u32::MAX, out: Vec::new() }
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.out.extend_from_slice(&self.x1.to_be_bytes());
        self.out
    }
}

impl Coder for Encoder {
    #[inline]
    fn code(&mut self, bit: u32, p16: u32) -> u32 {
        let xmid = split(self.x1, self.x2, p16);
        if bit != 0 {
            self.x2 = xmid;
        } else {
            self.x1 = xmid + 1;
        }
        while (self.x1 ^ self.x2) & 0xFF00_0000 == 0 {
            self.out.push((self.x2 >> 24) as u8);
            self.x1 <<= 8;
            self.x2 = (self.x2 << 8) | 255;
        }
        bit
    }
}

pub struct Decoder<'a> {
    x1: u32,
    x2: u32,
    x: u32,
    data: &'a [u8],
    pos: usize,
    /// Bytes read past the end (a valid stream needs at most 4).
    pub overrun: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        let mut d = Decoder { x1: 0, x2: u32::MAX, x: 0, data, pos: 0, overrun: 0 };
        for _ in 0..4 {
            d.x = (d.x << 8) | d.byte();
        }
        d
    }
    /// Bytes of input consumed so far.
    pub fn bytes_read(&self) -> usize {
        self.pos
    }
    #[inline]
    fn byte(&mut self) -> u32 {
        if self.pos < self.data.len() {
            self.pos += 1;
            self.data[self.pos - 1] as u32
        } else {
            self.overrun += 1;
            0
        }
    }
}

impl Coder for Decoder<'_> {
    #[inline]
    fn code(&mut self, _bit: u32, p16: u32) -> u32 {
        let xmid = split(self.x1, self.x2, p16);
        let bit = (self.x <= xmid) as u32;
        if bit != 0 {
            self.x2 = xmid;
        } else {
            self.x1 = xmid + 1;
        }
        while (self.x1 ^ self.x2) & 0xFF00_0000 == 0 {
            self.x1 <<= 8;
            self.x2 = (self.x2 << 8) | 255;
            self.x = (self.x << 8) | self.byte();
        }
        bit
    }
}

// ---------------------------------------------------------------- counters

/// Adaptive probability with a hit count: adapts fast at first, then slower.
#[derive(Clone, Copy)]
pub struct Ctr {
    p: u16,
    n: u8,
}

impl Default for Ctr {
    fn default() -> Self {
        Ctr { p: 32768, n: 0 }
    }
}

/// 65536 / (n + 1.5)
const fn recip_table() -> [i32; 256] {
    let mut t = [0i32; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = (65536 * 2 / (2 * i as i32 + 3)) as i32;
        i += 1;
    }
    t
}
const RECIP: [i32; 256] = recip_table();

impl Ctr {
    /// P(1) in 16 bits.
    #[inline]
    pub fn p(self) -> u32 {
        self.p as u32
    }
    #[inline]
    pub fn update(&mut self, bit: u32, limit: u8) {
        let target = if bit != 0 { 65535 } else { 0 };
        let p = self.p as i32;
        let np = p + (((target - p) * RECIP[self.n as usize]) >> 16);
        self.p = np.clamp(64, 65535 - 64) as u16;
        if self.n < limit {
            self.n += 1;
        }
    }
}

// ---------------------------------------------------------------- mixer

/// Logistic mixer: combines N predictions in the stretch domain, with one
/// weight vector per selector value.
pub struct Mixer {
    n: usize,
    w: Vec<i32>,
    x: Vec<i32>,
    sel: usize,
    pr: i32,
    lr: i32,
    shift: u32,
}

impl Mixer {
    pub fn new(n: usize, sets: usize, lr: i32) -> Self {
        Self::with_shift(n, sets, lr, 10)
    }
    /// Learning rate lr / 2^(shift - 10) relative to `new`.
    pub fn with_shift(n: usize, sets: usize, lr: i32, shift: u32) -> Self {
        Mixer { n, w: vec![(1 << 16) / n as i32; n * sets], x: vec![0; n], sel: 0, pr: 2048, lr, shift }
    }
    #[inline]
    pub fn set_input(&mut self, i: usize, st: i32) {
        self.x[i] = st;
    }
    /// Returns P(1) in 12 bits.
    #[inline]
    pub fn mix(&mut self, sel: usize) -> i32 {
        self.sel = sel * self.n;
        let w = &self.w[self.sel..self.sel + self.n];
        let dot: i64 = w.iter().zip(&self.x).map(|(&a, &b)| a as i64 * b as i64).sum();
        self.pr = squash((dot >> 16).clamp(-2047, 2047) as i32);
        self.pr
    }
    #[inline]
    pub fn update(&mut self, bit: u32) {
        let err = (((bit as i32) << 12) - self.pr) * self.lr;
        let w = &mut self.w[self.sel..self.sel + self.n];
        for (wi, &xi) in w.iter_mut().zip(&self.x) {
            *wi += (xi * err) >> self.shift;
        }
    }
}

/// Adaptive probability map (SSE): refines a probability given a context,
/// interpolating between 33 buckets of the stretched input.
pub struct Apm {
    t: Vec<u16>,
    idx: usize,
}

impl Apm {
    pub fn new(contexts: usize) -> Self {
        let mut t = vec![0u16; contexts * 33];
        for c in 0..contexts {
            for j in 0..33 {
                t[c * 33 + j] = (squash((j as i32 - 16) * 128) * 16) as u16;
            }
        }
        Apm { t, idx: 0 }
    }
    /// `st` = stretched input probability; returns P(1) in 12 bits.
    #[inline]
    pub fn refine(&mut self, st: i32, ctx: usize) -> i32 {
        let s = st.clamp(-2047, 2047) + 2048;
        let lo = (s >> 7) as usize;
        let w = s & 127;
        self.idx = ctx * 33 + lo + ((w >> 6) as usize);
        let a = self.t[ctx * 33 + lo] as i32;
        let b = self.t[ctx * 33 + lo + 1] as i32;
        ((a * (128 - w) + b * w) >> 11).clamp(1, 4095)
    }
    #[inline]
    pub fn update(&mut self, bit: u32, rate: i32) {
        let target = if bit != 0 { 65535 } else { 0 };
        let v = self.t[self.idx] as i32;
        self.t[self.idx] = (v + ((target - v) >> rate)) as u16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coder_roundtrip() {
        let mut seed = 5u64;
        let mut bits = vec![];
        let mut probs = vec![];
        for _ in 0..100_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let p = ((seed >> 40) % 65535 + 1) as u32;
            let bit = (((seed >> 20) % 65536) < p as u64) as u32;
            bits.push(bit);
            probs.push(p);
        }
        let mut e = Encoder::new();
        for (&b, &p) in bits.iter().zip(&probs) {
            e.code(b, p);
        }
        let data = e.finish();
        let mut d = Decoder::new(&data);
        for (&b, &p) in bits.iter().zip(&probs) {
            assert_eq!(d.code(0, p), b);
        }
    }

    #[test]
    fn stretch_inverts_squash() {
        let s = Stretch::new();
        for d in (-1500..1500).step_by(25) {
            assert!((s.get(squash(d)) - d).abs() < 25, "{d}");
        }
    }
}
