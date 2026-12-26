//! Pure-Rust real-time PCM conversion, resampling, gain, peak metering, and acoustic delay line.

use std::collections::VecDeque;

use linkdesk_proto::{AUDIO_CANONICAL_CHANNELS, AUDIO_CANONICAL_SAMPLE_RATE};

/// Audio stream sample layout extracted from a WASAPI `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE`.
#[derive(Debug, Clone, Copy)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub is_float: bool,
}

/// Convert raw WASAPI bytes (f32, i16, i24, or i32) into interleaved f32 stereo frames `[-1.0, 1.0]`.
pub fn raw_to_stereo_f32(raw: &[u8], fmt: PcmFormat) -> Vec<f32> {
    let ch = fmt.channels.max(1) as usize;
    let bps = (fmt.bits_per_sample / 8).max(1) as usize;
    let frame_bytes = ch * bps;
    if frame_bytes == 0 || raw.len() < frame_bytes {
        return Vec::new();
    }
    let frames = raw.len() / frame_bytes;
    let mut out = Vec::with_capacity(frames * 2);

    for f in 0..frames {
        let base = f * frame_bytes;
        let read_sample = |c: usize| -> f32 {
            let off = base + c * bps;
            if fmt.is_float && bps == 4 {
                f32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
                    .clamp(-1.0, 1.0)
            } else if !fmt.is_float && bps == 2 {
                let v = i16::from_le_bytes([raw[off], raw[off + 1]]);
                (v as f32) / 32768.0
            } else if !fmt.is_float && bps == 3 {
                let b0 = raw[off] as i32;
                let b1 = (raw[off + 1] as i32) << 8;
                let b2 = (raw[off + 2] as i8 as i32) << 16;
                let v = b0 | b1 | b2;
                (v as f32) / 8_388_608.0
            } else if !fmt.is_float && bps == 4 {
                let v = i32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                (v as f32) / 2_147_483_648.0
            } else {
                0.0
            }
        };

        if ch == 1 {
            let s = read_sample(0);
            out.push(s);
            out.push(s);
        } else {
            out.push(read_sample(0));
            out.push(read_sample(1));
        }
    }
    out
}

