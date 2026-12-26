//! Dual-PC Audio Matrix Hub: manages live local/remote audio capture sources (system playback,
//! per-application Process Loopback, and microphones), dynamic multi-device fan-out across both
//! PCs, live gain/mute/delay updates, and inbound stream visibility/kill controls.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use linkdesk_audio_engine::{
    pcm_i16_peak, spawn_capture_stream, spawn_render_stream, AudioChunk, CaptureHandle,
    CaptureMode, DelayLine, RenderHandle, RenderLiveParams,
};
use linkdesk_proto::{
    decode_audio_frame, encode_audio_frame, read_binary_frame, read_json_frame, write_binary_frame,
    write_json_frame, AudioSourceKind, DataStreamHeader, DataStreamResponse,
    AUDIO_CANONICAL_CHANNELS, AUDIO_CANONICAL_SAMPLE_RATE,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, RwLock};
use tracing::{info, warn};
use uuid::Uuid;

use crate::state::AppState;

fn default_true() -> bool {
    true
}

fn default_gain() -> f32 {
    1.0
}

/// Persisted audio sharing, privacy policy & auto-restore presets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioConfig {
    /// Allow paired trusted peers to view our audio devices/apps and stream audio with us.
    #[serde(default = "default_true")]
    pub allow_peer_audio: bool,
    /// Allow paired trusted peers to capture our microphone(s) when requested.
    #[serde(default = "default_true")]
    pub allow_peer_mic_capture: bool,
    /// Automatically restore saved whole-device / microphone routes on LinkDesk startup.
    #[serde(default = "default_true")]
    pub auto_restore_routes: bool,
    /// Saved persistent routes (system device & microphone routes; ephemeral PID routes excluded).
    #[serde(default)]
    pub saved_routes: Vec<AudioRouteSpec>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            allow_peer_audio: true,
            allow_peer_mic_capture: true,
            auto_restore_routes: true,
            saved_routes: Vec::new(),
        }
    }
}

/// One output destination in an audio route (local or remote playback device).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRouteTargetSpec {
    #[serde(default = "Uuid::new_v4")]
    pub target_id: Uuid,
    /// `"local"` or a trusted peer's UUID string.
    pub target_host: String,
    /// Windows Core Audio endpoint ID (`None` = target PC's default playback device).
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: String,
    #[serde(default = "default_gain")]
    pub gain: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub delay_ms: u16,
}

