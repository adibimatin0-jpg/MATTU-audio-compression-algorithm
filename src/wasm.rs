//! WebAssembly interface for the browser player (`player/`).
//!
//! Plain C-ABI exports, no bindings generator, so the crate keeps zero
//! dependencies. One file is open at a time:
//!
//! 1. `mau_alloc(len)` -> pointer; JS copies the `.mau` bytes there.
//! 2. `mau_open(ptr, len)` -> 0, or -1 (message at `mau_error_ptr/len`).
//! 3. Read `mau_channels`, `mau_sample_rate`, `mau_frames`, ...
//! 4. Repeat `mau_decode(max_frames)`: decodes up to that many coded frames
//!    into an i16 buffer at `mau_out_ptr`; returns sample frames decoded
//!    (0 at the end, -1 on error). `mau_frame_bytes_ptr` holds the bytes of
//!    `.mau` data each coded frame used (u32 per frame).
//! 5. `mau_finish()` -> 1 if the CRC-32 of the restored WAV matches.
//! 6. `mau_close()`.

use crate::codec::StreamDecoder;
use std::cell::RefCell;

struct State {
    dec: StreamDecoder<'static>,
    input: *mut u8,
    input_len: usize,
    out: Vec<i16>,
    frame_bytes: Vec<u32>,
    tmp: Vec<i32>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static ERROR: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PENDING: RefCell<Option<(*mut u8, usize)>> = const { RefCell::new(None) };
}

fn set_error(e: &str) {
    ERROR.with(|x| *x.borrow_mut() = e.as_bytes().to_vec());
}

fn with<T>(default: T, f: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|s| s.borrow_mut().as_mut().map_or(default, f))
}

fn free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: made by `mau_alloc` from a Vec<u8> of exactly this length.
        unsafe { drop(Vec::from_raw_parts(ptr, len, len)) };
    }
}

/// Memory for the input file; owned by the decoder after `mau_open`.
#[unsafe(no_mangle)]
pub extern "C" fn mau_alloc(len: usize) -> *mut u8 {
    mau_close();
    let mut v = vec![0u8; len].into_boxed_slice();
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    PENDING.with(|x| *x.borrow_mut() = Some((p, len)));
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_open(ptr: *mut u8, len: usize) -> i32 {
    let ok = PENDING.with(|x| x.borrow_mut().take()) == Some((ptr, len));
    if !ok {
        set_error("mau_open: buffer was not made by mau_alloc");
        return -1;
    }
    // SAFETY: the buffer lives until `mau_close`, which drops the decoder first.
    let data: &'static [u8] = unsafe { std::slice::from_raw_parts(ptr, len) };
    match StreamDecoder::new(data) {
        Ok(dec) => {
            STATE.with(|s| {
                *s.borrow_mut() = Some(State {
                    dec,
                    input: ptr,
                    input_len: len,
                    out: Vec::new(),
                    frame_bytes: Vec::new(),
                    tmp: Vec::new(),
                })
            });
            0
        }
        Err(e) => {
            free(ptr, len);
            set_error(&e);
            -1
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_close() {
    if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
        let (p, n) = (st.input, st.input_len);
        drop(st);
        free(p, n);
    }
    if let Some((p, n)) = PENDING.with(|x| x.borrow_mut().take()) {
        free(p, n);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_channels() -> u32 {
    with(0, |s| s.dec.info.channels as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_sample_rate() -> u32 {
    with(0, |s| s.dec.info.sample_rate)
}

/// Total sample frames (f64, exact below 2^53).
#[unsafe(no_mangle)]
pub extern "C" fn mau_frames() -> f64 {
    with(0.0, |s| s.dec.info.frames as f64)
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_frame_size() -> u32 {
    with(0, |s| s.dec.info.frame_size as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_header_len() -> u32 {
    with(0, |s| s.dec.info.header.len() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_header_ptr() -> *const u8 {
    with(std::ptr::null(), |s| s.dec.info.header.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_trailer_len() -> u32 {
    with(0, |s| s.dec.info.trailer.len() as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_trailer_ptr() -> *const u8 {
    with(std::ptr::null(), |s| s.dec.info.trailer.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_crc_expected() -> u32 {
    with(0, |s| s.dec.info.crc)
}

/// Decode up to `max_frames` coded frames. Returns sample frames decoded.
#[unsafe(no_mangle)]
pub extern "C" fn mau_decode(max_frames: u32) -> i32 {
    with(-1, |s| {
        s.out.clear();
        s.frame_bytes.clear();
        for _ in 0..max_frames.max(1) {
            let before = s.dec.bytes_read();
            s.tmp.clear();
            match s.dec.next_frame(&mut s.tmp) {
                Ok(0) => break,
                Ok(_) => {
                    s.out.extend(s.tmp.iter().map(|&v| v as i16));
                    s.frame_bytes.push((s.dec.bytes_read() - before) as u32);
                }
                Err(e) => {
                    set_error(&e);
                    return -1;
                }
            }
        }
        (s.out.len() / s.dec.info.channels as usize) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_out_ptr() -> *const i16 {
    with(std::ptr::null(), |s| s.out.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_frame_bytes_ptr() -> *const u32 {
    with(std::ptr::null(), |s| s.frame_bytes.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_frame_bytes_len() -> u32 {
    with(0, |s| s.frame_bytes.len() as u32)
}

/// 1 if the restored WAV's CRC-32 matches the stored one, 0 if not.
#[unsafe(no_mangle)]
pub extern "C" fn mau_finish() -> i32 {
    with(0, |s| match s.dec.finish() {
        Ok(_) => 1,
        Err(e) => {
            set_error(&e);
            0
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_error_ptr() -> *const u8 {
    ERROR.with(|x| x.borrow().as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn mau_error_len() -> u32 {
    ERROR.with(|x| x.borrow().len() as u32)
}
