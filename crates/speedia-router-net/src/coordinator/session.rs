//! Remote mTLS Worker session management, local Worker registration, peer revocation,
//! manual pause/resume, and bounded background reconnection.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use speedia_router_core::NodeMetrics;
use speedia_router_protocol::{
    CancelReason, CancelRequest, NodeRuntimeState, PairedPeerV1, PauseControl, PeerRole,
    PeerStatus, WireError, WireErrorCode, WireMessage, WorkerInventory,
};
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::NetError;
use crate::heartbeat::{HeartbeatLinkState, spawn_link_heartbeat};
use crate::mtls::{MtlsSession, OutboundWireFrame, connect_mtls};
use crate::worker::WorkerAgent;

use super::{Coordinator, WorkerBackend, WorkerSlot};

const INITIAL_INVENTORY_WAIT: Duration = Duration::from_secs(2);
const MAX_CONCURRENT_PEER_RECONNECTS: usize = 8;

pub(super) type PendingMap = Arc<Mutex<HashMap<String, mpsc::Sender<WireMessage>>>>;

pub(super) struct RemoteWorkerLink {
    pub(super) outbound_tx: mpsc::Sender<OutboundWireFrame>,
    pub(super) pending: PendingMap,
    pub(super) alive: Arc<std::sync::atomic::AtomicBool>,
    pub(super) hb_state: Arc<HeartbeatLinkState>,
    reader_task: JoinHandle<()>,
    writer_task: JoinHandle<()>,
    heartbeat_task: JoinHandle<()>,
}

impl RemoteWorkerLink {
    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire) && !self.outbound_tx.is_closed()
    }

    pub(super) fn disconnect(&self) {
        self.alive.store(false, Ordering::Release);
        self.heartbeat_task.abort();
        self.reader_task.abort();
        self.writer_task.abort();
        if let Ok(mut map) = self.pending.lock() {
            map.clear();
        }
    }

    pub(super) fn unregister_pending(&self, request_id: &str) {
        if let Ok(mut map) = self.pending.lock() {
            map.remove(request_id);
        }
    }

    pub(super) fn send_cancel_best_effort(&self, request_id: &str, reason: CancelReason) {
        let msg = WireMessage::Cancel(CancelRequest {
            request_id: request_id.to_owned(),
            reason,
        });
        let _ = self.outbound_tx.try_send(msg.into());
    }
}

impl Drop for RemoteWorkerLink {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn route_pending_nonblocking(
    pending: &PendingMap,
    outbound_tx: &mpsc::Sender<OutboundWireFrame>,
    request_id: &str,
    msg: WireMessage,
    remove_after: bool,
) {
    let sender = pending.lock().ok().and_then(|mut map| {
        if remove_after {
            map.remove(request_id)
        } else {
            map.get(request_id).cloned()
        }
    });
    let Some(tx) = sender else {
        return;
    };
    match tx.try_send(msg) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(_)) => {
            // Evict only the stalled consumer so reader_task never stalls heartbeats or healthy streams.
            if let Ok(mut map) = pending.lock() {
                map.remove(request_id);
            }
            let _ = outbound_tx.try_send(
                WireMessage::Cancel(CancelRequest {
                    request_id: request_id.to_owned(),
                    reason: CancelReason::ClientDisconnected,
                })
                .into(),
            );
            tracing::warn!(
                request_id = %request_id,
                "evicted slow streaming consumer to prevent head-of-line blocking on worker mTLS link"
            );
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            if let Ok(mut map) = pending.lock() {
                map.remove(request_id);
            }
        }
    }
}

impl Coordinator {
    pub(crate) fn mark_link_offline_if_same(
        &self,
        peer_id: &str,
        expected_alive: &Arc<std::sync::atomic::AtomicBool>,
    ) {
        let stale_link = self.workers.write().ok().and_then(|mut map| {
            let slot = map.get_mut(peer_id)?;
            match slot.backend {
                WorkerBackend::Remote(ref link) if Arc::ptr_eq(&link.alive, expected_alive) => {
                    slot.inventory.state = NodeRuntimeState::Offline;
                    Some(Arc::clone(link))
                }
                _ => None,
            }
        });
        if let Some(link) = stale_link {
            link.disconnect();
            self.queue_notify.notify_waiters();
        }
    }

