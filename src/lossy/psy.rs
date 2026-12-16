//! Simple psychoacoustic model: for each frequency band of an MDCT block,
//! how much quantization noise the ear will not notice.
//!
//! - Masking: every band's energy masks its neighbours, spreading over the
//!   Bark scale (-27 dB per Bark toward lower frequencies, -15 dB per Bark
//!   toward higher ones).
//! - Tonality: tones mask much less than noise. Spectral flatness inside the
//!   band moves the offset between (14.5 + Bark) dB (tone) and 5.5 dB (noise).
//! - Absolute threshold of hearing (Terhardt), assuming a full-scale sine
//!   plays at 96 dB SPL.
//!
//! Energies and thresholds are in the MDCT domain: for a block of M
//! coefficients, sum(X^2) = M/2 * sum(x^2) over M samples.

pub struct Band {
    pub start: usize,
    pub end: usize,
    pub bark: f64,
    /// Threshold of hearing for the band, MDCT-domain energy.
    pub ath: f64,
}

pub struct Psy {
    pub bands: Vec<Band>,
    /// Masking offsets in dB: (tone_off + Bark) for a tone, noise_off for
    /// noise (defaults 14.5 and 5.5; the encoder may change them).
    pub tone_off: f64,
    pub noise_off: f64,
    /// spread[i][j]: fraction of band j's energy that masks band i.
    spread: Vec<Vec<f64>>,
}

fn bark(f: f64) -> f64 {
    13.0 * (0.00076 * f).atan() + 3.5 * (f / 7500.0).powi(2).atan()
}

/// Threshold of hearing in dB SPL (Terhardt).
fn ath_db(f: f64) -> f64 {
    let k = (f / 1000.0).max(0.02);
    3.64 * k.powf(-0.8) - 6.5 * (-0.6 * (k - 3.3).powi(2)).exp() + 1e-3 * k.powi(4)
}

/// Band edges: 4 bins wide at the bottom, growing with frequency to at most 32.
pub fn band_edges(m: usize) -> Vec<usize> {
    let mut e = vec![0];
    let mut s = 0;
    while s < m {
        let w = ((s as f64 * 0.08).round() as usize / 4 * 4).clamp(4, 32);
        s = (s + w).min(m);
        e.push(s);
    }
    e
}

impl Psy {
    pub fn new(m: usize, rate: u32) -> Self {
        let edges = band_edges(m);
        let hz = |bin: f64| (bin + 0.5) * rate as f64 / (2 * m) as f64;
        // full-scale sine (amplitude 32768) = 96 dB SPL; MDCT energy of a
        // time-domain power P over a block is M^2/2 * P
        let ath_energy = |db: f64| {
            let p = 32768.0f64.powi(2) / 2.0 * 10f64.powf((db - 96.0) / 10.0);
            p * (m * m) as f64 / 2.0
        };
        let bands: Vec<Band> = edges
            .windows(2)
            .map(|w| {
                let (start, end) = (w[0], w[1]);
                let fc = hz((start + end) as f64 / 2.0 - 0.5);
                let ath_min = (start..end).map(|b| ath_db(hz(b as f64))).fold(f64::MAX, f64::min);
                Band { start, end, bark: bark(fc), ath: ath_energy(ath_min) }
            })
            .collect();
        let spread = bands
            .iter()
            .map(|bi| {
                bands
                    .iter()
                    .map(|bj| {
                        let dz = bi.bark - bj.bark; // maskee above masker: dz > 0
                        let db = if dz >= 0.0 { -15.0 * dz } else { 27.0 * dz };
                        10f64.powf(db / 10.0)
                    })
                    .collect()
            })
            .collect();
        Psy { bands, spread, tone_off: 14.5, noise_off: 5.5 }
    }

    /// Band energies and masking thresholds of one block.
    pub fn analyze(&self, x: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let nb = self.bands.len();
        let mut energy = vec![0.0; nb];
        let mut offset = vec![0.0; nb];
        for (i, b) in self.bands.iter().enumerate() {
            let w = (b.end - b.start) as f64;
            let mut sum = 0.0;
            let mut logsum = 0.0;
            for &v in &x[b.start..b.end] {
                let e = v * v + 1e-3;
                sum += e;
                logsum += e.ln();
            }
            energy[i] = sum;
            // spectral flatness in dB: 0 for noise, very negative for a tone
            let sfm_db = 10.0 / std::f64::consts::LN_10 * (logsum / w - (sum / w).ln());
            let tonal = (sfm_db / -25.0).clamp(0.0, 1.0);
            offset[i] = tonal * (self.tone_off + b.bark) + (1.0 - tonal) * self.noise_off;
        }
        let thr = (0..nb)
            .map(|i| {
                let s: f64 = (0..nb).map(|j| energy[j] * self.spread[i][j]).sum();
                (s * 10f64.powf(-offset[i] / 10.0)).max(self.bands[i].ath)
            })
            .collect();
        (energy, thr)
    }
}
