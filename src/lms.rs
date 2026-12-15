//! Stage-2 prediction: sign-error LMS filters that adapt sample by sample,
//! and a stage-3 mixer that learns how much to trust each filter.
//! They run on the LPC residual and remove correlation the per-frame LPC
//! missed (long filters see more history than LPC order 32). Integer only,
//! wrapping arithmetic, so encoder and decoder stay in step on any machine.

pub struct Lms {
    n: usize,
    shift: u32,
    w: Vec<i32>,
    x: Vec<i32>, // inputs, stored twice so the window is contiguous
    a: Vec<i32>, // adapt steps, same layout
    pos: usize,
    avg: i64,
    off: bool,
}

const CLAMP: i64 = 1 << 20;

impl Lms {
    pub fn new(n: usize, shift: u32) -> Self {
        Lms { n, shift, w: vec![0; n], x: vec![0; 2 * n], a: vec![0; 2 * n], pos: 0, avg: 0, off: false }
    }

    fn with(n: usize, shift: u32) -> Self {
        let mut l = Lms::new(n.max(1), shift);
        l.off = n == 0;
        l
    }

    #[inline]
    pub fn predict(&self) -> i64 {
        if self.off {
            return 0;
        }
        let x = &self.x[self.pos..self.pos + self.n];
        let mut dot: i64 = 0;
        for (&w, &v) in self.w.iter().zip(x) {
            dot += w as i64 * v as i64;
        }
        (dot >> self.shift).clamp(-(1 << 40), 1 << 40)
    }

    /// Move the weights toward a smaller error.
    #[inline]
    pub fn adapt(&mut self, err: i64) {
        if err == 0 {
            return;
        }
        let a = &self.a[self.pos..self.pos + self.n];
        if err > 0 {
            for (w, &s) in self.w.iter_mut().zip(a) {
                *w = w.wrapping_add(s);
            }
        } else {
            for (w, &s) in self.w.iter_mut().zip(a) {
                *w = w.wrapping_sub(s);
            }
        }
    }

    /// Append the newest input sample.
    #[inline]
    pub fn push(&mut self, v: i64) {
        let v = v.clamp(-CLAMP, CLAMP);
        let mag = v.abs();
        let step = if mag == 0 {
            0
        } else if mag > 3 * self.avg {
            32
        } else if 3 * mag > 4 * self.avg {
            16
        } else {
            8
        };
        let step = if v < 0 { -step } else { step };
        self.avg += (mag - self.avg) / 16;
        // slide window: oldest at pos+1 after the write
        let n = self.n;
        self.x[self.pos] = v as i32;
        self.x[self.pos + n] = v as i32;
        self.a[self.pos] = step;
        self.a[self.pos + n] = step;
        self.pos += 1;
        if self.pos == n {
            self.pos = 0;
        }
    }
}

/// The per-channel cascade: long filter, short filter, and (for the second
/// channel of a stereo pair) a filter fed by the first channel's residual.
pub struct Stage2 {
    long: Lms,
    short: Lms,
    cross: Lms,
    /// Weights (Q14) for combining the three predictions.
    mw: [i64; 3],
    mstep: i64,
}

pub struct Stage2Settings {
    pub long: usize,
    pub long_shift: u32,
    pub short: usize,
    pub short_shift: u32,
    pub cross: usize,
    pub cross_shift: u32,
    /// Step for the weights combining the three predictions (0 = plain sum).
    pub mix_step: i64,
}

pub const DEFAULT: Stage2Settings = Stage2Settings {
    long: 512,
    long_shift: 16,
    short: 16,
    short_shift: 14,
    cross: 16,
    cross_shift: 14,
    mix_step: 256,
};

impl Stage2 {
    pub fn new(s: &Stage2Settings) -> Self {
        Stage2 {
            long: Lms::with(s.long, s.long_shift),
            short: Lms::with(s.short, s.short_shift),
            cross: Lms::with(s.cross, s.cross_shift),
            mw: [1 << 14; 3],
            mstep: s.mix_step,
        }
    }

    /// Encoder: LPC residual `e1` -> final residual. `other` = the first
    /// channel's final residual at this time, if this is a second channel.
    pub fn encode(&mut self, e1: i64, other: Option<i64>) -> i64 {
        let pa = self.long.predict();
        let pb = self.short.predict();
        let pc = match other {
            Some(o) => {
                self.cross.push(o);
                self.cross.predict()
            }
            None => 0,
        };
        let r = e1.wrapping_sub(self.combine(pa, pb, pc));
        let e2 = e1.wrapping_sub(pa);
        let e3 = e2.wrapping_sub(pb);
        let ec = e3.wrapping_sub(pc);
        self.finish(e1, e2, e3, ec, other.is_some());
        self.mix_adapt(r, pa, pb, pc);
        r
    }

    #[inline]
    fn combine(&self, pa: i64, pb: i64, pc: i64) -> i64 {
        if self.mstep == 0 {
            return pa.wrapping_add(pb).wrapping_add(pc);
        }
        let s = self.mw[0] * pa + self.mw[1] * pb + self.mw[2] * pc;
        s >> 14
    }

    #[inline]
    fn mix_adapt(&mut self, r: i64, pa: i64, pb: i64, pc: i64) {
        if self.mstep == 0 || r == 0 {
            return;
        }
        let sr = r.signum();
        for (w, p) in self.mw.iter_mut().zip([pa, pb, pc]) {
            *w = (*w + sr * p.signum() * self.mstep).clamp(-(1 << 16), 1 << 16);
        }
    }

    /// Decoder: final residual -> LPC residual.
    pub fn decode(&mut self, r: i64, other: Option<i64>) -> i64 {
        let pa = self.long.predict();
        let pb = self.short.predict();
        let pc = match other {
            Some(o) => {
                self.cross.push(o);
                self.cross.predict()
            }
            None => 0,
        };
        let e1 = r.wrapping_add(self.combine(pa, pb, pc));
        let e2 = e1.wrapping_sub(pa);
        let e3 = e2.wrapping_sub(pb);
        let ec = e3.wrapping_sub(pc);
        self.finish(e1, e2, e3, ec, other.is_some());
        self.mix_adapt(r, pa, pb, pc);
        e1
    }

    #[inline]
    fn finish(&mut self, e1: i64, e2: i64, e3: i64, r: i64, cross: bool) {
        self.long.adapt(e2);
        self.long.push(e1);
        self.short.adapt(e3);
        self.short.push(e2);
        if cross {
            self.cross.adapt(r);
        }
    }
}