/// Complete specification for a live audio route (1 source -> N local/remote output devices).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRouteSpec {
    #[serde(default = "Uuid::new_v4")]
    pub id: Uuid,
    #[serde(default)]
    pub name: String,
    /// `"local"` or a trusted peer's UUID string.
    pub source_host: String,
    pub source_kind: AudioSourceKind,
    #[serde(default)]
    pub source_device_id: Option<String>,
    #[serde(default)]
    pub source_device_name: String,
    #[serde(default)]
    pub target_pid: Option<u32>,
    #[serde(default)]
    pub target_process_name: Option<String>,
    #[serde(default)]
    pub exclude_pid: bool,
    #[serde(default)]
    pub mute_source_endpoint: bool,
    #[serde(default)]
    pub targets: Vec<AudioRouteTargetSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTargetLiveStatus {
    pub target_id: Uuid,
    pub target_host: String,
    pub device_id: Option<String>,
    pub device_name: String,
    pub gain: f32,
    pub muted: bool,
    pub delay_ms: u16,
    pub peak_level: f32,
    pub connected: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRouteStatus {
    pub spec: AudioRouteSpec,
    pub active: bool,
    pub source_peak: f32,
    pub frames_streamed: u64,
    pub bytes_per_sec: u64,
    pub started_at: DateTime<Utc>,
    pub last_error: Option<String>,
    pub targets: Vec<AudioTargetLiveStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundAudioStreamView {
    pub stream_id: Uuid,
    pub peer_name: String,
    /// `"push_render"` (peer is playing into our speaker/headphone) or `"pull_capture"` (peer is capturing our audio/mic).
    pub direction: String,
    pub device_name: String,
    pub is_microphone: bool,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AudioHubSummary {
    pub active_route_count: usize,
    pub active_inbound_count: usize,
    pub mic_active: bool,
}

struct TargetSinkRuntime {
    spec: AudioRouteTargetSpec,
    tx: mpsc::Sender<AudioChunk>,
    params: Arc<RenderLiveParams>,
    shutdown: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    last_error: Arc<RwLock<Option<String>>>,
    resolved_name: Arc<RwLock<String>>,
    _local_render: Option<RenderHandle>,
}

struct RouteRuntime {
    spec: RwLock<AudioRouteSpec>,
    started_at: DateTime<Utc>,
    shutdown: Arc<AtomicBool>,
    source_peak_bits: Arc<AtomicU32>,
    frames_streamed: Arc<AtomicU64>,
    bytes_per_sec: Arc<AtomicU64>,
    last_error: Arc<RwLock<Option<String>>>,
    sinks: Arc<RwLock<HashMap<Uuid, TargetSinkRuntime>>>,
    _local_capture: std::sync::Mutex<Option<CaptureHandle>>,
}

struct InboundRuntime {
    view: InboundAudioStreamView,
    shutdown: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct AudioHub {
    routes: RwLock<HashMap<Uuid, Arc<RouteRuntime>>>,
    inbound: RwLock<HashMap<Uuid, InboundRuntime>>,
}

impl AudioHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn summary(&self) -> AudioHubSummary {
        let routes = self.routes.read().await;
        let inbound = self.inbound.read().await;
        let mut mic_active = inbound.values().any(|i| i.view.is_microphone);
        if !mic_active {
            for r in routes.values() {
                if r.spec.read().await.source_kind == AudioSourceKind::Microphone {
                    mic_active = true;
                    break;
                }
            }
        }
        AudioHubSummary {
            active_route_count: routes.len(),
            active_inbound_count: inbound.len(),
            mic_active,
        }
    }

    pub async fn is_active(&self) -> bool {
        !self.routes.read().await.is_empty() || !self.inbound.read().await.is_empty()
    }

    pub async fn register_inbound(
        &self,
        stream_id: Uuid,
        peer_name: String,
        direction: &str,
        device_name: String,
        is_microphone: bool,
        shutdown: Arc<AtomicBool>,
    ) {
        let view = InboundAudioStreamView {
            stream_id,
            peer_name,
            direction: direction.to_string(),
            device_name,
            is_microphone,
            started_at: Utc::now(),
        };
        self.inbound
            .write()
            .await
            .insert(stream_id, InboundRuntime { view, shutdown });
    }

    pub async fn unregister_inbound(&self, stream_id: Uuid) {
        self.inbound.write().await.remove(&stream_id);
    }

    pub async fn stop_inbound(&self, stream_id: Uuid) -> bool {
        if let Some(entry) = self.inbound.write().await.remove(&stream_id) {
            entry.shutdown.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub async fn list_inbound(&self) -> Vec<InboundAudioStreamView> {
        let mut list: Vec<_> = self
            .inbound
            .read()
            .await
            .values()
            .map(|r| r.view.clone())
            .collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        list
    }

    pub async fn list_routes(&self) -> Vec<AudioRouteStatus> {
        let route_arcs: Vec<Arc<RouteRuntime>> = self.routes.read().await.values().cloned().collect();
        let mut out = Vec::with_capacity(route_arcs.len());
        for rt in route_arcs {
            let spec = rt.spec.read().await.clone();
            let sinks = rt.sinks.read().await;
            let mut targets = Vec::with_capacity(sinks.len());
            for sink in sinks.values() {
                targets.push(AudioTargetLiveStatus {
                    target_id: sink.spec.target_id,
                    target_host: sink.spec.target_host.clone(),
                    device_id: sink.spec.device_id.clone(),
                    device_name: sink.resolved_name.read().await.clone(),
                    gain: sink.params.gain(),
                    muted: sink.params.muted(),
                    delay_ms: sink.params.delay_ms(),
                    peak_level: sink.params.live_peak(),
                    connected: sink.connected.load(Ordering::Relaxed),
                    error: sink.last_error.read().await.clone(),
                });
            }
            targets.sort_by(|a, b| {
                a.target_host
                    .cmp(&b.target_host)
                    .then_with(|| a.device_name.cmp(&b.device_name))
            });
            out.push(AudioRouteStatus {
                spec,
                active: !rt.shutdown.load(Ordering::Relaxed),
                source_peak: f32::from_bits(rt.source_peak_bits.load(Ordering::Relaxed)),
                frames_streamed: rt.frames_streamed.load(Ordering::Relaxed),
                bytes_per_sec: rt.bytes_per_sec.load(Ordering::Relaxed),
                started_at: rt.started_at,
                last_error: rt.last_error.read().await.clone(),
                targets,
            });
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        out
    }

    /// Start a new audio route (1 local or remote source -> N local and/or remote playback targets).
    pub async fn start_route(
        &self,
        state: &Arc<AppState>,
        mut spec: AudioRouteSpec,
    ) -> Result<AudioRouteStatus> {
        if spec.targets.is_empty() {
            bail!("请至少选择一个输出设备（本机或对端）");
        }
        if spec.id.is_nil() {
            spec.id = Uuid::new_v4();
        }
        for t in &mut spec.targets {
            if t.target_id.is_nil() {
                t.target_id = Uuid::new_v4();
            }
            t.gain = t.gain.clamp(0.0, 2.0);
            t.delay_ms = t.delay_ms.min(250);
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let (src_tx, mut src_rx) = mpsc::channel::<AudioChunk>(64);

        // (1) Start capture source (either local WASAPI or remote AudioPull over TLS 1.3)
        let local_capture: Option<CaptureHandle> = if spec.source_host == "local" {
            let mode = match spec.source_kind {
                AudioSourceKind::SystemDevice => CaptureMode::RenderLoopback {
                    device_id: spec.source_device_id.clone(),
                    mute_source_endpoint: spec.mute_source_endpoint,
                },
                AudioSourceKind::Microphone => CaptureMode::Microphone {
                    device_id: spec.source_device_id.clone(),
                },
                AudioSourceKind::AppProcess => {
                    let pid = spec
                        .target_pid
                        .ok_or_else(|| anyhow!("按软件路由必须指定有效的 PID"))?;
                    CaptureMode::ProcessLoopback {
                        pid,
                        exclude_tree: spec.exclude_pid,
                    }
                }
            };
            let handle = spawn_capture_stream(mode, src_tx, shutdown.clone())?;
            if spec.source_device_name.trim().is_empty() {
                spec.source_device_name = handle.device_name.clone();
            }
            Some(handle)
        } else {
            let peer_id = Uuid::parse_str(&spec.source_host)
                .context("无效的音源主机 peer_id")?;
            let (resolved_name, pull_future) =
                open_remote_audio_pull(state, peer_id, &spec, src_tx, shutdown.clone()).await?;
            if spec.source_device_name.trim().is_empty() {
                spec.source_device_name = resolved_name;
            }
            tokio::spawn(pull_future);
            None
        };

        if spec.name.trim().is_empty() {
            let src_tag = match spec.source_kind {
                AudioSourceKind::SystemDevice => "整机音频",
                AudioSourceKind::AppProcess => {
                    if spec.exclude_pid {
                        "排除软件"
                    } else {
                        "单软件"
                    }
                }
                AudioSourceKind::Microphone => "麦克风",
            };
            spec.name = format!("{src_tag} · {}", spec.source_device_name);
        }

        // (2) Open all initial target sinks (local WASAPI render or remote AudioPush)
        let sinks_map = Arc::new(RwLock::new(HashMap::<Uuid, TargetSinkRuntime>::new()));
        let mut started_any = false;
        let mut first_err: Option<String> = None;

        for target in &spec.targets {
            match spawn_target_sink(state, spec.id, target.clone()).await {
                Ok(sink) => {
                    sinks_map.write().await.insert(target.target_id, sink);
                    started_any = true;
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err.to_string());
                    }
                    warn!(target = %target.device_name, %err, "failed to open audio route target");
                }
            }
        }

        if !started_any {
            shutdown.store(true, Ordering::Relaxed);
            if let Some(mut cap) = local_capture {
                cap.stop();
            }
            bail!(
                "无法打开任何目标输出设备: {}",
                first_err.unwrap_or_else(|| "unknown error".into())
            );
        }

        let source_peak_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let frames_streamed = Arc::new(AtomicU64::new(0));
        let bytes_per_sec = Arc::new(AtomicU64::new(0));
        let last_error = Arc::new(RwLock::new(first_err));

        let route_id = spec.id;
        let runtime = Arc::new(RouteRuntime {
            spec: RwLock::new(spec),
            started_at: Utc::now(),
            shutdown: shutdown.clone(),
            source_peak_bits: source_peak_bits.clone(),
            frames_streamed: frames_streamed.clone(),
            bytes_per_sec: bytes_per_sec.clone(),
            last_error: last_error.clone(),
            sinks: sinks_map.clone(),
            _local_capture: std::sync::Mutex::new(local_capture),
        });

        self.routes.write().await.insert(route_id, runtime.clone());

        // (3) Spawn real-time fan-out router loop
        let fanout_shutdown = shutdown.clone();
        let fanout_sinks = sinks_map.clone();
        let fanout_peak = source_peak_bits.clone();
        let fanout_frames = frames_streamed.clone();
        let fanout_bps = bytes_per_sec.clone();
        let hub_state = state.clone();

        tokio::spawn(async move {
            let mut window_start = Instant::now();
            let mut window_bytes: u64 = 0;

            while !fanout_shutdown.load(Ordering::Relaxed) {
                let maybe_chunk =
                    tokio::time::timeout(Duration::from_millis(250), src_rx.recv()).await;
                match maybe_chunk {
                    Ok(Some(chunk)) => {
                        fanout_peak.store(chunk.peak.to_bits(), Ordering::Relaxed);
                        fanout_frames.fetch_add(1, Ordering::Relaxed);
                        window_bytes += (chunk.pcm_i16.len() * 2) as u64;

                        let elapsed = window_start.elapsed();
                        if elapsed >= Duration::from_secs(1) {
                            let bps = ((window_bytes as f64) / elapsed.as_secs_f64()) as u64;
                            fanout_bps.store(bps, Ordering::Relaxed);
                            window_bytes = 0;
                            window_start = Instant::now();
                        }

                        let sinks_guard = fanout_sinks.read().await;
                        for sink in sinks_guard.values() {
                            let _ = sink.tx.try_send(chunk.clone());
                        }
                    }
                    Ok(None) => {
                        // Source stream closed cleanly or disconnected
                        break;
                    }
                    Err(_) => {
                        // Decay meter gently during silence
                        let prev = f32::from_bits(fanout_peak.load(Ordering::Relaxed));
                        fanout_peak.store((prev * 0.6).to_bits(), Ordering::Relaxed);
                        if window_start.elapsed() >= Duration::from_secs(2) {
                            fanout_bps.store(0, Ordering::Relaxed);
                            window_bytes = 0;
                            window_start = Instant::now();
                        }
                    }
                }
            }

            // Ensure all sinks stop when source terminates
            fanout_shutdown.store(true, Ordering::Relaxed);
            {
                let mut sinks_guard = fanout_sinks.write().await;
                for (_, mut sink) in sinks_guard.drain() {
                    sink.shutdown.store(true, Ordering::Relaxed);
                    if let Some(mut r) = sink._local_render.take() {
                        r.stop();
                    }
                }
            }
            // Remove finished route if still registered
            hub_state.audio_hub.routes.write().await.remove(&route_id);
            info!(%route_id, "audio route fan-out loop terminated");
        });

        self.list_routes()
            .await
            .into_iter()
            .find(|r| r.spec.id == route_id)
            .ok_or_else(|| anyhow!("route initialized but exited immediately"))
    }

    /// Dynamically add a new playback target (local or remote device) to a running route.
    pub async fn add_target(
        &self,
        state: &Arc<AppState>,
        route_id: Uuid,
        mut target: AudioRouteTargetSpec,
    ) -> Result<AudioRouteStatus> {
        let rt = self
            .routes
            .read()
            .await
            .get(&route_id)
            .cloned()
            .ok_or_else(|| anyhow!("音频路由不存在或已停止"))?;

        if target.target_id.is_nil() {
            target.target_id = Uuid::new_v4();
        }
        target.gain = target.gain.clamp(0.0, 2.0);
        target.delay_ms = target.delay_ms.min(250);

        // Avoid duplicate identical host+device on the same route
        {
            let existing = rt.sinks.read().await;
            if existing.values().any(|s| {
                s.spec.target_host == target.target_host && s.spec.device_id == target.device_id
            }) {
                return self
                    .list_routes()
                    .await
                    .into_iter()
                    .find(|r| r.spec.id == route_id)
                    .ok_or_else(|| anyhow!("route vanished"));
            }
        }

        let sink = spawn_target_sink(state, route_id, target.clone()).await?;
        rt.sinks.write().await.insert(target.target_id, sink);
        rt.spec.write().await.targets.push(target);

        self.list_routes()
            .await
            .into_iter()
            .find(|r| r.spec.id == route_id)
            .ok_or_else(|| anyhow!("route vanished"))
    }

    /// Dynamically remove one playback target from a running route (stops route if last target removed).
    pub async fn remove_target(&self, route_id: Uuid, target_id: Uuid) -> Result<bool> {
        let rt = self
            .routes
            .read()
            .await
            .get(&route_id)
            .cloned()
            .ok_or_else(|| anyhow!("音频路由不存在或已停止"))?;

        let removed = rt.sinks.write().await.remove(&target_id);
        if let Some(mut sink) = removed {
            sink.shutdown.store(true, Ordering::Relaxed);
            if let Some(mut r) = sink._local_render.take() {
                r.stop();
            }
        }
        rt.spec
            .write()
            .await
            .targets
            .retain(|t| t.target_id != target_id);

        if rt.sinks.read().await.is_empty() {
            self.stop_route(route_id).await;
            return Ok(true); // route closed
        }
        Ok(false)
    }

    /// Update live gain / mute / delay_ms for a specific target without restarting the stream.
    pub async fn update_target(
        &self,
        route_id: Uuid,
        target_id: Uuid,
        gain: Option<f32>,
        muted: Option<bool>,
        delay_ms: Option<u16>,
    ) -> Result<()> {
        let rt = self
            .routes
            .read()
            .await
            .get(&route_id)
            .cloned()
            .ok_or_else(|| anyhow!("音频路由不存在或已停止"))?;

        {
            let sinks = rt.sinks.read().await;
            let sink = sinks
                .get(&target_id)
                .ok_or_else(|| anyhow!("目标输出设备不在此路由中"))?;
            if let Some(g) = gain {
                sink.params.set_gain(g);
            }
            if let Some(m) = muted {
                sink.params.set_muted(m);
            }
            if let Some(d) = delay_ms {
                sink.params.set_delay_ms(d);
            }
        }
        {
            let mut spec = rt.spec.write().await;
            if let Some(t) = spec.targets.iter_mut().find(|t| t.target_id == target_id) {
                if let Some(g) = gain {
                    t.gain = g.clamp(0.0, 2.0);
                }
                if let Some(m) = muted {
                    t.muted = m;
                }
                if let Some(d) = delay_ms {
                    t.delay_ms = d.min(250);
                }
            }
        }
        Ok(())
    }

    pub async fn stop_route(&self, route_id: Uuid) -> bool {
        let Some(rt) = self.routes.write().await.remove(&route_id) else {
            return false;
        };
        rt.shutdown.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = rt._local_capture.lock() {
            if let Some(mut cap) = guard.take() {
                cap.stop();
            }
        }
        let mut sinks = rt.sinks.write().await;
        for (_, mut sink) in sinks.drain() {
            sink.shutdown.store(true, Ordering::Relaxed);
            if let Some(mut r) = sink._local_render.take() {
                r.stop();
            }
        }
        true
    }

    pub async fn stop_all(&self) -> (usize, usize) {
        let route_ids: Vec<Uuid> = self.routes.read().await.keys().copied().collect();
        let mut stopped_routes = 0usize;
        for id in route_ids {
            if self.stop_route(id).await {
                stopped_routes += 1;
            }
        }
        let inbound_ids: Vec<Uuid> = self.inbound.read().await.keys().copied().collect();
        let mut stopped_inbound = 0usize;
        for id in inbound_ids {
            if self.stop_inbound(id).await {
                stopped_inbound += 1;
            }
        }
        (stopped_routes, stopped_inbound)
    }

    /// Snapshot current persistent-eligible routes (SystemDevice & Microphone) for config persistence.
    pub async fn export_persistent_routes(&self) -> Vec<AudioRouteSpec> {
        let mut specs = Vec::new();
        for r in self.list_routes().await {
            if matches!(
                r.spec.source_kind,
                AudioSourceKind::SystemDevice | AudioSourceKind::Microphone
            ) && !r.spec.targets.is_empty()
            {
                specs.push(r.spec);
            }
        }
        specs
    }
}

async fn spawn_target_sink(
    state: &Arc<AppState>,
    route_id: Uuid,
    target: AudioRouteTargetSpec,
) -> Result<TargetSinkRuntime> {
    let (tx, rx) = mpsc::channel::<AudioChunk>(48);
    let params = RenderLiveParams::new(target.gain, target.muted, target.delay_ms);
    let shutdown = Arc::new(AtomicBool::new(false));
    let connected = Arc::new(AtomicBool::new(true));
    let last_error = Arc::new(RwLock::new(None));

    if target.target_host == "local" {
        let handle = spawn_render_stream(
            target.device_id.clone(),
            params.clone(),
            rx,
            shutdown.clone(),
        )?;
        let resolved = if target.device_name.trim().is_empty() {
            handle.device_name.clone()
        } else {
            target.device_name.clone()
        };
        Ok(TargetSinkRuntime {
            spec: target,
            tx,
            params,
            shutdown,
            connected,
            last_error,
            resolved_name: Arc::new(RwLock::new(resolved)),
            _local_render: Some(handle),
        })
    } else {
        let peer_id = Uuid::parse_str(&target.target_host)
            .context("无效的目标主机 peer_id")?;
        let (device_name, mut tls) = open_remote_audio_push(
            state,
            peer_id,
            route_id,
            target.device_id.clone(),
        )
        .await?;
        let resolved = if target.device_name.trim().is_empty() {
            device_name
        } else {
            target.device_name.clone()
        };
        let resolved_name = Arc::new(RwLock::new(resolved));

        let push_params = params.clone();
        let push_shutdown = shutdown.clone();
        let push_connected = connected.clone();
        let push_err = last_error.clone();

        tokio::spawn(async move {
            let mut rx = rx;
            let mut delay_line = DelayLine::new(push_params.delay_ms());
            while !push_shutdown.load(Ordering::Relaxed) {
                let maybe = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await;
                match maybe {
                    Ok(Some(chunk)) => {
                        delay_line.set_delay_ms(push_params.delay_ms());
                        let delayed = delay_line.process(&chunk.pcm_i16);
                        let gain = push_params.gain();
                        let muted = push_params.muted();
                        let processed: Vec<i16> = if muted {
                            vec![0i16; delayed.len()]
                        } else if (gain - 1.0).abs() < 0.005 {
                            delayed
                        } else {
                            delayed
                                .into_iter()
                                .map(|s| {
                                    ((s as f32) * gain).clamp(-32768.0, 32767.0).round() as i16
                                })
                                .collect()
                        };
                        push_params.set_live_peak(pcm_i16_peak(&processed));
                        let frame = encode_audio_frame(chunk.seq, &processed);
                        if let Err(err) = write_binary_frame(&mut tls, &frame).await {
                            *push_err.write().await = Some(format!("网络音频推送中断: {err}"));
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        push_params.set_live_peak(push_params.live_peak() * 0.7);
                    }
                }
            }
            push_connected.store(false, Ordering::Relaxed);
            push_params.set_live_peak(0.0);
            let _ = tls.shutdown().await;
        });

        Ok(TargetSinkRuntime {
            spec: target,
            tx,
            params,
            shutdown,
            connected,
            last_error,
            resolved_name,
            _local_render: None,
        })
    }
}

async fn open_remote_audio_push(
    state: &AppState,
    peer_id: Uuid,
    route_id: Uuid,
    target_device_id: Option<String>,
) -> Result<(String, tokio_rustls::client::TlsStream<tokio::net::TcpStream>)> {
    let (ip, _, data_port, fp, secret, _peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("目标主机离线或未配对")?;
    let local_id = state.config.read().await.device_id.0;

    let mut tls = crate::client::connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::AudioPush {
            sender_device_id: local_id,
            auth_token: secret,
            route_id,
            target_device_id,
            sample_rate: AUDIO_CANONICAL_SAMPLE_RATE,
            channels: AUDIO_CANONICAL_CHANNELS,
            gain: 1.0,
            delay_ms: 0,
        },
    )
    .await?;

    match read_json_frame::<_, DataStreamResponse>(&mut tls).await? {
        DataStreamResponse::AudioStreamReady { device_name, .. } => Ok((device_name, tls)),
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("对端返回了意外的音频推送响应: {other:?}"),
    }
}

async fn open_remote_audio_pull(
    state: &AppState,
    peer_id: Uuid,
    spec: &AudioRouteSpec,
    tx: mpsc::Sender<AudioChunk>,
    shutdown: Arc<AtomicBool>,
) -> Result<(String, impl std::future::Future<Output = ()> + Send + 'static)> {
    let (ip, _, data_port, fp, secret, _peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("音源主机离线或未配对")?;
    let local_id = state.config.read().await.device_id.0;

    let mut tls = crate::client::connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::AudioPull {
            sender_device_id: local_id,
            auth_token: secret,
            route_id: spec.id,
            source_kind: spec.source_kind,
            source_device_id: spec.source_device_id.clone(),
            target_pid: spec.target_pid,
            exclude_pid: spec.exclude_pid,
            mute_source_endpoint: spec.mute_source_endpoint,
        },
    )
    .await?;

    let device_name = match read_json_frame::<_, DataStreamResponse>(&mut tls).await? {
        DataStreamResponse::AudioStreamReady { device_name, .. } => device_name,
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("对端返回了意外的音频拉取响应: {other:?}"),
    };

    let fut = async move {
        while !shutdown.load(Ordering::Relaxed) {
            let read = tokio::time::timeout(Duration::from_millis(500), read_binary_frame(&mut tls))
                .await;
            match read {
                Ok(Ok(payload)) => {
                    if let Ok((seq, pcm_i16)) = decode_audio_frame(&payload) {
                        let peak = pcm_i16_peak(&pcm_i16);
                        let chunk = AudioChunk { seq, pcm_i16, peak };
                        if tx.try_send(chunk).is_err() && tx.is_closed() {
                            break;
                        }
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
        let _ = tls.shutdown().await;
    };

    Ok((device_name, fut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_config_defaults_are_safe_and_enabled() {
        let cfg = AudioConfig::default();
        assert!(cfg.allow_peer_audio);
        assert!(cfg.allow_peer_mic_capture);
    }

    #[tokio::test]
    async fn audio_hub_inbound_tracking_and_stop_all() {
        let hub = AudioHub::new();
        let id = Uuid::new_v4();
        let flag = Arc::new(AtomicBool::new(false));
        hub.register_inbound(
            id,
            "LIZUUU-PC".into(),
            "pull_capture",
            "USB Mic".into(),
            true,
            flag.clone(),
        )
        .await;
        let summary = hub.summary().await;
        assert_eq!(summary.active_inbound_count, 1);
        assert!(summary.mic_active);
        assert!(hub.is_active().await);

        let (stopped_routes, stopped_inbound) = hub.stop_all().await;
        assert_eq!(stopped_routes, 0);
        assert_eq!(stopped_inbound, 1);
        assert!(flag.load(Ordering::Relaxed));
        assert!(!hub.is_active().await);
    }
}