    /// Registers an in-process local [`WorkerAgent`] (`mode = both`) and starts inventory polling.
    ///
    /// Holds only a [`Weak`](std::sync::Weak) reference to `Coordinator` so background polling
    /// never creates an `Arc` reference cycle and exits promptly on either `shutdown_rx` or
    /// `Coordinator` drop.
    pub async fn register_local_worker(
        self: &Arc<Self>,
        worker: Arc<WorkerAgent>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let inv = worker.probe_inventory().await;
        let node_id = inv.node_id.clone();
        let display_name = self.identity.display_name().to_owned();
        let refresh_interval = worker
            .inventory_refresh_interval()
            .max(Duration::from_millis(50));

        if let Ok(mut map) = self.workers.write() {
            map.insert(
                node_id.clone(),
                WorkerSlot {
                    backend: WorkerBackend::Local(Arc::clone(&worker)),
                    display_name,
                    inventory: inv,
                    metrics: NodeMetrics {
                        rtt_ms: Some(0.1),
                        ..NodeMetrics::default()
                    },
                    in_flight_local: Arc::new(AtomicUsize::new(0)),
                },
            );
        }
        self.queue_notify.notify_waiters();

        let weak_coord = Arc::downgrade(self);
        let mut prev_hint = worker.local_engine_hint();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(refresh_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if weak_coord.strong_count() == 0 {
                            break;
                        }
                        let fresh = worker.probe_inventory().await;
                        let next_hint = worker.local_engine_hint();
                        let Some(coord) = weak_coord.upgrade() else {
                            break;
                        };
                        let mut inv_changed = false;
                        if let Ok(mut map) = coord.workers.write()
                            && let Some(slot) = map.get_mut(&node_id)
                        {
                            inv_changed = slot.inventory != fresh;
                            slot.inventory = fresh;
                        }
                        coord.queue_notify.notify_waiters();
                        if inv_changed || next_hint != prev_hint {
                            prev_hint = next_hint;
                            let _ = coord.nodes_changed_tx.send(());
                        }
                    }
                }
            }
        })
    }

    /// Triggers an immediate inventory refresh on the local Worker and requests updates from
    /// connected remote Workers. Returns the number of workers refreshed/signaled.
    pub async fn refresh_inventory_now(&self) -> usize {
        let mut local_workers = Vec::new();
        let mut remote_links = Vec::new();
        if let Ok(map) = self.workers.read() {
            for (id, slot) in map.iter() {
                match &slot.backend {
                    WorkerBackend::Local(w) => local_workers.push((id.clone(), Arc::clone(w))),
                    WorkerBackend::Remote(link) if link.is_alive() => {
                        remote_links.push(Arc::clone(link));
                    }
                    WorkerBackend::Remote(_) => {}
                }
            }
        }

        let mut count = 0usize;
        for (node_id, worker) in local_workers {
            let fresh = worker.probe_inventory().await;
            if let Ok(mut map) = self.workers.write()
                && let Some(slot) = map.get_mut(&node_id)
            {
                slot.inventory = fresh;
            }
            count = count.saturating_add(1);
        }

        for link in remote_links {
            if link
                .outbound_tx
                .try_send(WireMessage::RequestInventory.into())
                .is_ok()
            {
                count = count.saturating_add(1);
            }
        }

        self.queue_notify.notify_waiters();
        let _ = self.nodes_changed_tx.send(());
        count
    }

    fn evict_remote_worker(&self, node_id: &str) -> bool {
        let removed_link = self.workers.write().ok().and_then(|mut map| {
            let is_remote = map
                .get(node_id)
                .is_some_and(|slot| matches!(slot.backend, WorkerBackend::Remote(_)));
            if !is_remote {
                return None;
            }
            match map.remove(node_id)?.backend {
                WorkerBackend::Remote(link) => Some(link),
                WorkerBackend::Local(_) => None,
            }
        });
        if let Some(link) = removed_link {
            link.disconnect();
            self.queue_notify.notify_waiters();
            true
        } else {
            false
        }
    }

    /// Atomically revokes `node_id` in `paired_peers.json`, immediately disconnects any active
    /// remote Worker mTLS session AND any inbound mTLS server session for `node_id`, removes its
    /// routing slot, and wakes queued callers.
    pub fn revoke_peer(
        &self,
        node_id: &str,
        revoked_at_unix_ms: u64,
    ) -> Result<PairedPeerV1, NetError> {
        let updated = self.peers.revoke_peer(node_id, revoked_at_unix_ms)?;
        let evicted = self.evict_remote_worker(node_id);
        let closed_inbound = self.terminate_inbound_peer_sessions(node_id);
        tracing::info!(
            node_id = %node_id,
            evicted_active_slot = evicted,
            closed_inbound_sessions = closed_inbound,
            "revoked paired peer and terminated active mTLS sessions"
        );
        Ok(updated)
    }

    /// Connects to a paired remote Worker over Stage 1 TLS 1.3 mTLS and registers it for routing.
    pub async fn connect_remote_worker(
        self: &Arc<Self>,
        target_addr: SocketAddr,
    ) -> Result<String, NetError> {
        let session = connect_mtls(
            target_addr,
            Arc::clone(&self.identity),
            Arc::clone(&self.peers),
            PeerRole::Coordinator,
            self.coord_config.mtls_config.clone(),
        )
        .await?;
        self.register_remote_session(session).await
    }

    /// Attaches an already-authenticated [`MtlsSession`] representing a remote Worker.
    ///
    /// Strictly enforces `PeerRole::Worker` on both the pinned peer record and `Hello`/`HelloAck`,
    /// verifies live `PeerStore` status, ignores spoofed `InventoryUpdate.node_id` values, and
    /// isolates outbound serialization/size failures per frame without dropping the mTLS link.
    pub async fn register_remote_session(
        self: &Arc<Self>,
        mut session: MtlsSession,
    ) -> Result<String, NetError> {
        let peer_id = session.peer().node_id.clone();
        if peer_id == self.identity.node_id() {
            session.shutdown().await;
            return Err(NetError::Unauthorized(
                "refusing remote worker session with the Coordinator's own node_id".to_owned(),
            ));
        }
        let peer_role = session.peer().role;
        let hello_role = session.peer_hello().role;
        if peer_role != PeerRole::Worker || hello_role != PeerRole::Worker {
            tracing::warn!(
                node_id = %self.identity.node_id(),
                peer_node_id = %peer_id,
                ?peer_role,
                ?hello_role,
                "rejecting non-Worker peer role on Coordinator remote session"
            );
            let _ = session
                .send_message(&WireMessage::Error(WireError {
                    code: WireErrorCode::Unauthorized,
                    message: "Only peers with role 'worker' may register with the Coordinator."
                        .to_owned(),
                    request_id: None,
                    retryable: false,
                }))
                .await;
            session.shutdown().await;
            return Err(NetError::Unauthorized(format!(
                "peer '{peer_id}' role '{peer_role:?}' (hello '{hello_role:?}') is not authorized as a Worker"
            )));
        }

        if self.peers.is_fail_closed() {
            session.shutdown().await;
            return Err(NetError::TrustStoreFailClosed);
        }
        if let Some(stored) = self.peers.get_peer(&peer_id)? {
            if stored.status == PeerStatus::Revoked {
                session.shutdown().await;
                return Err(NetError::PeerRevoked { node_id: peer_id });
            }
            if stored.status != PeerStatus::Active || stored.role != PeerRole::Worker {
                session.shutdown().await;
                return Err(NetError::Unauthorized(format!(
                    "peer '{peer_id}' is not an active Worker in paired_peers.json"
                )));
            }
        }

        let peer_name = session.peer_hello().display_name.clone();
        let (mut reader, mut writer) = session.into_split();

        let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundWireFrame>(128);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let hb_state = Arc::new(HeartbeatLinkState::new());
        let inv_ready = Arc::new(Notify::new());

        let writer_coord = Arc::downgrade(self);
        let writer_alive = Arc::clone(&alive);
        let writer_peer_id = peer_id.clone();
        let writer_pending = Arc::clone(&pending);
        let writer_task = tokio::spawn(async move {
            while let Some(frame) = outbound_rx.recv().await {
                match writer.send_outbound_frame(&frame).await {
                    Ok(()) => {}
                    Err(err @ (NetError::Protocol(_) | NetError::FrameTooLarge { .. })) => {
                        tracing::warn!(
                            peer_node_id = %writer_peer_id,
                            error = %err,
                            "dropping oversized or invalid outbound wire frame without closing worker link"
                        );
                        if let OutboundWireFrame::Message(WireMessage::InferenceRequest(ref req)) =
                            frame
                        {
                            let sender = writer_pending
                                .lock()
                                .ok()
                                .and_then(|mut map| map.remove(&req.request_id));
                            if let Some(tx) = sender {
                                let _ = tx.try_send(WireMessage::Error(WireError {
                                    code: WireErrorCode::PayloadTooLarge,
                                    message: "Outbound wire frame exceeded maximum allowed size."
                                        .to_owned(),
                                    request_id: Some(req.request_id.clone()),
                                    retryable: false,
                                }));
                            }
                        }
                        continue;
                    }
                    Err(_) => break,
                }
            }
            writer_alive.store(false, Ordering::Release);
            writer.shutdown().await;
            if let Ok(mut map) = writer_pending.lock() {
                map.clear();
            }
            if let Some(coord) = writer_coord.upgrade() {
                coord.mark_link_offline_if_same(&writer_peer_id, &writer_alive);
            }
        });

        let weak_coord = Arc::downgrade(self);
        let reader_peer_id = peer_id.clone();
        let reader_pending = Arc::clone(&pending);
        let reader_outbound_tx = outbound_tx.clone();
        let reader_alive = Arc::clone(&alive);
        let reader_hb_state = Arc::clone(&hb_state);
        let reader_inv_ready = Arc::clone(&inv_ready);
        let reader_task = tokio::spawn(async move {
            loop {
                let msg = match reader.recv_message_idle().await {
                    Ok(m) => m,
                    Err(err) => {
                        tracing::info!(
                            peer_node_id = %reader_peer_id,
                            error = %err,
                            "remote worker mTLS session disconnected"
                        );
                        break;
                    }
                };
                let Some(coord_ref) = weak_coord.upgrade() else {
                    break;
                };
                match msg {
                    WireMessage::InventoryUpdate(inv) => {
                        if inv.node_id != reader_peer_id {
                            tracing::warn!(
                                authenticated_peer_id = %reader_peer_id,
                                claimed_node_id = %inv.node_id,
                                "ignoring spoofed InventoryUpdate with mismatched node_id"
                            );
                            continue;
                        }
                        if let Ok(mut map) = coord_ref.workers.write()
                            && let Some(slot) = map.get_mut(&reader_peer_id)
                        {
                            slot.inventory = inv;
                        }
                        reader_inv_ready.notify_waiters();
                        coord_ref.queue_notify.notify_waiters();
                    }
                    WireMessage::Waiting(mut wait) => {
                        if wait
                            .node_id
                            .as_deref()
                            .is_some_and(|id| id != reader_peer_id)
                        {
                            wait.node_id = Some(reader_peer_id.clone());
                        }
                        let req_id = wait.request_id.clone();
                        coord_ref.emit_waiting(wait.clone());
                        let sender = reader_pending
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&req_id).cloned());
                        if let Some(tx) = sender {
                            let _ = tx.try_send(WireMessage::Waiting(wait));
                        }
                    }
                    WireMessage::Pong {
                        seq,
                        echoed_unix_ms,
                    } => {
                        if let Some(rtt) = reader_hb_state.on_pong(seq, echoed_unix_ms) {
                            coord_ref.metrics.record_passive_rtt(&reader_peer_id, rtt);
                            if let Ok(mut map) = coord_ref.workers.write()
                                && let Some(slot) = map.get_mut(&reader_peer_id)
                            {
                                slot.metrics.record_rtt_ms(rtt);
                            }
                        }
                    }
                    WireMessage::NetBenchReady(ref r) => {
                        let id = r.bench_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &id,
                            msg,
                            false,
                        );
                    }
                    WireMessage::NetBenchProbeAck(ref a) => {
                        let id = a.bench_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &id,
                            msg,
                            false,
                        );
                    }
                    WireMessage::NetBenchWindowAck(ref a) => {
                        let id = a.bench_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &id,
                            msg,
                            false,
                        );
                    }
                    WireMessage::NetBenchResult(ref r) => {
                        let id = r.bench_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &id,
                            msg,
                            true,
                        );
                    }
                    WireMessage::InferenceResponseStart(ref s) => {
                        let req_id = s.request_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &req_id,
                            msg,
                            false,
                        );
                    }
                    WireMessage::InferenceChunk(ref c) => {
                        let req_id = c.request_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &req_id,
                            msg,
                            false,
                        );
                    }
                    WireMessage::InferenceEnd(ref e) => {
                        let req_id = e.request_id.clone();
                        route_pending_nonblocking(
                            &reader_pending,
                            &reader_outbound_tx,
                            &req_id,
                            msg,
                            true,
                        );
                    }
                    WireMessage::Error(ref err) => {
                        if let Some(req_id) = err.request_id.clone() {
                            route_pending_nonblocking(
                                &reader_pending,
                                &reader_outbound_tx,
                                &req_id,
                                msg,
                                true,
                            );
                        }
                    }
                    _ => {}
                }
            }

            // Symmetric disconnect cleanup: clear pending, mark offline, and abort sibling tasks.
            reader_alive.store(false, Ordering::Release);
            if let Ok(mut map) = reader_pending.lock() {
                map.clear();
            }
            if let Some(coord_ref) = weak_coord.upgrade() {
                coord_ref.mark_link_offline_if_same(&reader_peer_id, &reader_alive);
            }
        });

        let heartbeat_task = spawn_link_heartbeat(
            Arc::downgrade(self),
            peer_id.clone(),
            outbound_tx.clone(),
            Arc::clone(&alive),
            Arc::clone(&hb_state),
            self.coord_config.heartbeat.clone(),
        );

        let link = Arc::new(RemoteWorkerLink {
            outbound_tx,
            pending,
            alive,
            hb_state,
            reader_task,
            writer_task,
            heartbeat_task,
        });

        let placeholder_inv = WorkerInventory {
            node_id: peer_id.clone(),
            state: NodeRuntimeState::Loading,
            in_flight: 0,
            models: Vec::new(),
            hw_profile: None,
        };

        let stale_link_to_disconnect = {
            let mut map = self.workers.write().map_err(|_| {
                link.disconnect();
                NetError::Io("coordinator worker map lock poisoned".to_owned())
            })?;

            // Guard against revocation racing with session registration.
            if self.peers.is_fail_closed() {
                link.disconnect();
                return Err(NetError::TrustStoreFailClosed);
            }
            if let Ok(Some(stored)) = self.peers.get_peer(&peer_id)
                && (stored.status != PeerStatus::Active || stored.role != PeerRole::Worker)
            {
                link.disconnect();
                return Err(NetError::PeerRevoked { node_id: peer_id });
            }

            let (metrics, in_flight_local, old_link) = if let Some(existing) = map.get(&peer_id) {
                let mut m = existing.metrics.clone();
                m.record_success();
                let old = match existing.backend {
                    WorkerBackend::Remote(ref l) if !Arc::ptr_eq(l, &link) => Some(Arc::clone(l)),
                    _ => None,
                };
                // Give a newly registered session its own in_flight counter so any draining
                // permits from a previous revoked/reconnected incarnation cannot underflow it.
                (m, Arc::new(AtomicUsize::new(0)), old)
            } else {
                (NodeMetrics::default(), Arc::new(AtomicUsize::new(0)), None)
            };

            map.insert(
                peer_id.clone(),
                WorkerSlot {
                    backend: WorkerBackend::Remote(link),
                    display_name: peer_name,
                    inventory: placeholder_inv,
                    metrics,
                    in_flight_local,
                },
            );
            old_link
        };
        if let Some(old_link) = stale_link_to_disconnect {
            old_link.disconnect();
        }

        // Wait briefly for the Worker's initial pushed InventoryUpdate.
        let _ = timeout(INITIAL_INVENTORY_WAIT, inv_ready.notified()).await;
        Ok(peer_id)
    }

    /// Spawns a background task that reconciles revoked peers out of active routing slots and
    /// concurrently reconnects offline active Workers with a known `last_lan_addr`.
    pub fn spawn_peer_connector(
        self: &Arc<Self>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let coord = Arc::clone(self);
        let interval = coord
            .coord_config
            .reconnect_interval
            .max(Duration::from_millis(200));

        tokio::spawn(async move {
            let mut in_flight: JoinSet<String> = JoinSet::new();
            let mut connecting: HashSet<String> = HashSet::new();
            let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_PEER_RECONNECTS));
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }

                // 0. Reload paired_peers.json if externally modified on disk (e.g. headless CLI
                // `peers revoke`) and terminate any inbound/outbound sessions for newly revoked peers.
                if let Ok(newly_inactive) = coord.peers.reload_from_disk_if_changed() {
                    for node_id in newly_inactive {
                        let _ = coord.evict_remote_worker(&node_id);
                        let _ = coord.terminate_inbound_peer_sessions(&node_id);
                    }
                }

                // 1. Reconcile active remote slots against PeerStore so external revocations take effect.
                match coord.peers.list_peers() {
                    Ok(peers) => {
                        let active_worker_ids: HashSet<String> = peers
                            .iter()
                            .filter(|p| {
                                p.role == PeerRole::Worker && p.status == PeerStatus::Active
                            })
                            .map(|p| p.node_id.clone())
                            .collect();
                        let stale_ids: Vec<String> = coord
                            .workers
                            .read()
                            .map(|map| {
                                map.iter()
                                    .filter(|(id, slot)| {
                                        matches!(slot.backend, WorkerBackend::Remote(_))
                                            && !active_worker_ids.contains(id.as_str())
                                    })
                                    .map(|(id, _)| id.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for stale_id in stale_ids {
                            if coord.evict_remote_worker(&stale_id) {
                                tracing::info!(
                                    node_id = %stale_id,
                                    "evicted remote worker slot no longer active in PeerStore"
                                );
                            }
                        }

                        // 2. Spawn bounded concurrent reconnects for offline active Workers.
                        for peer in peers {
                            if peer.role != PeerRole::Worker || peer.status != PeerStatus::Active {
                                continue;
                            }
                            let Some(addr_str) = peer.last_lan_addr.as_deref() else {
                                continue;
                            };
                            let Ok(addr) = addr_str.parse::<SocketAddr>() else {
                                continue;
                            };
                            if connecting.contains(&peer.node_id) {
                                continue;
                            }
                            let already_alive = coord
                                .workers
                                .read()
                                .ok()
                                .and_then(|map| {
                                    map.get(&peer.node_id).map(|s| s.backend.is_alive())
                                })
                                .unwrap_or(false);
                            if !already_alive {
                                let peer_id = peer.node_id.clone();
                                connecting.insert(peer_id.clone());
                                let c = Arc::clone(&coord);
                                let sem_ref = Arc::clone(&sem);
                                in_flight.spawn(async move {
                                    let Ok(_permit) = sem_ref.acquire_owned().await else {
                                        return peer_id;
                                    };
                                    let still_active = matches!(
                                        c.peers.get_peer(&peer_id),
                                        Ok(Some(ref p))
                                            if p.role == PeerRole::Worker
                                                && p.status == PeerStatus::Active
                                    );
                                    let now_alive = c
                                        .workers
                                        .read()
                                        .ok()
                                        .and_then(|map| {
                                            map.get(&peer_id).map(|s| s.backend.is_alive())
                                        })
                                        .unwrap_or(false);
                                    if still_active
                                        && !now_alive
                                        && let Err(err) = c.connect_remote_worker(addr).await
                                    {
                                        tracing::debug!(
                                            node_id = %peer_id,
                                            %addr,
                                            error = %err,
                                            "background worker reconnect attempt failed"
                                        );
                                    }
                                    peer_id
                                });
                            }
                        }
                    }
                    Err(_) => {
                        // Trust store failed closed: disconnect all active remote Worker slots.
                        let remote_ids: Vec<String> = coord
                            .workers
                            .read()
                            .map(|map| {
                                map.iter()
                                    .filter(|(_, slot)| {
                                        matches!(slot.backend, WorkerBackend::Remote(_))
                                    })
                                    .map(|(id, _)| id.clone())
                                    .collect()
                            })
                            .unwrap_or_default();
                        for id in remote_ids {
                            coord.evict_remote_worker(&id);
                        }
                    }
                }

                // Wait until next tick, completion of an in-flight reconnect, or shutdown.
                loop {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                in_flight.abort_all();
                                return;
                            }
                        }
                        Some(joined) = in_flight.join_next(), if !in_flight.is_empty() => {
                            match joined {
                                Ok(peer_id) => {
                                    connecting.remove(&peer_id);
                                }
                                Err(_) => {
                                    // Clear stale set entries only if a task panicked/aborted unexpectedly.
                                    if in_flight.is_empty() {
                                        connecting.clear();
                                    }
                                }
                            }
                        }
                        _ = ticker.tick() => {
                            break;
                        }
                    }
                }
            }

            in_flight.abort_all();
        })
    }

    /// Manually pauses or resumes acceptance of new inference requests on a connected Worker
    /// without altering `paired_peers.json` trust status.
    pub async fn set_node_paused(
        &self,
        node_id: &str,
        paused: bool,
    ) -> Result<NodeRuntimeState, NetError> {
        let backend = {
            let workers = self
                .workers
                .read()
                .map_err(|_| NetError::Io("coordinator worker map lock poisoned".to_owned()))?;
            let Some(slot) = workers.get(node_id) else {
                return Err(NetError::InvalidAddress(format!(
                    "worker '{node_id}' is not connected"
                )));
            };
            slot.backend.clone()
        };

        let new_state = match backend {
            WorkerBackend::Local(worker) => {
                worker.set_paused(paused);
                let fresh = worker.snapshot_inventory_cached();
                let st = fresh.state;
                if let Ok(mut workers) = self.workers.write()
                    && let Some(slot) = workers.get_mut(node_id)
                {
                    slot.inventory = fresh;
                }
                st
            }
            WorkerBackend::Remote(link) => {
                if !link.is_alive() {
                    return Err(NetError::ConnectionClosed);
                }
                timeout(
                    Duration::from_secs(2),
                    link.outbound_tx
                        .send(WireMessage::SetPaused(PauseControl { paused }).into()),
                )
                .await
                .map_err(|_| NetError::Timeout("sending SetPaused to worker timed out"))?
                .map_err(|_| NetError::ConnectionClosed)?;

                let mut st = if paused {
                    NodeRuntimeState::Paused
                } else {
                    NodeRuntimeState::Ready
                };
                if let Ok(mut workers) = self.workers.write()
                    && let Some(slot) = workers.get_mut(node_id)
                {
                    st = if paused {
                        NodeRuntimeState::Paused
                    } else if !slot.inventory.models.is_empty() {
                        NodeRuntimeState::Ready
                    } else {
                        NodeRuntimeState::Degraded
                    };
                    slot.inventory.state = st;
                }
                st
            }
        };

        self.queue_notify.notify_waiters();
        Ok(new_state)
    }
}
