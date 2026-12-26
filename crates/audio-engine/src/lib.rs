//! Pure-Rust Windows WASAPI dual-PC audio capture, per-app loopback, microphone,
//! multi-device fan-out, and DSP engine for LinkDesk.

pub mod dsp;
pub mod wasapi;

pub use dsp::{
    canonical_i16_to_raw, pcm_i16_peak, raw_to_canonical_i16, raw_to_stereo_f32,
    resample_stereo_f32, DelayLine, PcmFormat,
};
pub use wasapi::{
    enumerate_inventory, set_endpoint_state, set_session_state, spawn_capture_stream,
    spawn_render_stream, AudioChunk, CaptureHandle, CaptureMode, RenderHandle, RenderLiveParams,
};
