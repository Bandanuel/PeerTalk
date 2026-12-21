//! Exclusive SpeexDSP states. The render reference is tapped after dequeue,
//! so queued audio and muted samples are never mistaken for audible playback.
use super::{Frame, N};
use anyhow::{Result, ensure};
use std::ffi::c_void;
type State = *mut c_void;
#[link(name = "speex_peertalk", kind = "static")]
unsafe extern "C" {
    fn speex_echo_state_init(size: i32, tail: i32) -> State;
    fn speex_echo_ctl(s: State, request: i32, arg: State) -> i32;
    fn speex_echo_cancellation(s: State, mic: *const i16, reference: *const i16, out: *mut i16);
    fn speex_echo_state_destroy(s: State);
    fn speex_resampler_init(
        channels: u32,
        from: u32,
        to: u32,
        quality: i32,
        err: *mut i32,
    ) -> State;
    fn speex_resampler_process_float(
        s: State,
        channel: u32,
        input: *const f32,
        ilen: *mut u32,
        out: *mut f32,
        olen: *mut u32,
    ) -> i32;
    fn speex_resampler_destroy(s: State);
}
pub(super) struct Echo(State);
impl Echo {
    pub fn new() -> Result<Self> {
        // 20 ms blocks, 200 ms tail includes device and room delay.
        let p = unsafe { speex_echo_state_init(N as i32, 9600) };
        ensure!(!p.is_null(), "Speex AEC");
        let state = Self(p);
        let mut rate = 48000i32;
        ensure!(
            unsafe { speex_echo_ctl(p, 24, (&mut rate as *mut i32).cast()) } == 0,
            "Speex AEC rate"
        );
        Ok(state)
    }
    pub fn apply(&mut self, x: &mut Frame, r: &Frame) {
        let quantize = |s: f32| (s * 32768.).round() as i16;
        let input = x.map(quantize);
        let reference = r.map(quantize);
        let mut clean = [0i16; N];
        // Each slice has exactly the frame size supplied at initialization.
        unsafe {
            speex_echo_cancellation(
                self.0,
                input.as_ptr(),
                reference.as_ptr(),
                clean.as_mut_ptr(),
            )
        };
        for (v, a) in x.iter_mut().zip(clean) {
            *v = f32::from(a) / 32768.;
        }
    }
}
impl Drop for Echo {
    fn drop(&mut self) {
        unsafe { speex_echo_state_destroy(self.0) }
    }
}

pub(super) struct Resampler(State);
// Ownership moves once into the capture callback. No shared access or global state.
unsafe impl Send for Resampler {}
impl Resampler {
    pub fn new(rate: u32) -> Result<Self> {
        let mut err = 0;
        let p = unsafe { speex_resampler_init(1, rate, 48000, 5, &mut err) };
        ensure!(!p.is_null(), "Speex resampler");
        let r = Self(p);
        ensure!(err == 0, "Speex resampler error");
        Ok(r)
    }
    pub fn process(&mut self, input: &[f32; 128], out: &mut Frame) -> usize {
        let mut i = 128;
        let mut n = N as u32;
        let rc = unsafe {
            speex_resampler_process_float(
                self.0,
                0,
                input.as_ptr(),
                &mut i,
                out.as_mut_ptr(),
                &mut n,
            )
        };
        if rc == 0 && i == 128 { n as usize } else { 0 }
    }
}
impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { speex_resampler_destroy(self.0) }
    }
}
pub(super) fn enabled(mode: u8, output: &str, music: bool) -> bool {
    let s = output.to_lowercase();
    mode == 2
        || (mode == 1
            && !music
            && ![
                "headphone",
                "headset",
                "наушник",
                "гарнитур",
                "airpods",
                "earbud",
            ]
            .iter()
            .any(|pattern| s.contains(pattern)))
}
