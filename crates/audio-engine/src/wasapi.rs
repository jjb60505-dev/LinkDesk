//! Windows Core Audio / WASAPI engine for enumerating playback & microphone devices,
//! active per-app audio sessions, loopback / microphone / per-process capture, and
//! low-latency multi-endpoint rendering.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::Result;
use linkdesk_proto::{
    AudioAppSessionInfo, AudioEndpointInfo, AudioFlow, AudioFormFactor, AudioInventorySnapshot,
    AUDIO_CANONICAL_CHANNELS, AUDIO_CANONICAL_SAMPLE_RATE,
};
use tokio::sync::mpsc;

/// A canonical 48 kHz stereo signed 16-bit PCM chunk flowing through LinkDesk's audio router.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub seq: u32,
    pub pcm_i16: Vec<i16>,
    pub peak: f32,
}

/// Live mutable playback parameters updated in real time without restarting the WASAPI render stream.
pub struct RenderLiveParams {
    gain_bits: AtomicU32,
    muted: AtomicBool,
    delay_ms: AtomicU32,
    live_peak_bits: AtomicU32,
    active: AtomicBool,
}

impl RenderLiveParams {
    pub fn new(gain: f32, muted: bool, delay_ms: u16) -> Arc<Self> {
        Arc::new(Self {
            gain_bits: AtomicU32::new(gain.clamp(0.0, 2.0).to_bits()),
            muted: AtomicBool::new(muted),
            delay_ms: AtomicU32::new(delay_ms.min(250) as u32),
            live_peak_bits: AtomicU32::new(0.0f32.to_bits()),
            active: AtomicBool::new(true),
        })
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain_bits
            .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_delay_ms(&self, delay_ms: u16) {
        self.delay_ms
            .store(delay_ms.min(250) as u32, Ordering::Relaxed);
    }

    pub fn delay_ms(&self) -> u16 {
        self.delay_ms.load(Ordering::Relaxed) as u16
    }

    pub fn set_live_peak(&self, peak: f32) {
        self.live_peak_bits
            .store(peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn live_peak(&self) -> f32 {
        f32::from_bits(self.live_peak_bits.load(Ordering::Relaxed))
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

/// Capture source specification for a local WASAPI capture worker.
#[derive(Debug, Clone)]
pub enum CaptureMode {
    /// Whole-device playback loopback (`None` = system default render device).
    RenderLoopback {
        device_id: Option<String>,
        mute_source_endpoint: bool,
    },
    /// Microphone / line-in capture (`None` = system default capture device).
    Microphone { device_id: Option<String> },
    /// Windows 10 2004+/22H2 & Windows 11 native per-application process-tree loopback.
    ProcessLoopback { pid: u32, exclude_tree: bool },
}

pub struct CaptureHandle {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl CaptureHandle {
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

pub struct RenderHandle {
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl RenderHandle {
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for RenderHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::dsp::{
        canonical_i16_to_raw, pcm_i16_peak, raw_to_canonical_i16, DelayLine, PcmFormat,
    };
    use anyhow::{anyhow, Context};
    use chrono::Utc;
    use std::collections::HashSet;
    use std::mem::size_of;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};
    use tracing::{info, warn};
    use windows::core::{IUnknown, Interface, GUID, HRESULT, PCWSTR, PROPVARIANT, PWSTR};
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Foundation::{CloseHandle, S_OK};
    use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
    use windows::Win32::Media::Audio::{
        eCapture, eCommunications, eConsole, eRender, ActivateAudioInterfaceAsync,
        IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
        IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
        IAudioRenderClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
        IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        AudioSessionStateActive, DEVICE_STATE_ACTIVE, EDataFlow,
        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    };
    use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IAgileObject,
        IAgileObject_Impl, BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Variant::VT_BLOB;
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

    const WAVE_FORMAT_PCM_TAG: u16 = 1;
    const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID: GUID =
        GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    // PKEY_AudioEndpoint_FormFactor {1da5d803-d492-4edd-8c23-e0c0ffee7f0e}, pid 0
    const PKEY_AUDIO_ENDPOINT_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
        pid: 0,
    };

    struct ComGuard(bool);

    impl ComGuard {
        fn init_mta() -> Self {
            unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                Self(hr.is_ok())
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct EndpointMuteGuard {
        vol: Option<IAudioEndpointVolume>,
        prev_muted: bool,
    }

    impl EndpointMuteGuard {
        fn new(device: &IMMDevice, enable: bool) -> Self {
            if !enable {
                return Self {
                    vol: None,
                    prev_muted: false,
                };
            }
            unsafe {
                if let Ok(vol) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                    let prev_muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    if !prev_muted {
                        let _ = vol.SetMute(true, std::ptr::null());
                    }
                    return Self {
                        vol: Some(vol),
                        prev_muted,
                    };
                }
            }
            Self {
                vol: None,
                prev_muted: false,
            }
        }
    }

    impl Drop for EndpointMuteGuard {
        fn drop(&mut self) {
            if let Some(vol) = &self.vol {
                unsafe {
                    let _ = vol.SetMute(self.prev_muted, std::ptr::null());
                }
            }
        }
    }

    unsafe fn pwstr_to_string_and_free(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }

    unsafe fn endpoint_id(device: &IMMDevice) -> String {
        device
            .GetId()
            .map(|p| pwstr_to_string_and_free(p))
            .unwrap_or_default()
    }

    unsafe fn endpoint_friendly_name(device: &IMMDevice) -> String {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else {
            return "Audio Device".into();
        };
        let Ok(val) = store.GetValue(&PKEY_Device_FriendlyName) else {
            return "Audio Device".into();
        };
        let s = val.to_string();
        if s.trim().is_empty() {
            "Audio Device".into()
        } else {
            s
        }
    }

    unsafe fn endpoint_form_factor(device: &IMMDevice, name: &str, flow: AudioFlow) -> (AudioFormFactor, bool, bool) {
        let lower = name.to_lowercase();
        let is_virtual = lower.contains("cable input")
            || lower.contains("cable output")
            || lower.contains("vb-audio")
            || lower.contains("voicemeeter")
            || lower.contains("virtual audio")
            || lower.contains("virtual cable")
            || lower.contains("sonar");

        let raw_ff: u32 = device
            .OpenPropertyStore(STGM_READ)
            .ok()
            .and_then(|store| store.GetValue(&PKEY_AUDIO_ENDPOINT_FORM_FACTOR).ok())
            .and_then(|v| u32::try_from(&v).ok())
            .unwrap_or(10);

        let is_hdmi = raw_ff == 9
            || lower.contains("hdmi")
            || lower.contains("display audio")
            || lower.contains("nvidia high definition");

        let ff = if is_virtual {
            AudioFormFactor::VirtualCable
        } else if is_hdmi {
            AudioFormFactor::HdmiDisplay
        } else {
            match raw_ff {
                1 => AudioFormFactor::Speakers,
                2 => AudioFormFactor::LineLevel,
                3 => AudioFormFactor::Headphones,
                4 => AudioFormFactor::Microphone,
                5 => AudioFormFactor::Headset,
                _ => {
                    if flow == AudioFlow::Capture {
                        AudioFormFactor::Microphone
                    } else if lower.contains("headphone") || lower.contains("耳机") {
                        AudioFormFactor::Headphones
                    } else if lower.contains("headset") || lower.contains("耳麦") {
                        AudioFormFactor::Headset
                    } else if lower.contains("speaker") || lower.contains("扬声器") {
                        AudioFormFactor::Speakers
                    } else {
                        AudioFormFactor::Unknown
                    }
                }
            }
        };

        (ff, is_virtual, is_hdmi)
    }

    unsafe fn query_process_name(pid: u32) -> String {
        if pid == 0 {
            return "System".into();
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return format!("PID-{pid}");
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return format!("PID-{pid}");
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&full)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(full)
    }

    unsafe fn parse_wave_format(ptr: *const WAVEFORMATEX) -> Result<PcmFormat> {
        if ptr.is_null() {
            return Err(anyhow!("null WAVEFORMATEX"));
        }
        let wf = &*ptr;
        let sample_rate = wf.nSamplesPerSec;
        let channels = wf.nChannels;
        let bits_per_sample = wf.wBitsPerSample;
        let is_float = if wf.wFormatTag == WAVE_FORMAT_IEEE_FLOAT as u16 {
            true
        } else if wf.wFormatTag == WAVE_FORMAT_PCM_TAG {
            false
        } else if wf.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG {
            let ext = &*(ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT_GUID
        } else {
            false
        };
        Ok(PcmFormat {
            sample_rate,
            channels,
            bits_per_sample,
            is_float,
        })
    }

    fn collect_endpoints(
        enumerator: &IMMDeviceEnumerator,
        flow: AudioFlow,
    ) -> Vec<(AudioEndpointInfo, IMMDevice)> {
        unsafe {
            let data_flow = match flow {
                AudioFlow::Render => eRender,
                AudioFlow::Capture => eCapture,
            };
            let default_console_id = enumerator
                .GetDefaultAudioEndpoint(data_flow, eConsole)
                .ok()
                .map(|d| endpoint_id(&d))
                .unwrap_or_default();
            let default_comm_id = enumerator
                .GetDefaultAudioEndpoint(data_flow, eCommunications)
                .ok()
                .map(|d| endpoint_id(&d))
                .unwrap_or_default();

            let Ok(col) = enumerator.EnumAudioEndpoints(data_flow, DEVICE_STATE_ACTIVE) else {
                return Vec::new();
            };
            let count = col.GetCount().unwrap_or(0);
            let mut out = Vec::with_capacity(count as usize);

            for idx in 0..count {
                let Ok(dev) = col.Item(idx) else {
                    continue;
                };
                let id = endpoint_id(&dev);
                if id.is_empty() {
                    continue;
                }
                let name = endpoint_friendly_name(&dev);
                let (form_factor, is_virtual_cable, is_hdmi_display) =
                    endpoint_form_factor(&dev, &name, flow);
                let (volume, muted) = dev
                    .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    .ok()
                    .map(|v| {
                        let vol = v.GetMasterVolumeLevelScalar().unwrap_or(1.0).clamp(0.0, 1.0);
                        let m = v.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                        (vol, m)
                    })
                    .unwrap_or((1.0, false));
                let peak_level = dev
                    .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
                    .ok()
                    .and_then(|m| m.GetPeakValue().ok())
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);

                out.push((
                    AudioEndpointInfo {
                        is_default: id == default_console_id,
                        is_default_comm: id == default_comm_id,
                        id,
                        name,
                        flow,
                        form_factor,
                        volume,
                        muted,
                        peak_level,
                        is_virtual_cable,
                        is_hdmi_display,
                    },
                    dev,
                ));
            }
            out.sort_by(|a, b| {
                b.0.is_default
                    .cmp(&a.0.is_default)
                    .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
            });
            out
        }
    }

    pub fn enumerate_inventory(hostname: &str) -> Result<AudioInventorySnapshot> {
        let _com = ComGuard::init_mta();
        let self_pid = std::process::id();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .context("create MMDeviceEnumerator")?;

            let render_pairs = collect_endpoints(&enumerator, AudioFlow::Render);
            let capture_pairs = collect_endpoints(&enumerator, AudioFlow::Capture);

            let mut app_sessions = Vec::new();
            let mut seen_pid_endpoint: HashSet<(u32, String)> = HashSet::new();

            for (ep_info, dev) in &render_pairs {
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(session_enum) = mgr.GetSessionEnumerator() else {
                    continue;
                };
                let count = session_enum.GetCount().unwrap_or(0);
                for idx in 0..count {
                    let Ok(ctrl) = session_enum.GetSession(idx) else {
                        continue;
                    };
                    let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                        continue;
                    };
                    if ctrl2.IsSystemSoundsSession() == S_OK {
                        continue;
                    }
                    let pid = ctrl2.GetProcessId().unwrap_or(0);
                    if pid == 0 || pid == self_pid {
                        continue;
                    }
                    if !seen_pid_endpoint.insert((pid, ep_info.id.clone())) {
                        continue;
                    }
                    let state = ctrl.GetState().ok();
                    let active = state == Some(AudioSessionStateActive);
                    let process_name = query_process_name(pid);
                    let raw_display = ctrl
                        .GetDisplayName()
                        .map(|p| pwstr_to_string_and_free(p))
                        .unwrap_or_default();
                    let display_name = if raw_display.trim().is_empty()
                        || raw_display.starts_with('@')
                    {
                        process_name
                            .strip_suffix(".exe")
                            .or_else(|| process_name.strip_suffix(".EXE"))
                            .unwrap_or(&process_name)
                            .to_string()
                    } else {
                        raw_display
                    };
                    let (volume, muted) = ctrl
                        .cast::<ISimpleAudioVolume>()
                        .ok()
                        .map(|v| {
                            let vol = v.GetMasterVolume().unwrap_or(1.0).clamp(0.0, 1.0);
                            let m = v.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                            (vol, m)
                        })
                        .unwrap_or((1.0, false));
                    let peak_level = ctrl
                        .cast::<IAudioMeterInformation>()
                        .ok()
                        .and_then(|m| m.GetPeakValue().ok())
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0);

                    app_sessions.push(AudioAppSessionInfo {
                        pid,
                        process_name,
                        display_name,
                        endpoint_id: ep_info.id.clone(),
                        endpoint_name: ep_info.name.clone(),
                        active,
                        volume,
                        muted,
                        peak_level,
                    });
                }
            }

            app_sessions.sort_by(|a, b| {
                b.active
                    .cmp(&a.active)
                    .then_with(|| {
                        b.peak_level
                            .partial_cmp(&a.peak_level)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| {
                        a.display_name
                            .to_lowercase()
                            .cmp(&b.display_name.to_lowercase())
                    })
            });

            Ok(AudioInventorySnapshot {
                hostname: hostname.to_string(),
                captured_at: Utc::now(),
                process_loopback_supported: true,
                render_devices: render_pairs.into_iter().map(|(e, _)| e).collect(),
                capture_devices: capture_pairs.into_iter().map(|(e, _)| e).collect(),
                app_sessions,
            })
        }
    }

    unsafe fn get_device_by_id_or_default(
        enumerator: &IMMDeviceEnumerator,
        flow: EDataFlow,
        device_id: Option<&str>,
    ) -> Result<IMMDevice> {
        if let Some(id) = device_id.filter(|s| !s.trim().is_empty()) {
            let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
            return enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .with_context(|| format!("open audio endpoint {id}"));
        }
        enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .context("open default audio endpoint")
    }

    pub fn set_endpoint_state(
        device_id: &str,
        volume: Option<f32>,
        muted: Option<bool>,
    ) -> Result<()> {
        let _com = ComGuard::init_mta();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .context("create MMDeviceEnumerator")?;
            let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
            let device = enumerator
                .GetDevice(PCWSTR(wide.as_ptr()))
                .with_context(|| format!("audio device not found: {device_id}"))?;
            let ep_vol = device
                .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .context("activate IAudioEndpointVolume")?;
            if let Some(v) = volume {
                ep_vol
                    .SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null())
                    .context("SetMasterVolumeLevelScalar")?;
            }
            if let Some(m) = muted {
                ep_vol
                    .SetMute(m, std::ptr::null())
                    .context("SetMute")?;
            }
            Ok(())
        }
    }

    pub fn set_session_state(pid: u32, volume: Option<f32>, muted: Option<bool>) -> Result<()> {
        let _com = ComGuard::init_mta();
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    .context("create MMDeviceEnumerator")?;
            let col = enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                .context("EnumAudioEndpoints")?;
            let count = col.GetCount().unwrap_or(0);
            let mut matched = 0usize;

            for idx in 0..count {
                let Ok(dev) = col.Item(idx) else {
                    continue;
                };
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(se) = mgr.GetSessionEnumerator() else {
                    continue;
                };
                let sc = se.GetCount().unwrap_or(0);
                for sidx in 0..sc {
                    let Ok(ctrl) = se.GetSession(sidx) else {
                        continue;
                    };
                    let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
                        continue;
                    };
                    if ctrl2.GetProcessId().unwrap_or(0) != pid {
                        continue;
                    }
                    if let Ok(sv) = ctrl.cast::<ISimpleAudioVolume>() {
                        if let Some(v) = volume {
                            let _ = sv.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
                        }
                        if let Some(m) = muted {
                            let _ = sv.SetMute(m, std::ptr::null());
                        }
                        matched += 1;
                    }
                }
            }
            if matched == 0 {
                return Err(anyhow!("未找到 PID {pid} 对应的活动音频会话"));
            }
            Ok(())
        }
    }

    // ---- Process Loopback Async Activation Handler ----
    // MTA COM IAudioClient pointers are thread-safe across MTA worker threads.
    struct SendAudioClient(IAudioClient);
    unsafe impl Send for SendAudioClient {}

    struct ActivationSignal {
        state: Mutex<Option<Result<SendAudioClient>>>,
        cvar: Condvar,
    }

    #[windows_core::implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
    struct ProcessLoopbackHandler {
        signal: Arc<ActivationSignal>,
    }

    impl IAgileObject_Impl for ProcessLoopbackHandler_Impl {}

    impl IActivateAudioInterfaceCompletionHandler_Impl for ProcessLoopbackHandler_Impl {
        fn ActivateCompleted(
            &self,
            activateoperation: Option<&IActivateAudioInterfaceAsyncOperation>,
        ) -> windows::core::Result<()> {
            let outcome = (|| -> Result<SendAudioClient> {
                let op = activateoperation.ok_or_else(|| anyhow!("missing activation op"))?;
                let mut hr = HRESULT(0);
                let mut punk: Option<IUnknown> = None;
                unsafe {
                    op.GetActivateResult(&mut hr, &mut punk)
                        .context("GetActivateResult")?;
                }
                if hr.is_err() {
                    return Err(anyhow!(
                        "Process loopback activation failed: 0x{:08X}",
                        hr.0 as u32
                    ));
                }
                let unknown = punk.ok_or_else(|| anyhow!("empty IUnknown from ActivateResult"))?;
                let client = unknown
                    .cast::<IAudioClient>()
                    .context("cast Process Loopback to IAudioClient")?;
                Ok(SendAudioClient(client))
            })();

            let mut guard = self.signal.state.lock().unwrap();
            *guard = Some(outcome);
            self.signal.cvar.notify_all();
            Ok(())
        }
    }

    unsafe fn activate_process_loopback_client(pid: u32, exclude_tree: bool) -> Result<IAudioClient> {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: if exclude_tree {
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                    } else {
                        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                    },
                },
            },
        };

        #[repr(C)]
        struct RawBlobPropVariant {
            vt: u16,
            w_reserved1: u16,
            w_reserved2: u16,
            w_reserved3: u16,
            blob: BLOB,
        }

        let raw_prop = RawBlobPropVariant {
            vt: VT_BLOB.0,
            w_reserved1: 0,
            w_reserved2: 0,
            w_reserved3: 0,
            blob: BLOB {
                cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS) as *mut u8,
            },
        };

        let signal = Arc::new(ActivationSignal {
            state: Mutex::new(None),
            cvar: Condvar::new(),
        });
        let handler: IActivateAudioInterfaceCompletionHandler = ProcessLoopbackHandler {
            signal: signal.clone(),
        }
        .into();

        let _op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw_prop as *const RawBlobPropVariant as *const PROPVARIANT),
            &handler,
        )
        .context("ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)")?;

        let mut guard = signal.state.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while guard.is_none() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(anyhow!("应用音频捕获初始化超时 (PID {pid})"));
            }
            let (g, _) = signal.cvar.wait_timeout(guard, rem).unwrap();
            guard = g;
        }
        guard
            .take()
            .unwrap_or_else(|| Err(anyhow!("process loopback returned empty state")))
            .map(|c| c.0)
    }

    pub fn spawn_capture_stream(
        mode: CaptureMode,
        tx: mpsc::Sender<AudioChunk>,
        shutdown: Arc<AtomicBool>,
    ) -> Result<CaptureHandle> {
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<String>>();
        let shutdown_worker = shutdown.clone();

        let join = std::thread::Builder::new()
            .name("linkdesk-audio-capture".into())
            .spawn(move || {
                let _com = ComGuard::init_mta();
                let setup = unsafe { setup_capture_client(&mode) };
                let (device_name, client, capture_client, pcm_fmt, _mute_guard) = match setup {
                    Ok(v) => {
                        let _ = init_tx.send(Ok(v.0.clone()));
                        v
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                info!(%device_name, rate = pcm_fmt.sample_rate, ch = pcm_fmt.channels, "WASAPI audio capture started");
                unsafe {
                    let _ = client.Start();
                }

                let frame_bytes = (pcm_fmt.channels.max(1) as usize)
                    * ((pcm_fmt.bits_per_sample / 8).max(1) as usize);
                let mut seq: u32 = 0;

                while !shutdown_worker.load(Ordering::Relaxed) {
                    let mut read_any = false;
                    loop {
                        if shutdown_worker.load(Ordering::Relaxed) {
                            break;
                        }
                        let packet_frames = unsafe {
                            capture_client.GetNextPacketSize().unwrap_or(0)
                        };
                        if packet_frames == 0 {
                            break;
                        }
                        read_any = true;
                        let mut data_ptr: *mut u8 = std::ptr::null_mut();
                        let mut num_frames: u32 = 0;
                        let mut flags: u32 = 0;

                        let got = unsafe {
                            capture_client.GetBuffer(
                                &mut data_ptr,
                                &mut num_frames,
                                &mut flags,
                                None,
                                None,
                            )
                        };
                        if got.is_err() {
                            break;
                        }

                        let canonical = if num_frames > 0 {
                            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                            if is_silent || data_ptr.is_null() {
                                let out_frames = ((num_frames as u64)
                                    * (AUDIO_CANONICAL_SAMPLE_RATE as u64)
                                    / (pcm_fmt.sample_rate.max(1) as u64))
                                    .max(1) as usize;
                                vec![0i16; out_frames * (AUDIO_CANONICAL_CHANNELS as usize)]
                            } else {
                                let byte_len = (num_frames as usize) * frame_bytes;
                                let raw = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                                raw_to_canonical_i16(raw, pcm_fmt)
                            }
                        } else {
                            Vec::new()
                        };

                        unsafe {
                            let _ = capture_client.ReleaseBuffer(num_frames);
                        }

                        if !canonical.is_empty() {
                            let peak = pcm_i16_peak(&canonical);
                            seq = seq.wrapping_add(1);
                            let chunk = AudioChunk {
                                seq,
                                pcm_i16: canonical,
                                peak,
                            };
                            match tx.try_send(chunk) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    // Drop oldest/newest smoothly instead of blocking real-time WASAPI thread
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    shutdown_worker.store(true, Ordering::Relaxed);
                                    break;
                                }
                            }
                        }
                    }

                    if !read_any {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }

                unsafe {
                    let _ = client.Stop();
                }
                info!(%device_name, "WASAPI audio capture stopped");
            })
            .context("spawn audio capture thread")?;

        let device_name = init_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("audio capture worker failed to initialize in time"))??;

        Ok(CaptureHandle {
            device_name,
            sample_rate: AUDIO_CANONICAL_SAMPLE_RATE,
            channels: AUDIO_CANONICAL_CHANNELS,
            shutdown,
            join: Some(join),
        })
    }

    unsafe fn setup_capture_client(
        mode: &CaptureMode,
    ) -> Result<(
        String,
        IAudioClient,
        IAudioCaptureClient,
        PcmFormat,
        EndpointMuteGuard,
    )> {
        match mode {
            CaptureMode::RenderLoopback {
                device_id,
                mute_source_endpoint,
            } => {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .context("create MMDeviceEnumerator")?;
                let dev =
                    get_device_by_id_or_default(&enumerator, eRender, device_id.as_deref())?;
                let name = endpoint_friendly_name(&dev);
                let mute_guard = EndpointMuteGuard::new(&dev, *mute_source_endpoint);
                let client: IAudioClient = dev
                    .Activate(CLSCTX_ALL, None)
                    .context("activate render loopback IAudioClient")?;
                let wf_ptr = client.GetMixFormat().context("GetMixFormat")?;
                let pcm_fmt = parse_wave_format(wf_ptr)?;
                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    250_000, // 25ms
                    0,
                    wf_ptr,
                    None,
                );
                CoTaskMemFree(Some(wf_ptr as *const _));
                init_res.context("Initialize loopback IAudioClient")?;
                let capture: IAudioCaptureClient =
                    client.GetService().context("GetService IAudioCaptureClient")?;
                Ok((name, client, capture, pcm_fmt, mute_guard))
            }
            CaptureMode::Microphone { device_id } => {
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .context("create MMDeviceEnumerator")?;
                let dev =
                    get_device_by_id_or_default(&enumerator, eCapture, device_id.as_deref())?;
                let name = endpoint_friendly_name(&dev);
                let client: IAudioClient = dev
                    .Activate(CLSCTX_ALL, None)
                    .context("activate microphone IAudioClient")?;
                let wf_ptr = client.GetMixFormat().context("GetMixFormat")?;
                let pcm_fmt = parse_wave_format(wf_ptr)?;
                let init_res = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    0,
                    250_000, // 25ms
                    0,
                    wf_ptr,
                    None,
                );
                CoTaskMemFree(Some(wf_ptr as *const _));
                init_res.context("Initialize microphone IAudioClient")?;
                let capture: IAudioCaptureClient =
                    client.GetService().context("GetService IAudioCaptureClient")?;
                Ok((
                    name,
                    client,
                    capture,
                    pcm_fmt,
                    EndpointMuteGuard {
                        vol: None,
                        prev_muted: false,
                    },
                ))
            }
            CaptureMode::ProcessLoopback { pid, exclude_tree } => {
                let proc_name = query_process_name(*pid);
                let label = if *exclude_tree {
                    format!("除 {proc_name} 外系统音频")
                } else {
                    format!("{proc_name} (PID {pid})")
                };
                let client = activate_process_loopback_client(*pid, *exclude_tree)?;
                let desired = WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_PCM_TAG,
                    nChannels: AUDIO_CANONICAL_CHANNELS,
                    nSamplesPerSec: AUDIO_CANONICAL_SAMPLE_RATE,
                    nAvgBytesPerSec: AUDIO_CANONICAL_SAMPLE_RATE
                        * (AUDIO_CANONICAL_CHANNELS as u32)
                        * 2,
                    nBlockAlign: AUDIO_CANONICAL_CHANNELS * 2,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                client
                    .Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_LOOPBACK
                            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                        250_000,
                        0,
                        &desired,
                        None,
                    )
                    .context("Initialize process loopback IAudioClient")?;
                let capture: IAudioCaptureClient =
                    client.GetService().context("GetService IAudioCaptureClient")?;
                let pcm_fmt = PcmFormat {
                    sample_rate: AUDIO_CANONICAL_SAMPLE_RATE,
                    channels: AUDIO_CANONICAL_CHANNELS,
                    bits_per_sample: 16,
                    is_float: false,
                };
                Ok((
                    label,
                    client,
                    capture,
                    pcm_fmt,
                    EndpointMuteGuard {
                        vol: None,
                        prev_muted: false,
                    },
                ))
            }
        }
    }

    pub fn spawn_render_stream(
        device_id: Option<String>,
        params: Arc<RenderLiveParams>,
        mut rx: mpsc::Receiver<AudioChunk>,
        shutdown: Arc<AtomicBool>,
    ) -> Result<RenderHandle> {
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(String, u32, u16)>>();
        let shutdown_worker = shutdown.clone();

        let join = std::thread::Builder::new()
            .name("linkdesk-audio-render".into())
            .spawn(move || {
                let _com = ComGuard::init_mta();
                let setup = unsafe {
                    (|| -> Result<(String, IAudioClient, IAudioRenderClient, PcmFormat, u32)> {
                        let enumerator: IMMDeviceEnumerator =
                            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                                .context("create MMDeviceEnumerator")?;
                        let dev = get_device_by_id_or_default(
                            &enumerator,
                            eRender,
                            device_id.as_deref(),
                        )?;
                        let name = endpoint_friendly_name(&dev);
                        let client: IAudioClient = dev
                            .Activate(CLSCTX_ALL, None)
                            .context("activate render IAudioClient")?;
                        let wf_ptr = client.GetMixFormat().context("GetMixFormat")?;
                        let pcm_fmt = parse_wave_format(wf_ptr)?;
                        let init_res = client.Initialize(
                            AUDCLNT_SHAREMODE_SHARED,
                            0,
                            450_000, // 45ms shared buffer for jitter immunity
                            0,
                            wf_ptr,
                            None,
                        );
                        CoTaskMemFree(Some(wf_ptr as *const _));
                        init_res.context("Initialize render IAudioClient")?;
                        let buf_frames = client.GetBufferSize().context("GetBufferSize")?;
                        let render: IAudioRenderClient =
                            client.GetService().context("GetService IAudioRenderClient")?;
                        Ok((name, client, render, pcm_fmt, buf_frames))
                    })()
                };

                let (device_name, client, render, dst_fmt, buf_frames) = match setup {
                    Ok(v) => {
                        let _ = init_tx.send(Ok((
                            v.0.clone(),
                            v.3.sample_rate,
                            v.3.channels,
                        )));
                        v
                    }
                    Err(err) => {
                        params.set_active(false);
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                info!(
                    %device_name,
                    rate = dst_fmt.sample_rate,
                    ch = dst_fmt.channels,
                    buf_frames,
                    "WASAPI audio render started"
                );
                unsafe {
                    let _ = client.Start();
                }

                let dst_frame_bytes = (dst_fmt.channels.max(1) as usize)
                    * ((dst_fmt.bits_per_sample / 8).max(1) as usize);
                let mut delay_line = DelayLine::new(params.delay_ms());
                let mut pending_bytes: Vec<u8> = Vec::new();

                while !shutdown_worker.load(Ordering::Relaxed) {
                    let chunk = match rx.try_recv() {
                        Ok(c) => Some(c),
                        Err(mpsc::error::TryRecvError::Empty) => {
                            if pending_bytes.is_empty() {
                                params.set_live_peak(params.live_peak() * 0.75);
                                std::thread::sleep(Duration::from_millis(4));
                            }
                            None
                        }
                        Err(mpsc::error::TryRecvError::Disconnected) => break,
                    };

                    if let Some(chunk) = chunk {
                        delay_line.set_delay_ms(params.delay_ms());
                        let delayed = delay_line.process(&chunk.pcm_i16);
                        let (raw_bytes, peak) =
                            canonical_i16_to_raw(&delayed, dst_fmt, params.gain(), params.muted());
                        params.set_live_peak(peak);
                        pending_bytes.extend_from_slice(&raw_bytes);
                        // Prevent runaway latency buildup if sender bursts: cap pending queue at ~90ms
                        let max_pending =
                            ((dst_fmt.sample_rate as usize) * 90 / 1000) * dst_frame_bytes;
                        if pending_bytes.len() > max_pending {
                            let drop_frames = (pending_bytes.len() - max_pending) / dst_frame_bytes;
                            pending_bytes.drain(..drop_frames * dst_frame_bytes);
                        }
                    }

                    if !pending_bytes.is_empty() && dst_frame_bytes > 0 {
                        let padding = unsafe { client.GetCurrentPadding().unwrap_or(buf_frames) };
                        let avail_frames = buf_frames.saturating_sub(padding) as usize;
                        let ready_frames = pending_bytes.len() / dst_frame_bytes;
                        let to_write = avail_frames.min(ready_frames);
                        if to_write > 0 {
                            let write_bytes = to_write * dst_frame_bytes;
                            let res = unsafe { render.GetBuffer(to_write as u32) };
                            match res {
                                Ok(dst_ptr) => {
                                    unsafe {
                                        std::ptr::copy_nonoverlapping(
                                            pending_bytes.as_ptr(),
                                            dst_ptr,
                                            write_bytes,
                                        );
                                        let _ = render.ReleaseBuffer(to_write as u32, 0);
                                    }
                                    pending_bytes.drain(..write_bytes);
                                }
                                Err(err) => {
                                    warn!(%err, %device_name, "WASAPI render GetBuffer failed");
                                    break;
                                }
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(3));
                        }
                    }
                }

                unsafe {
                    let _ = client.Stop();
                }
                params.set_live_peak(0.0);
                params.set_active(false);
                info!(%device_name, "WASAPI audio render stopped");
            })
            .context("spawn audio render thread")?;

        let (device_name, sample_rate, channels) = init_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("audio render worker failed to initialize in time"))??;

        Ok(RenderHandle {
            device_name,
            sample_rate,
            channels,
            shutdown,
            join: Some(join),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use anyhow::anyhow;
    use chrono::Utc;

    pub fn enumerate_inventory(hostname: &str) -> Result<AudioInventorySnapshot> {
        Ok(AudioInventorySnapshot {
            hostname: hostname.to_string(),
            captured_at: Utc::now(),
            process_loopback_supported: false,
            render_devices: Vec::new(),
            capture_devices: Vec::new(),
            app_sessions: Vec::new(),
        })
    }

    pub fn set_endpoint_state(_: &str, _: Option<f32>, _: Option<bool>) -> Result<()> {
        Err(anyhow!("WASAPI audio engine requires Windows"))
    }

    pub fn set_session_state(_: u32, _: Option<f32>, _: Option<bool>) -> Result<()> {
        Err(anyhow!("WASAPI audio engine requires Windows"))
    }

    pub fn spawn_capture_stream(
        _: CaptureMode,
        _: mpsc::Sender<AudioChunk>,
        _: Arc<AtomicBool>,
    ) -> Result<CaptureHandle> {
        Err(anyhow!("WASAPI audio capture requires Windows"))
    }

    pub fn spawn_render_stream(
        _: Option<String>,
        _: Arc<RenderLiveParams>,
        _: mpsc::Receiver<AudioChunk>,
        _: Arc<AtomicBool>,
    ) -> Result<RenderHandle> {
        Err(anyhow!("WASAPI audio render requires Windows"))
    }
}

pub use imp::{
    enumerate_inventory, set_endpoint_state, set_session_state, spawn_capture_stream,
    spawn_render_stream,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_local_audio_inventory_succeeds() {
        let inv = enumerate_inventory("unit-test").expect("enumerate_inventory");
        assert_eq!(inv.hostname, "unit-test");
        // Verify all peak/volume values are normalized in [0.0, 1.0]
        for ep in inv.render_devices.iter().chain(inv.capture_devices.iter()) {
            assert!((0.0..=1.0).contains(&ep.volume));
            assert!((0.0..=1.0).contains(&ep.peak_level));
        }
    }
}