/// Linearly resample interleaved stereo f32 frames from `src_rate` to `dst_rate`.
pub fn resample_stereo_f32(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    let src_frames = input.len() / 2;
    if src_frames == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 {
        return input[..src_frames * 2].to_vec();
    }
    let ratio = (src_rate as f64) / (dst_rate as f64);
    let dst_frames = (((src_frames as f64) / ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(dst_frames * 2);

    for i in 0..dst_frames {
        let pos = (i as f64) * ratio;
        let idx = (pos.floor() as usize).min(src_frames - 1);
        let next = (idx + 1).min(src_frames - 1);
        let frac = (pos - (idx as f64)) as f32;

        let l0 = input[idx * 2];
        let r0 = input[idx * 2 + 1];
        let l1 = input[next * 2];
        let r1 = input[next * 2 + 1];

        out.push(l0 + (l1 - l0) * frac);
        out.push(r0 + (r1 - r0) * frac);
    }
    out
}

/// Convert raw WASAPI capture bytes directly into canonical 48 kHz stereo `i16` samples.
pub fn raw_to_canonical_i16(raw: &[u8], fmt: PcmFormat) -> Vec<i16> {
    let stereo = raw_to_stereo_f32(raw, fmt);
    let resampled = resample_stereo_f32(&stereo, fmt.sample_rate, AUDIO_CANONICAL_SAMPLE_RATE);
    resampled
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
        .collect()
}

/// Convert canonical 48 kHz stereo `i16` samples (with gain & mute) into target WASAPI render bytes.
pub fn canonical_i16_to_raw(
    pcm: &[i16],
    dst_fmt: PcmFormat,
    gain: f32,
    muted: bool,
) -> (Vec<u8>, f32) {
    let src_frames = pcm.len() / 2;
    if src_frames == 0 {
        return (Vec::new(), 0.0);
    }
    let eff_gain = if muted { 0.0 } else { gain.clamp(0.0, 2.0) };
    let mut stereo_f32 = Vec::with_capacity(src_frames * 2);
    let mut peak = 0.0f32;

    for &s in &pcm[..src_frames * 2] {
        let v = if muted {
            0.0
        } else {
            ((s as f32) / 32768.0 * eff_gain).clamp(-1.0, 1.0)
        };
        peak = peak.max(v.abs());
        stereo_f32.push(v);
    }

    let resampled = resample_stereo_f32(
        &stereo_f32,
        AUDIO_CANONICAL_SAMPLE_RATE,
        dst_fmt.sample_rate,
    );
    let out_frames = resampled.len() / 2;
    let dst_ch = dst_fmt.channels.max(1) as usize;
    let dst_bps = (dst_fmt.bits_per_sample / 8).max(1) as usize;
    let mut bytes = Vec::with_capacity(out_frames * dst_ch * dst_bps);

    for f in 0..out_frames {
        let l = resampled[f * 2];
        let r = resampled[f * 2 + 1];
        for c in 0..dst_ch {
            let sample = if dst_ch == 1 {
                (l + r) * 0.5
            } else if c == 0 {
                l
            } else if c == 1 {
                r
            } else {
                0.0
            };
            if dst_fmt.is_float && dst_bps == 4 {
                bytes.extend_from_slice(&sample.to_le_bytes());
            } else if !dst_fmt.is_float && dst_bps == 2 {
                let v = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                bytes.extend_from_slice(&v.to_le_bytes());
            } else if !dst_fmt.is_float && dst_bps == 4 {
                let v = (sample.clamp(-1.0, 1.0) * 2_147_483_647.0).round() as i32;
                bytes.extend_from_slice(&v.to_le_bytes());
            } else if !dst_fmt.is_float && dst_bps == 3 {
                let v = (sample.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                let le = v.to_le_bytes();
                bytes.extend_from_slice(&le[..3]);
            } else {
                bytes.resize(bytes.len() + dst_bps, 0);
            }
        }
    }

    (bytes, peak)
}

/// Compute normalized peak level `[0.0, 1.0]` for canonical i16 PCM samples.
pub fn pcm_i16_peak(pcm: &[i16]) -> f32 {
    let mut max_abs = 0i32;
    for &s in pcm {
        max_abs = max_abs.max((s as i32).abs());
    }
    ((max_abs as f32) / 32768.0).clamp(0.0, 1.0)
}

/// Acoustic delay buffer (0..=250 ms) for synchronizing multiple speakers/headphones.
pub struct DelayLine {
    queue: VecDeque<i16>,
    delay_samples: usize,
}

impl DelayLine {
    pub fn new(delay_ms: u16) -> Self {
        let mut line = Self {
            queue: VecDeque::new(),
            delay_samples: 0,
        };
        line.set_delay_ms(delay_ms);
        line
    }

    pub fn set_delay_ms(&mut self, delay_ms: u16) {
        let clamped = delay_ms.min(250) as usize;
        let target = (AUDIO_CANONICAL_SAMPLE_RATE as usize * clamped / 1000)
            * (AUDIO_CANONICAL_CHANNELS as usize);
        if target != self.delay_samples {
            self.delay_samples = target;
            self.queue.clear();
        }
    }

    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        if self.delay_samples == 0 {
            return input.to_vec();
        }
        if self.queue.is_empty() {
            self.queue.resize(self.delay_samples, 0);
        }
        self.queue.extend(input.iter().copied());
        let mut out = Vec::with_capacity(input.len());
        for _ in 0..input.len() {
            out.push(self.queue.pop_front().unwrap_or(0));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_44100_mono_to_48000_stereo_canonical() {
        // 441 frames at 44.1kHz (10ms) mono i16 -> ~480 stereo frames (960 samples) at 48kHz
        let mut raw = Vec::with_capacity(441 * 2);
        for _ in 0..441 {
            raw.extend_from_slice(&16384i16.to_le_bytes());
        }
        let fmt = PcmFormat {
            sample_rate: 44_100,
            channels: 1,
            bits_per_sample: 16,
            is_float: false,
        };
        let canonical = raw_to_canonical_i16(&raw, fmt);
        assert_eq!(canonical.len(), 480 * 2);
        assert!((canonical[0] - 16384).abs() <= 2);
        assert_eq!(canonical[0], canonical[1]);
    }

    #[test]
    fn canonical_to_float_render_applies_gain_and_mute() {
        let pcm = vec![16384i16, -16384i16, 16384i16, -16384i16];
        let fmt = PcmFormat {
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 32,
            is_float: true,
        };
        let (bytes, peak) = canonical_i16_to_raw(&pcm, fmt, 0.5, false);
        assert_eq!(bytes.len(), 16);
        assert!((peak - 0.25).abs() < 0.01);

        let (muted_bytes, muted_peak) = canonical_i16_to_raw(&pcm, fmt, 1.0, true);
        assert_eq!(muted_peak, 0.0);
        assert!(muted_bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn delay_line_shifts_samples_accurately() {
        let mut dl = DelayLine::new(10); // 480 stereo frames = 960 samples
        let input = vec![1000i16; 960];
        let first = dl.process(&input);
        assert!(first.iter().all(|&s| s == 0));
        let second = dl.process(&vec![2000i16; 960]);
        assert!(second.iter().all(|&s| s == 1000));
    }
}
