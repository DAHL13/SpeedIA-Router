//! Coordinator-side active synthetic LAN benchmark orchestration and optional hourly scheduler.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use speedia_router_core::{NetBenchStore, now_unix_ms};
use speedia_router_protocol::{NetBenchFinish, NetBenchSampleV1, NodeRuntimeState, WireMessage};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::NetError;
use crate::net_bench::{
    BenchTransport, NetBenchConfig, NetBenchReport, execute_bench_protocol, generate_bench_id,
    run_hourly_bench_cycle as exec_hourly_bench_cycle,
    spawn_hourly_net_bench as exec_spawn_hourly_net_bench,
};

use super::session::RemoteWorkerLink;
use super::{Coordinator, WorkerBackend};

impl Coordinator {
    pub(crate) fn remote_worker_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .workers
            .read()
            .map(|map| {
                map.iter()
                    .filter(|(_, slot)| matches!(slot.backend, WorkerBackend::Remote(_)))
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids
    }

    /// Runs an active synthetic LAN benchmark against a connected remote Worker over mTLS.
    ///
    /// Refuses to interfere with active inference (`in_flight > 0`) by returning a `SkippedBusy`
    /// report and optionally persisting it in `store`.
    pub async fn bench_remote_worker(
        self: &Arc<Self>,
        node_id: &str,
        config: &NetBenchConfig,
        store: Option<&NetBenchStore>,
    ) -> Result<NetBenchReport, NetError> {
        let prep = {
            let workers = self
                .workers
                .read()
                .map_err(|_| NetError::Io("coordinator worker map lock poisoned".to_owned()))?;
            let Some(slot) = workers.get(node_id) else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is not connected to this coordinator"
                )));
            };
            let display_name = slot.display_name.clone();
            let WorkerBackend::Remote(ref link) = slot.backend else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is local in-process; LAN benchmark requires a remote mTLS worker"
                )));
            };
            if !link.is_alive() || slot.inventory.state == NodeRuntimeState::Offline {
                return Err(NetError::ConnectionClosed);
            }
            let busy = slot.in_flight_local.load(Ordering::Acquire) > 0
                || slot.inventory.in_flight > 0
                || slot.inventory.state == NodeRuntimeState::Paused;
            if busy
                || link
                    .hb_state
                    .bench_active
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                None
            } else {
                Some((display_name, Arc::clone(link)))
            }
        };

        let Some((display_name, link)) = prep else {
            let display_name = self
                .workers
                .read()
                .ok()
                .and_then(|m| m.get(node_id).map(|s| s.display_name.clone()))
                .unwrap_or_else(|| node_id.to_owned());
            let report = NetBenchReport::skipped_busy(node_id, &display_name, now_unix_ms());
            self.record_bench_report(node_id, &report.sample, store);
            return Ok(report);
        };

        let bench_id = generate_bench_id();

        struct BenchGuard {
            link: Arc<RemoteWorkerLink>,
            coordinator: Arc<Coordinator>,
            bench_id: String,
            completed: bool,
        }
        impl Drop for BenchGuard {
            fn drop(&mut self) {
                self.link.unregister_pending(&self.bench_id);
                if !self.completed && self.link.is_alive() {
                    // Best-effort NetBenchFinish on cancellation/timeout so Worker clears bench_in_progress.
                    let _ = self.link.outbound_tx.try_send(
                        WireMessage::NetBenchFinish(NetBenchFinish {
                            bench_id: self.bench_id.clone(),
                            expected_chunks: 0,
                        })
                        .into(),
                    );
                }
                self.link
                    .hb_state
                    .bench_active
                    .store(false, Ordering::Release);
                self.coordinator.queue_notify.notify_waiters();
            }
        }
        let mut bench_guard = BenchGuard {
            link: Arc::clone(&link),
            coordinator: Arc::clone(self),
            bench_id: bench_id.clone(),
            completed: false,
        };

        let (tx, mut rx) = mpsc::channel::<WireMessage>(32);
        if let Ok(mut map) = link.pending.lock() {
            map.insert(bench_id.clone(), tx);
        }

        let mut transport = BenchTransport::Channel {
            outbound_tx: &link.outbound_tx,
            rx: &mut rx,
        };
        let report_res = execute_bench_protocol(
            node_id,
            &display_name,
            bench_id.clone(),
            &mut transport,
            config,
        )
        .await;
        bench_guard.completed = true;
        drop(bench_guard);

        let report = report_res?;
        self.record_bench_report(node_id, &report.sample, store);
        Ok(report)
    }

    fn record_bench_report(
        &self,
        node_id: &str,
        sample: &NetBenchSampleV1,
        store: Option<&NetBenchStore>,
    ) {
        self.metrics.record_bench_sample(node_id, sample.clone());
        if let Some(s) = store
            && let Err(err) = s.record_sample(node_id, sample.clone())
        {
            tracing::warn!(
                node_id = %node_id,
                error = %err,
                "failed to persist net_bench sample"
            );
        }
    }

    /// Runs a single anti-interference hourly benchmark cycle across connected remote Workers.
    pub async fn run_hourly_bench_cycle(
        self: &Arc<Self>,
        store: &NetBenchStore,
        config: &NetBenchConfig,
    ) -> Vec<NetBenchReport> {
        exec_hourly_bench_cycle(self, store, config).await
    }

    /// Spawns the optional hourly LAN benchmark scheduler for this Coordinator.
    pub fn spawn_hourly_net_bench(
        self: &Arc<Self>,
        store: Arc<NetBenchStore>,
        config: NetBenchConfig,
        interval: Duration,
        shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        exec_spawn_hourly_net_bench(self, store, config, interval, shutdown_rx)
    }
}
