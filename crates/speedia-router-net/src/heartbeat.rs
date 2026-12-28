//! Lightweight passive heartbeat (`WireMessage::Ping` -> `Pong`) over existing mTLS links.
//!
//! Closes Audit 1 finding `O2`:
//! - Detects stalled/offline remote Workers quickly via periodic `Ping` frames.
//! - Measures passive RTT (`rtt_passive_ms` and live `NodeMetrics::rtt_ms`) without disturbing Wi-Fi.
//! - Skips pings and miss counting while an active LAN benchmark (`net_bench`) owns the link.
//! - Consumes the initial ticker tick before looping so newly connected links do not burst `Ping`
//!   at `t = 0`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use speedia_router_core::now_unix_ms;
use speedia_router_protocol::WireMessage;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::coordinator::Coordinator;
use crate::mtls::OutboundWireFrame;

/// Default interval between passive heartbeat `Ping` frames on an active remote Worker link.
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// Default timeout awaiting a `Pong` reply before counting a missed heartbeat.
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(3);

/// Default consecutive missed heartbeats before marking a remote Worker `offline`.
pub const DEFAULT_HEARTBEAT_MAX_MISSED: u32 = 3;

const MAX_TRACKED_PINGS: usize = 16;

/// Tuning configuration for passive mTLS link heartbeats.
#[derive(Debug, Clone)]
pub struct HeartbeatConfig {
    pub enabled: bool,
    pub interval: Duration,
    pub timeout: Duration,
    pub max_missed: u32,
}

impl Default for HeartbeatConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: DEFAULT_HEARTBEAT_INTERVAL,
            timeout: DEFAULT_HEARTBEAT_TIMEOUT,
            max_missed: DEFAULT_HEARTBEAT_MAX_MISSED,
        }
    }
}

/// Shared per-link heartbeat state connecting the background ping task and mTLS reader task.
pub(crate) struct HeartbeatLinkState {
    next_seq: AtomicU64,
    pending_pings: Mutex<HashMap<u64, Instant>>,
    missed_count: AtomicU32,
    pong_notify: Notify,
    pub(crate) bench_active: AtomicBool,
}

impl HeartbeatLinkState {
    pub(crate) fn new() -> Self {
        Self {
            next_seq: AtomicU64::new(1),
            pending_pings: Mutex::new(HashMap::new()),
            missed_count: AtomicU32::new(0),
            pong_notify: Notify::new(),
            bench_active: AtomicBool::new(false),
        }
    }

    fn allocate_and_record_ping(&self) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        if let Ok(mut map) = self.pending_pings.lock() {
            if map.len() >= MAX_TRACKED_PINGS
                && let Some(oldest_seq) = map.keys().copied().min()
            {
                map.remove(&oldest_seq);
            }
            map.insert(seq, now);
        }
        seq
    }

    /// Processes an incoming `WireMessage::Pong`, returning measured RTT in milliseconds only
    /// when `seq` matches a pending `Ping` issued by this link (ignores unsolicited/forged `Pong`).
    pub(crate) fn on_pong(&self, seq: u64, _echoed_unix_ms: u64) -> Option<f64> {
        let started = self
            .pending_pings
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&seq))?;
        let measured = started.elapsed().as_secs_f64() * 1_000.0;
        self.missed_count.store(0, Ordering::Release);
        self.pong_notify.notify_waiters();
        Some(measured)
    }
}

/// Spawns the passive heartbeat task for a single authenticated remote Worker mTLS link.
///
/// Holds only a [`Weak`] reference to [`Coordinator`] so it never introduces an `Arc` cycle.
pub(crate) fn spawn_link_heartbeat(
    weak_coord: Weak<Coordinator>,
    peer_id: String,
    outbound_tx: mpsc::Sender<OutboundWireFrame>,
    alive: Arc<AtomicBool>,
    hb_state: Arc<HeartbeatLinkState>,
    config: HeartbeatConfig,
) -> JoinHandle<()> {
    if !config.enabled {
        return tokio::spawn(async {});
    }

    let interval = config.interval.max(Duration::from_millis(20));
    let pong_timeout = config.timeout.max(Duration::from_millis(20));
    let max_missed = config.max_missed.max(1);

    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate first tick so no Ping fires at t = 0 right after connection setup.
        ticker.tick().await;

        loop {
            ticker.tick().await;

            if !alive.load(Ordering::Acquire)
                || outbound_tx.is_closed()
                || weak_coord.strong_count() == 0
            {
                break;
            }

            if hb_state.bench_active.load(Ordering::Acquire) {
                continue;
            }

            let seq = hb_state.allocate_and_record_ping();
            // Register and enable notification BEFORE sending Ping to prevent lost wakeups.
            let pong_wait = hb_state.pong_notify.notified();
            tokio::pin!(pong_wait);
            pong_wait.as_mut().enable();

            let ping = WireMessage::Ping {
                seq,
                sent_unix_ms: now_unix_ms(),
            };
            if outbound_tx.send(ping.into()).await.is_err() {
                break;
            }

            if timeout(pong_timeout, pong_wait).await.is_ok() {
                continue;
            }

            if hb_state.bench_active.load(Ordering::Acquire) {
                continue;
            }

            let missed = hb_state.missed_count.fetch_add(1, Ordering::AcqRel) + 1;
            tracing::debug!(
                peer_node_id = %peer_id,
                missed,
                max_missed,
                "passive heartbeat Ping timed out"
            );

            if missed >= max_missed {
                tracing::warn!(
                    peer_node_id = %peer_id,
                    missed,
                    "marking remote worker offline after missed heartbeats"
                );
                if let Some(coord) = weak_coord.upgrade() {
                    coord.mark_link_offline_if_same(&peer_id, &alive);
                }
                break;
            }
        }
    })
}
