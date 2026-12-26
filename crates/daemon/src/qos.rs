//! Smart Link QoS: adaptive token-bucket pacing for bulk file transfers so Extended Display
//! frames and KVM cursor/keyboard latency remain silky smooth on Gigabit Ethernet.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

fn default_true() -> bool {
    true
}

fn default_realtime_limit_mbps() -> u32 {
    25
}

/// Persisted QoS settings controlling background transfer pacing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QosConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Automatically throttle bulk file transfers while Extended Display or KVM is active.
    #[serde(default = "default_true")]
    pub auto_throttle_on_realtime: bool,
    /// Bulk transfer cap in MB/s when Extended Display or KVM is active (default 25 MB/s ~= 200 Mbps).
    #[serde(default = "default_realtime_limit_mbps")]
    pub realtime_limit_mbps: u32,
    /// Optional manual cap in MB/s even when idle (0 = unlimited Gigabit speed).
    #[serde(default)]
    pub manual_limit_mbps: u32,
}

impl Default for QosConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_throttle_on_realtime: true,
            realtime_limit_mbps: default_realtime_limit_mbps(),
            manual_limit_mbps: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QosStatus {
    pub config: QosConfig,
    pub throttling_active: bool,
    pub effective_limit_mbps: u32,
    /// One of: "unlimited", "disabled", "extended_display", "kvm", "manual"
    pub reason: String,
    pub paced_bytes_total: u64,
}

struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
}

impl Default for TokenBucket {
    fn default() -> Self {
        Self {
            tokens: 512.0 * 1024.0,
            last_refill: Instant::now(),
        }
    }
}

#[derive(Default)]
pub struct QosController {
    bucket: Mutex<TokenBucket>,
    paced_bytes_total: AtomicU64,
}

pub fn compute_effective_limit(
    cfg: &QosConfig,
    display_active: bool,
    kvm_active: bool,
    audio_active: bool,
) -> (u32, &'static str) {
    if !cfg.enabled {
        return (0, "disabled");
    }
    let manual = cfg.manual_limit_mbps.min(200);
    let rt = if cfg.auto_throttle_on_realtime && display_active {
        Some((cfg.realtime_limit_mbps.clamp(5, 200), "extended_display"))
    } else if cfg.auto_throttle_on_realtime && audio_active {
        Some((cfg.realtime_limit_mbps.clamp(5, 200), "audio_matrix"))
    } else if cfg.auto_throttle_on_realtime && kvm_active {
        Some((cfg.realtime_limit_mbps.clamp(5, 200), "kvm"))
    } else {
        None
    };

    match (rt, manual) {
        (Some((rt_cap, reason)), 0) => (rt_cap, reason),
        (Some((rt_cap, reason)), man_cap) => {
            if man_cap < rt_cap {
                (man_cap, "manual")
            } else {
                (rt_cap, reason)
            }
        }
        (None, 0) => (0, "unlimited"),
        (None, man_cap) => (man_cap, "manual"),
    }
}

impl QosController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn paced_bytes_total(&self) -> u64 {
        self.paced_bytes_total.load(Ordering::Relaxed)
    }

    /// Pace a bulk transfer chunk according to `limit_mbps` (in MB/s; 0 = instant no-op).
    pub async fn pace(&self, bytes: u64, limit_mbps: u32) {
        if limit_mbps == 0 || bytes == 0 {
            return;
        }
        let rate_bps = (limit_mbps as f64) * 1024.0 * 1024.0;
        let max_burst = (512.0 * 1024.0_f64).max(rate_bps * 0.04);

        let sleep_dur = {
            let mut guard = self.bucket.lock().await;
            let now = Instant::now();
            let elapsed = now.duration_since(guard.last_refill).as_secs_f64();
            guard.last_refill = now;
            guard.tokens = (guard.tokens + elapsed * rate_bps).min(max_burst);
            guard.tokens -= bytes as f64;
            if guard.tokens < 0.0 {
                let wait_secs = (-guard.tokens) / rate_bps;
                Some(Duration::from_secs_f64(wait_secs.min(1.0)))
            } else {
                None
            }
        };

        self.paced_bytes_total.fetch_add(bytes, Ordering::Relaxed);
        if let Some(dur) = sleep_dur {
            tokio::time::sleep(dur).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_limit_engages_for_display_and_kvm_and_respects_manual_cap() {
        let mut cfg = QosConfig::default();
        assert_eq!(
            compute_effective_limit(&cfg, false, false, false),
            (0, "unlimited")
        );
        assert_eq!(
            compute_effective_limit(&cfg, true, false, false),
            (25, "extended_display")
        );
        assert_eq!(
            compute_effective_limit(&cfg, false, false, true),
            (25, "audio_matrix")
        );
        assert_eq!(
            compute_effective_limit(&cfg, false, true, false),
            (25, "kvm")
        );

        cfg.manual_limit_mbps = 15;
        assert_eq!(
            compute_effective_limit(&cfg, true, false, false),
            (15, "manual")
        );

        cfg.manual_limit_mbps = 60;
        assert_eq!(
            compute_effective_limit(&cfg, true, false, false),
            (25, "extended_display")
        );
        assert_eq!(
            compute_effective_limit(&cfg, false, false, false),
            (60, "manual")
        );

        cfg.enabled = false;
        assert_eq!(
            compute_effective_limit(&cfg, true, true, true),
            (0, "disabled")
        );
    }

    #[tokio::test]
    async fn token_bucket_paces_transfer_bytes_smoothly() {
        let qos = QosController::new();
        // Fast path when unlimited.
        qos.pace(1024 * 1024, 0).await;
        assert_eq!(qos.paced_bytes_total(), 0);

        // Paced at 10 MB/s: 1.5 MB should take >= 40ms after 512 KiB burst is drained.
        let started = Instant::now();
        for _ in 0..6 {
            qos.pace(256 * 1024, 10).await;
        }
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert_eq!(qos.paced_bytes_total(), 6 * 256 * 1024);
    }
}
