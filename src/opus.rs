//! Mono 20 ms, 16 kHz for voice notes, 48 kHz for live streams.
//! Encoder and decoder are exclusive to their owning audio worker.
use std::ffi::c_void;
type State = *mut c_void;
#[link(name = "pt_opus", kind = "static")]
unsafe extern "C" {
    fn opus_encoder_create(rate: i32, channels: i32, app: i32, error: *mut i32) -> State;
    fn opus_encoder_ctl(state: State, request: i32, ...) -> i32;
    fn opus_encoder_destroy(state: State);
    fn opus_encode_float(
        state: State,
        input: *const f32,
        n: i32,
        out: *mut u8,
        capacity: i32,
    ) -> i32;
    fn opus_decoder_create(rate: i32, channels: i32, error: *mut i32) -> State;
    fn opus_decoder_destroy(state: State);
    fn opus_decode_float(
        state: State,
        input: *const u8,
        len: i32,
        out: *mut f32,
        n: i32,
        fec: i32,
    ) -> i32;
}
#[repr(i32)]
pub enum Application {
    Voip = 2048,
    Audio = 2049,
}
pub struct OpusEncoder {
    state: State,
    n: usize,
    pub complexity: i32,
    pub bitrate_bps: i32,
    pub use_inband_fec: bool,
    pub packet_loss_perc: i32,
    dtx: bool,
    previous: [i32; 5],
}
impl OpusEncoder {
    pub fn new(rate: i32, channels: i32, app: Application) -> Result<Self, ()> {
        if !matches!(rate, 16000 | 48000) || channels != 1 {
            return Err(());
        }
        let mut err = 0;
        let state = unsafe { opus_encoder_create(rate, 1, app as i32, &mut err) };
        if state.is_null() || err != 0 {
            return Err(());
        }
        Ok(Self {
            state,
            n: (rate / 50) as usize,
            complexity: 6,
            bitrate_bps: 48000,
            use_inband_fec: false,
            packet_loss_perc: 0,
            dtx: false,
            previous: [-1; 5],
        })
    }
    pub fn set_dtx(&mut self, on: bool) {
        self.dtx = on;
    }
    pub fn encode(&mut self, x: &[f32], n: usize, out: &mut [u8]) -> Result<usize, ()> {
        if n != self.n || x.len() != n || out.is_empty() || out.len() > 1275 {
            return Err(());
        }
        let settings = [
            self.complexity,
            self.bitrate_bps,
            self.use_inband_fec as i32,
            self.packet_loss_perc,
            self.dtx as i32,
        ];
        // OPUS_SET_* requests in opus_defines.h take exactly one signed int.
        for (i, req) in [4010, 4002, 4012, 4014, 4016].into_iter().enumerate() {
            if self.previous[i] != settings[i]
                && unsafe { opus_encoder_ctl(self.state, req, settings[i]) } != 0
            {
                return Err(());
            }
        }
        self.previous = settings;
        let len = unsafe {
            opus_encode_float(
                self.state,
                x.as_ptr(),
                n as i32,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        usize::try_from(len).map_err(|_| ())
    }
}
impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe { opus_encoder_destroy(self.state) }
    }
}
pub struct OpusDecoder {
    state: State,
    n: usize,
}
impl OpusDecoder {
    pub fn new(rate: i32, channels: i32) -> Result<Self, ()> {
        if !matches!(rate, 16000 | 48000) || channels != 1 {
            return Err(());
        }
        let mut err = 0;
        let state = unsafe { opus_decoder_create(rate, channels, &mut err) };
        if state.is_null() || err != 0 {
            return Err(());
        }
        Ok(Self {
            state,
            n: (rate / 50) as usize,
        })
    }
    pub fn decode(&mut self, data: &[u8], n: usize, out: &mut [f32]) -> Result<usize, ()> {
        self.run(data, n, out, false)
    }
    pub fn decode_fec(&mut self, data: &[u8], n: usize, out: &mut [f32]) -> Result<usize, ()> {
        self.run(data, n, out, true)
    }
    fn run(&mut self, data: &[u8], n: usize, out: &mut [f32], fec: bool) -> Result<usize, ()> {
        if n != self.n || out.len() < n || data.len() > 1275 {
            return Err(());
        }
        let p = if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr()
        };
        let count = unsafe {
            opus_decode_float(
                self.state,
                p,
                data.len() as i32,
                out.as_mut_ptr(),
                n as i32,
                fec as i32,
            )
        };
        usize::try_from(count).map_err(|_| ())
    }
}
impl Drop for OpusDecoder {
    fn drop(&mut self) {
        unsafe { opus_decoder_destroy(self.state) }
    }
}
