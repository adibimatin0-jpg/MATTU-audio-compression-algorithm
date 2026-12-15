//! Minimal PCM WAV reader. Splits the file into header bytes, samples and
//! trailer bytes so that `header + samples + trailer` is the original file,
//! byte for byte.

#[derive(Debug, Clone)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    /// Interleaved samples (L, R, L, R, ...). Always a whole number of
    /// sample frames (one sample per channel).
    pub samples: Vec<i32>,
    /// Every byte before the sample data.
    pub header: Vec<u8>,
    /// Every byte after the coded samples: extra chunks, padding, and any
    /// incomplete sample frame at the end of the data chunk.
    pub trailer: Vec<u8>,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

pub fn parse(bytes: &[u8]) -> Result<Wav, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(bytes, pos + 4) as usize;
        let body = pos + 8;
        if id == b"fmt " {
            if size < 16 || body + 16 > bytes.len() {
                return Err("fmt chunk too small".into());
            }
            fmt = Some((
                u16_at(bytes, body),      // format tag
                u16_at(bytes, body + 2),  // channels
                u32_at(bytes, body + 4),  // sample rate
                u16_at(bytes, body + 14), // bits per sample
            ));
        } else if id == b"data" {
            let (tag, channels, sample_rate, bits) = fmt.ok_or("data before fmt")?;
            if tag != 1 && tag != 0xFFFE {
                return Err(format!("unsupported format tag {tag} (only PCM)"));
            }
            if bits != 16 {
                return Err(format!("{bits}-bit audio is not supported yet (only 16-bit)"));
            }
            if channels == 0 {
                return Err("zero channels".into());
            }
            let end = body.saturating_add(size).min(bytes.len());
            let frame_bytes = 2 * channels as usize;
            let coded_end = body + (end - body) / frame_bytes * frame_bytes;
            let samples = bytes[body..coded_end]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
                .collect();
            return Ok(Wav {
                sample_rate,
                channels,
                bits_per_sample: bits,
                samples,
                header: bytes[..body].to_vec(),
                trailer: bytes[coded_end..].to_vec(),
            });
        }
        if body.saturating_add(size) > bytes.len() {
            return Err("truncated chunk".into());
        }
        pos = body + size + (size & 1); // chunks are padded to even length
    }
    Err("no data chunk".into())
}

/// Sample rate from the `fmt ` chunk of stored WAV header bytes.
pub fn sample_rate_of_header(h: &[u8]) -> Option<u32> {
    if h.len() < 12 || &h[0..4] != b"RIFF" {
        return None;
    }
    let mut pos = 12;
    while pos + 8 <= h.len() {
        let size = u32_at(h, pos + 4) as usize;
        if &h[pos..pos + 4] == b"fmt " && pos + 16 <= h.len() {
            return Some(u32_at(h, pos + 12));
        }
        pos = pos.checked_add(8 + size + (size & 1))?;
    }
    None
}

/// Rebuild the original file bytes.
pub fn write(w: &Wav) -> Vec<u8> {
    let mut out = Vec::with_capacity(w.header.len() + 2 * w.samples.len() + w.trailer.len());
    out.extend_from_slice(&w.header);
    for &s in &w.samples {
        out.extend_from_slice(&(s as i16).to_le_bytes());
    }
    out.extend_from_slice(&w.trailer);
    out
}
