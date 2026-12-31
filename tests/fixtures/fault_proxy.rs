//! Deterministic local TCP fault-injector proxy for Stage 3+ hermetic CI tests.
//!
//! Operates purely on TLS 1.3 record boundaries (`0x17 0x03 0x03 <u16 len>`) so tests can inject
//! faults between a Coordinator and mTLS Workers without weakening mTLS encryption or relying on
//! flaky wall-clock sleeps:
//! - Fixed latency + seeded deterministic jitter (SplitMix64).
//! - Cut immediately before the first token / server response.
//! - Cut cleanly after exactly `N` server->client application-data payload records (e.g., 1
//!   `InferenceResponseStart` + 3 `InferenceChunk`s).
//! - Hang silently after receiving a client request (timeout failover testing).

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Fault injection mode active on a [`FaultProxy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultMode {
    /// Forward all bytes transparently.
    PassThrough,
    /// Inject fixed delay plus deterministic seeded jitter on client->server payload records.
    LatencyAndJitter {
        fixed_delay: Duration,
        jitter_max_ms: u64,
        seed: u64,
    },
    /// Inject fixed delay + jitter on small payload records (`<= 512` bytes, e.g. RTT probes)
    /// and pace bulk records (`> 512` bytes) to simulate a capped Wi-Fi/LAN link.
    RateLimited {
        fixed_delay: Duration,
        jitter_max_ms: u64,
        max_bandwidth_mbps: u64,
        seed: u64,
    },
    /// Detect the next client->server TLS 1.3 application-data payload record (`len > 32`)
    /// and immediately drop the TCP connection before forwarding any server response.
    CutBeforeFirstToken,
    /// After the next client->server payload record (`len > 32`), forward `allow_frames`
    /// server->client TLS 1.3 payload records (`len > 32`), then drop TCP immediately.
    CutAfterServerFrames { allow_frames: usize },
    /// After the next client->server payload record (`len > 32`), silently hold the TCP
    /// connection open without forwarding server->client bytes until killed/timeout.
    HangAfterClientRequest,
}

/// Pure deterministic SplitMix64 PRNG (no external crate dependency).
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_bound(&mut self, max_inclusive: u64) -> u64 {
        if max_inclusive == 0 {
            0
        } else {
            self.next_u64() % (max_inclusive.saturating_add(1))
        }
    }
}

struct FaultProxyState {
    mode: Mutex<FaultMode>,
    is_passthrough: AtomicBool,
    rng: Mutex<DeterministicRng>,
    cuts_injected: AtomicUsize,
    delays_recorded_ms: AtomicU64,
    kill_tx: watch::Sender<u64>,
}

/// Running loopback TCP fault-injector proxy targeting an upstream mTLS Worker.
pub struct FaultProxy {
    local_addr: SocketAddr,
    state: Arc<FaultProxyState>,
    server_task: JoinHandle<()>,
}

impl FaultProxy {
    /// Spawns a new [`FaultProxy`] on `127.0.0.1:0` forwarding to `upstream_addr`.
    pub async fn spawn(upstream_addr: SocketAddr) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind fault proxy on 127.0.0.1:0");
        let local_addr = listener.local_addr().expect("fault proxy local addr");
        let (kill_tx, _kill_rx) = watch::channel(0_u64);

        let state = Arc::new(FaultProxyState {
            mode: Mutex::new(FaultMode::PassThrough),
            is_passthrough: AtomicBool::new(true),
            rng: Mutex::new(DeterministicRng::new(0x5eed_1a00_0000_0003)),
            cuts_injected: AtomicUsize::new(0),
            delays_recorded_ms: AtomicU64::new(0),
            kill_tx,
        });

        let state_ref = Arc::clone(&state);
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else {
                    break;
                };
                let _ = client.set_nodelay(true);
                let st = Arc::clone(&state_ref);
                let mut kill_rx = st.kill_tx.subscribe();
                tokio::spawn(async move {
                    let Ok(upstream) = TcpStream::connect(upstream_addr).await else {
                        return;
                    };
                    let _ = upstream.set_nodelay(true);
                    relay_connection(client, upstream, st, &mut kill_rx).await;
                });
            }
        });

        Self {
            local_addr,
            state,
            server_task,
        }
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn set_mode(&self, mode: FaultMode) {
        if let (
            FaultMode::LatencyAndJitter { seed, .. } | FaultMode::RateLimited { seed, .. },
            Ok(mut rng),
        ) = (mode, self.state.rng.lock())
        {
            *rng = DeterministicRng::new(seed);
        }
        if let Ok(mut guard) = self.state.mode.lock() {
            *guard = mode;
        }
        self.state
            .is_passthrough
            .store(matches!(mode, FaultMode::PassThrough), Ordering::Release);
    }

    pub fn cut_active_connections(&self) {
        let next = self.state.kill_tx.borrow().wrapping_add(1);
        let _ = self.state.kill_tx.send(next);
    }

    pub fn cuts_injected(&self) -> usize {
        self.state.cuts_injected.load(Ordering::Acquire)
    }

    pub fn delays_recorded_ms(&self) -> u64 {
        self.state.delays_recorded_ms.load(Ordering::Acquire)
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.server_task.abort();
    }
}

/// Reads one complete TLS record header + body into fixed reusable `buf` without zero-filling.
/// Returns `Some((rec_type, total_record_bytes))`.
async fn read_tls_record<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    buf: &mut [u8],
) -> Option<(u8, usize)> {
    reader.read_exact(&mut buf[..5]).await.ok()?;
    let rec_type = buf[0];
    let rec_len = u16::from_be_bytes([buf[3], buf[4]]) as usize;
    let total = 5 + rec_len;
    reader.read_exact(&mut buf[5..total]).await.ok()?;
    Some((rec_type, total))
}

fn is_tls_app_payload(rec_type: u8, total_len: usize) -> bool {
    // 0x17 = TLS application_data; skip tiny length-prefix records (4B + 17B TLS 1.3 tag = 21B).
    rec_type == 0x17 && total_len.saturating_sub(5) > 32
}

async fn relay_connection(
    client: TcpStream,
    upstream: TcpStream,
    state: Arc<FaultProxyState>,
    kill_rx: &mut watch::Receiver<u64>,
) {
    let (c_read, mut c_write) = client.into_split();
    let (u_read, mut u_write) = upstream.into_split();
    let mut c_read = BufReader::with_capacity(256 * 1024, c_read);
    let mut u_read = BufReader::with_capacity(256 * 1024, u_read);
    let (abort_tx, mut abort_rx_c2s) = watch::channel(false);
    let mut abort_rx_s2c = abort_tx.subscribe();
    let client_req_seen = Arc::new(AtomicBool::new(false));
    let client_req_seen_s2c = Arc::clone(&client_req_seen);

    let st_c2s = Arc::clone(&state);
    let abort_tx_c2s = abort_tx.clone();
    let c2s = tokio::spawn(async move {
        let mut pace_window_start: Option<Instant> = None;
        let mut pace_last_bulk: Option<Instant> = None;
        let mut pace_bytes: u64 = 0;
        let mut c2s_buf = vec![0_u8; 5 + 65_535];

        loop {
            let rec = tokio::select! {
                _ = abort_rx_c2s.changed() => break,
                r = read_tls_record(&mut c_read, &mut c2s_buf) => r,
            };
            let Some((rec_type, total_len)) = rec else {
                break;
            };
            if !st_c2s.is_passthrough.load(Ordering::Acquire)
                && is_tls_app_payload(rec_type, total_len)
            {
                let mode = st_c2s
                    .mode
                    .lock()
                    .map(|g| *g)
                    .unwrap_or(FaultMode::PassThrough);
                match mode {
                    FaultMode::CutBeforeFirstToken => {
                        // Drop immediately without forwarding the request or any response.
                        st_c2s.cuts_injected.fetch_add(1, Ordering::AcqRel);
                        let _ = abort_tx_c2s.send(true);
                        break;
                    }
                    FaultMode::LatencyAndJitter {
                        fixed_delay,
                        jitter_max_ms,
                        ..
                    } => {
                        let jitter = st_c2s
                            .rng
                            .lock()
                            .map(|mut r| r.next_bound(jitter_max_ms))
                            .unwrap_or(0);
                        let total = fixed_delay + Duration::from_millis(jitter);
                        st_c2s
                            .delays_recorded_ms
                            .fetch_add(total.as_millis() as u64, Ordering::AcqRel);
                        if !total.is_zero() {
                            tokio::time::sleep(total).await;
                        }
                    }
                    FaultMode::RateLimited {
                        fixed_delay,
                        jitter_max_ms,
                        max_bandwidth_mbps,
                        ..
                    } => {
                        let payload_len = total_len.saturating_sub(5);
                        if payload_len <= 512 {
                            let jitter = st_c2s
                                .rng
                                .lock()
                                .map(|mut r| r.next_bound(jitter_max_ms))
                                .unwrap_or(0);
                            let total = fixed_delay + Duration::from_millis(jitter);
                            st_c2s
                                .delays_recorded_ms
                                .fetch_add(total.as_millis() as u64, Ordering::AcqRel);
                            if !total.is_zero() {
                                tokio::time::sleep(total).await;
                            }
                        } else if max_bandwidth_mbps > 0 {
                            let now = Instant::now();
                            let reset = pace_last_bulk.is_none_or(|prev| {
                                now.duration_since(prev) > Duration::from_millis(50)
                            });
                            if reset {
                                pace_window_start = Some(now);
                                pace_bytes = 0;
                            }
                            pace_last_bulk = Some(now);
                            pace_bytes = pace_bytes.saturating_add(total_len as u64);
                            let bytes_per_sec = (max_bandwidth_mbps as f64 * 1_000_000.0) / 8.0;
                            let target_elapsed =
                                Duration::from_secs_f64(pace_bytes as f64 / bytes_per_sec);
                            if let Some(start) = pace_window_start {
                                let elapsed = now.duration_since(start);
                                if target_elapsed > elapsed {
                                    let sleep_dur = target_elapsed - elapsed;
                                    st_c2s
                                        .delays_recorded_ms
                                        .fetch_add(sleep_dur.as_millis() as u64, Ordering::AcqRel);
                                    tokio::time::sleep(sleep_dur).await;
                                }
                            }
                        }
                    }
                    FaultMode::CutAfterServerFrames { .. } | FaultMode::HangAfterClientRequest => {
                        client_req_seen.store(true, Ordering::Release);
                    }
                    FaultMode::PassThrough => {}
                }
            }
            if u_write.write_all(&c2s_buf[..total_len]).await.is_err() {
                break;
            }
        }
        let _ = abort_tx_c2s.send(true);
    });

    let st_s2c = Arc::clone(&state);
    let abort_tx_s2c = abort_tx.clone();
    let s2c = tokio::spawn(async move {
        let mut forwarded_after_req = 0usize;
        let mut s2c_buf = vec![0_u8; 5 + 65_535];
        loop {
            let rec = tokio::select! {
                _ = abort_rx_s2c.changed() => break,
                r = read_tls_record(&mut u_read, &mut s2c_buf) => r,
            };
            let Some((rec_type, total_len)) = rec else {
                break;
            };
            if !st_s2c.is_passthrough.load(Ordering::Acquire)
                && is_tls_app_payload(rec_type, total_len)
                && client_req_seen_s2c.load(Ordering::Acquire)
            {
                let mode = st_s2c
                    .mode
                    .lock()
                    .map(|g| *g)
                    .unwrap_or(FaultMode::PassThrough);
                match mode {
                    FaultMode::HangAfterClientRequest => {
                        // Hold connection silently until killed/timeout.
                        let _ = abort_rx_s2c.changed().await;
                        break;
                    }
                    FaultMode::CutAfterServerFrames { allow_frames } => {
                        if forwarded_after_req >= allow_frames {
                            st_s2c.cuts_injected.fetch_add(1, Ordering::AcqRel);
                            let _ = abort_tx_s2c.send(true);
                            break;
                        }
                        if c_write.write_all(&s2c_buf[..total_len]).await.is_err() {
                            break;
                        }
                        forwarded_after_req += 1;
                        if forwarded_after_req >= allow_frames {
                            // Immediately sever TCP right after delivering the allowed frames.
                            st_s2c.cuts_injected.fetch_add(1, Ordering::AcqRel);
                            let _ = abort_tx_s2c.send(true);
                            break;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if c_write.write_all(&s2c_buf[..total_len]).await.is_err() {
                break;
            }
        }
        let _ = abort_tx_s2c.send(true);
    });

    tokio::select! {
        _ = kill_rx.changed() => {
            state.cuts_injected.fetch_add(1, Ordering::AcqRel);
            let _ = abort_tx.send(true);
        }
        _ = async {
            let _ = tokio::join!(c2s, s2c);
        } => {}
    }
}
