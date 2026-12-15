//! MDCT with a sine window, computed through an FFT-based DCT-IV.
//! Block of 2M samples in, M coefficients out; overlap-add of the inverse
//! reconstructs the input exactly (time-domain aliasing cancellation).

/// In-place iterative radix-2 complex FFT.
pub struct Fft {
    n: usize,
    rev: Vec<usize>,
    tw: Vec<(f64, f64)>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two());
        let bits = n.trailing_zeros();
        let rev = (0..n).map(|i| if bits == 0 { 0 } else { i.reverse_bits() >> (usize::BITS - bits) }).collect();
        let tw = (0..n / 2)
            .map(|k| {
                let a = -2.0 * std::f64::consts::PI * k as f64 / n as f64;
                (a.cos(), a.sin())
            })
            .collect();
        Fft { n, rev, tw }
    }

    pub fn run(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;
        for i in 0..n {
            let j = self.rev[i];
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for s in (0..n).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = self.tw[k * step];
                    let (a, b) = (s + k, s + k + half);
                    let xr = re[b] * wr - im[b] * wi;
                    let xi = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - xr;
                    im[b] = im[a] - xi;
                    re[a] += xr;
                    im[a] += xi;
                }
            }
            len *= 2;
        }
    }
}

pub struct Mdct {
    pub m: usize,
    window: Vec<f64>,
    fft: Fft,
    pre: Vec<(f64, f64)>,
    post: Vec<(f64, f64)>,
}

impl Mdct {
    pub fn new(m: usize) -> Self {
        assert!(m >= 4 && m.is_power_of_two());
        let n = 2 * m;
        let pi = std::f64::consts::PI;
        let window = (0..n).map(|i| (pi * (i as f64 + 0.5) / n as f64).sin()).collect();
        let h = m / 2;
        let pre = (0..h)
            .map(|j| {
                let a = -pi * (4 * j + 1) as f64 / (4 * m) as f64;
                (a.cos(), a.sin())
            })
            .collect();
        let post = (0..h)
            .map(|j| {
                let a = -pi * j as f64 / m as f64;
                (a.cos(), a.sin())
            })
            .collect();
        Mdct { m, window, fft: Fft::new(h), pre, post }
    }

    /// DCT-IV of length M (unnormalized): out[k] = sum u[n] cos(pi/M (n+1/2)(k+1/2)).
    fn dct4(&self, u: &[f64], out: &mut [f64]) {
        let m = self.m;
        let h = m / 2;
        let mut re = vec![0.0; h];
        let mut im = vec![0.0; h];
        for j in 0..h {
            let (a, b) = (u[2 * j], u[m - 1 - 2 * j]);
            let (c, s) = self.pre[j];
            re[j] = a * c - b * s;
            im[j] = a * s + b * c;
        }
        self.fft.run(&mut re, &mut im);
        for j in 0..h {
            let (c, s) = self.post[j];
            let r = re[j] * c - im[j] * s;
            let i = re[j] * s + im[j] * c;
            out[2 * j] = r;
            out[m - 1 - 2 * j] = -i;
        }
    }

    /// 2M input samples -> M coefficients.
    pub fn forward(&self, x: &[f64], out: &mut [f64]) {
        self.forward_with(x, &self.window, out)
    }

    /// The sine window of this transform.
    pub fn window(&self) -> &[f64] {
        &self.window
    }

    /// Forward transform with a caller-supplied window of 2M samples.
    pub fn forward_with(&self, x: &[f64], w: &[f64], out: &mut [f64]) {
        let m = self.m;
        let mut u = vec![0.0; m];
        for i in 0..m / 2 {
            u[i] = -x[3 * m / 2 - 1 - i] * w[3 * m / 2 - 1 - i] - x[3 * m / 2 + i] * w[3 * m / 2 + i];
        }
        for i in m / 2..m {
            u[i] = x[i - m / 2] * w[i - m / 2] - x[3 * m / 2 - 1 - i] * w[3 * m / 2 - 1 - i];
        }
        self.dct4(&u, out);
    }

    /// M coefficients -> 2M windowed samples, to be overlap-added.
    pub fn inverse(&self, c: &[f64], out: &mut [f64]) {
        let w = self.window.clone();
        self.inverse_with(c, &w, out)
    }

    /// Inverse transform with a caller-supplied window of 2M samples.
    pub fn inverse_with(&self, c: &[f64], w: &[f64], out: &mut [f64]) {
        let m = self.m;
        let mut u = vec![0.0; m];
        self.dct4(c, &mut u);
        out.iter_mut().for_each(|v| *v = 0.0);
        for i in 0..m / 2 {
            out[3 * m / 2 - 1 - i] -= u[i];
            out[3 * m / 2 + i] -= u[i];
        }
        for i in m / 2..m {
            out[i - m / 2] += u[i];
            out[3 * m / 2 - 1 - i] -= u[i];
        }
        let scale = 2.0 / m as f64;
        for (o, &wv) in out.iter_mut().zip(w) {
            *o *= wv * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_direct_mdct() {
        let m = 16;
        let t = Mdct::new(m);
        let x: Vec<f64> = (0..2 * m).map(|i| ((i * 7919) % 97) as f64 - 48.0).collect();
        let mut fast = vec![0.0; m];
        t.forward(&x, &mut fast);
        let pi = std::f64::consts::PI;
        for k in 0..m {
            let d: f64 = (0..2 * m)
                .map(|n| {
                    let w = (pi * (n as f64 + 0.5) / (2 * m) as f64).sin();
                    x[n] * w * (pi / m as f64 * (n as f64 + 0.5 + m as f64 / 2.0) * (k as f64 + 0.5)).cos()
                })
                .sum();
            assert!((d - fast[k]).abs() < 1e-9, "k={k} {d} {}", fast[k]);
        }
    }

    #[test]
    fn perfect_reconstruction() {
        let m = 64;
        let t = Mdct::new(m);
        let sig: Vec<f64> = (0..m * 10).map(|i| ((i * 31337) % 1001) as f64 - 500.0).collect();
        let mut pad = vec![0.0; m];
        pad.extend_from_slice(&sig);
        pad.extend(vec![0.0; m]);
        let mut out = vec![0.0; pad.len()];
        let (mut c, mut y) = (vec![0.0; m], vec![0.0; 2 * m]);
        for b in 0..pad.len() / m - 1 {
            t.forward(&pad[b * m..b * m + 2 * m], &mut c);
            t.inverse(&c, &mut y);
            for i in 0..2 * m {
                out[b * m + i] += y[i];
            }
        }
        for i in 0..sig.len() {
            assert!((out[m + i] - sig[i]).abs() < 1e-6);
        }
    }
}
