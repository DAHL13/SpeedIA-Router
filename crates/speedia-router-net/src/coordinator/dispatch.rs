//! Request dispatch, bounded queueing, transparent pre-first-token failover, SSE streaming
//! with client cancellation propagation, and per-worker inference metrics recording.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde_json::Value;
use speedia_router_core::{
    ActivityOutcome, ActivityRecord, RequestShape, RoutingPlan, apply_agent_policy_to_chat_body,
    compute_tokens_per_sec, count_sse_chunk_tokens, estimate_buffered_completion_tokens,
    now_unix_ms,
};
use speedia_router_protocol::{
    ApiAgentV1, CancelReason, InferenceKind, InferenceRequest, MAX_INFERENCE_BODY_BYTES,
    NodeRuntimeState, ProtocolError, RouterConfigV1, WaitingReason, WaitingStatus, WireErrorCode,
    WireMessage,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::session::RemoteWorkerLink;
use super::{
    Coordinator, CoordinatorError, CoordinatorExecution, MAX_OPENAI_RESPONSE_BYTES, WorkerBackend,
};

struct WorkerInFlightPermit {
    coordinator: Arc<Coordinator>,
    counter: Arc<AtomicUsize>,
}

impl Drop for WorkerInFlightPermit {
    fn drop(&mut self) {
        let mut cur = self.counter.load(Ordering::Acquire);
        while cur > 0 {
            match self.counter.compare_exchange_weak(
                cur,
                cur - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }
        self.coordinator.queue_notify.notify_waiters();
        let _ = self.coordinator.nodes_changed_tx.send(());
    }
}

struct QueueWaitGuard {
    coordinator: Arc<Coordinator>,
    node_id: Option<String>,
}

impl Drop for QueueWaitGuard {
    fn drop(&mut self) {
        self.coordinator
            .queued_requests
            .fetch_sub(1, Ordering::AcqRel);
        if let Some(ref node_id) = self.node_id {
            self.coordinator.metrics.decrement_queued(node_id);
        }
        self.coordinator.queue_notify.notify_waiters();
    }
}

enum DispatchHandle {
    Remote {
        link: Arc<RemoteWorkerLink>,
        request_id: String,
        rx: mpsc::Receiver<WireMessage>,
        completed: bool,
    },
    Local {
        cancel_tx: watch::Sender<bool>,
        rx: mpsc::Receiver<WireMessage>,
        task: JoinHandle<()>,
    },
}

impl DispatchHandle {
    async fn recv(&mut self) -> Option<WireMessage> {
        match self {
            Self::Remote { rx, .. } | Self::Local { rx, .. } => rx.recv().await,
        }
    }

    fn cancel_and_cleanup(&mut self, reason: CancelReason) {
        match self {
            Self::Remote {
                link,
                request_id,
                completed,
                ..
            } => {
                *completed = true;
                link.unregister_pending(request_id);
                link.send_cancel_best_effort(request_id, reason);
            }
            Self::Local { cancel_tx, .. } => {
                let _ = cancel_tx.send(true);
            }
        }
    }

    fn unregister_only(&mut self) {
        if let Self::Remote {
            link,
            request_id,
            completed,
            ..
        } = self
        {
            *completed = true;
            link.unregister_pending(request_id);
        }
    }
}

impl Drop for DispatchHandle {
    fn drop(&mut self) {
        match self {
            Self::Remote {
                link,
                request_id,
                completed,
                ..
            } => {
                if !*completed {
                    link.send_cancel_best_effort(request_id, CancelReason::ClientDisconnected);
                }
                link.unregister_pending(request_id);
            }
            Self::Local {
                cancel_tx, task, ..
            } => {
                let _ = cancel_tx.send(true);
                task.abort();
            }
        }
    }
}

impl Coordinator {
    fn try_acquire_worker_slot(
        self: &Arc<Self>,
        node_id: &str,
        max_in_flight: u16,
    ) -> Option<(WorkerBackend, WorkerInFlightPermit)> {
        let mut workers = self.workers.write().ok()?;
        let slot = workers.get_mut(node_id)?;
        if !slot.backend.is_alive() {
            return None;
        }
        // Mutual exclusion (C2): never dispatch inference onto a Worker running an active bench.
        let bench_active = match slot.backend {
            WorkerBackend::Remote(ref link) => link.hb_state.bench_active.load(Ordering::Acquire),
            WorkerBackend::Local(ref worker) => worker.is_bench_active(),
        };
        if bench_active {
            return None;
        }
        if matches!(
            slot.inventory.state,
            NodeRuntimeState::Paused | NodeRuntimeState::Offline
        ) {
            return None;
        }
        let cap = usize::from(max_in_flight.max(1));
        let mut cur = slot.in_flight_local.load(Ordering::Acquire);
        loop {
            if cur >= cap {
                return None;
            }
            match slot.in_flight_local.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => cur = next,
            }
        }
        let backend = slot.backend.clone();
        let counter = Arc::clone(&slot.in_flight_local);
        drop(workers);
        let _ = self.nodes_changed_tx.send(());
        Some((
            backend,
            WorkerInFlightPermit {
                coordinator: Arc::clone(self),
                counter,
            },
        ))
    }

    fn record_worker_success(&self, node_id: &str, ttft_ms: f64) {
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_success();
            slot.metrics.record_ttft_ms(ttft_ms);
        }
    }

    fn record_worker_tps(&self, node_id: &str, tps: f64) {
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_tokens_per_sec(tps);
        }
    }

    fn record_worker_failure(&self, node_id: &str, now_ms: u64) {
        self.metrics.record_node_outcome(node_id, false);
        if let Ok(mut workers) = self.workers.write()
            && let Some(slot) = workers.get_mut(node_id)
        {
            slot.metrics.record_failure(now_ms);
        }
    }

    async fn dispatch_to_backend(
        &self,
        backend: WorkerBackend,
        req: InferenceRequest,
    ) -> Result<DispatchHandle, String> {
        let request_id = req.request_id.clone();
        match backend {
            WorkerBackend::Remote(link) => {
                if !link.is_alive() {
                    return Err("remote worker link is closed".to_owned());
                }
                let (tx, rx) = mpsc::channel::<WireMessage>(64);
                if let Ok(mut map) = link.pending.lock() {
                    map.insert(request_id.clone(), tx);
                }
                // Construct DispatchHandle BEFORE awaiting outbound_tx.send so cancellation
                // during backpressure still cleans up `pending` via Drop.
                let mut handle = DispatchHandle::Remote {
                    link: Arc::clone(&link),
                    request_id: request_id.clone(),
                    rx,
                    completed: true,
                };
                if let Err(err) = link
                    .outbound_tx
                    .send(WireMessage::InferenceRequest(req).into())
                    .await
                {
                    handle.unregister_only();
                    return Err(format!("failed to send request over mTLS: {err}"));
                }
                if let DispatchHandle::Remote {
                    ref mut completed, ..
                } = handle
                {
                    *completed = false;
                }
                Ok(handle)
            }
            WorkerBackend::Local(worker) => {
                let (cancel_tx, cancel_rx) = watch::channel(false);
                let (tx, rx) = mpsc::channel::<WireMessage>(64);
                let task = tokio::spawn(async move {
                    worker.execute_local_inference(req, cancel_rx, tx).await;
                });
                Ok(DispatchHandle::Local {
                    cancel_tx,
                    rx,
                    task,
                })
            }
        }
    }

    /// Executes `POST /v1/chat/completions` with routing, agent policy clamping, queueing,
    /// transparent pre-first-token failover, clean mid-stream SSE error closure, and cancel hook.
    pub async fn execute_chat(
        self: &Arc<Self>,
        mut body: Value,
        agent: Option<&ApiAgentV1>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        if !body.is_object() {
            return Err(CoordinatorError::BadRequest(
                "request body must be a JSON object".to_owned(),
            ));
        }

        let pinned_model = agent.and_then(|a| apply_agent_policy_to_chat_body(&mut body, a));
        let requested_model = pinned_model.unwrap_or_else(|| {
            body.get("model")
                .and_then(Value::as_str)
                .unwrap_or("auto")
                .to_owned()
        });
        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

        let salt = self
            .routing
            .lock()
            .map(|r| *r.conversation_salt())
            .unwrap_or([0_u8; 32]);
        let shape = RequestShape::from_chat_json(&body, &salt);
        let cfg = self.router_config();
        let nodes = self.snapshot_nodes();
        let now_ms = now_unix_ms();

        let plan = {
            let mut routing = self.routing.lock().map_err(|_| {
                CoordinatorError::UpstreamUnavailable("routing engine lock poisoned".to_owned())
            })?;
            routing.plan_chat(&cfg, &nodes, &requested_model, &shape, now_ms)?
        };

        let agent_id = agent.map(|a| a.id.clone());
        let result = self
            .execute_plan(
                InferenceKind::ChatCompletions,
                body,
                stream,
                &cfg,
                plan,
                shape.conversation_key,
                agent_id,
            )
            .await;

        if let Some(a) = agent {
            let _ = self
                .agents
                .record_request(&a.id, result.is_err(), now_unix_ms(), false);
            let _ = self.nodes_changed_tx.send(());
        }
        result
    }

    /// Executes `POST /v1/embeddings` routed to the best active embeddings-capable node.
    pub async fn execute_embeddings(
        self: &Arc<Self>,
        body: Value,
        agent: Option<&ApiAgentV1>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        if !body.is_object() {
            return Err(CoordinatorError::BadRequest(
                "request body must be a JSON object".to_owned(),
            ));
        }
        let requested_model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_owned();
        let cfg = self.router_config();
        let nodes = self.snapshot_nodes();
        let now_ms = now_unix_ms();

        let plan = {
            let routing = self.routing.lock().map_err(|_| {
                CoordinatorError::UpstreamUnavailable("routing engine lock poisoned".to_owned())
            })?;
            routing.plan_embeddings(&cfg, &nodes, &requested_model, now_ms)?
        };

        let agent_id = agent.map(|a| a.id.clone());
        let result = self
            .execute_plan(
                InferenceKind::Embeddings,
                body,
                false,
                &cfg,
                plan,
                None,
                agent_id,
            )
            .await;

        if let Some(a) = agent {
            let _ = self
                .agents
                .record_request(&a.id, result.is_err(), now_unix_ms(), false);
            let _ = self.nodes_changed_tx.send(());
        }
        result
    }

    async fn acquire_any_candidate(
        self: &Arc<Self>,
        request_id: &str,
        candidates: &[speedia_router_core::RouteCandidate],
        start_idx: usize,
        max_in_flight: u16,
        max_queue_depth: u16,
    ) -> Result<(usize, WorkerBackend, WorkerInFlightPermit), CoordinatorError> {
        // Fast path: pick the first candidate with an available slot.
        for (idx, cand) in candidates.iter().enumerate().skip(start_idx) {
            if let Some((backend, permit)) =
                self.try_acquire_worker_slot(&cand.node_id, max_in_flight)
            {
                return Ok((idx, backend, permit));
            }
        }

        // Bounded queue wait path.
        let max_q = usize::from(max_queue_depth);
        if max_q == 0 {
            return Err(CoordinatorError::Busy);
        }
        let prev = self.queued_requests.fetch_add(1, Ordering::AcqRel);
        if prev >= max_q {
            self.queued_requests.fetch_sub(1, Ordering::AcqRel);
            return Err(CoordinatorError::Busy);
        }
        let queued_node_id = candidates.get(start_idx).map(|c| c.node_id.clone());
        if let Some(ref node_id) = queued_node_id {
            self.metrics.increment_queued(node_id);
        }
        let _queue_guard = QueueWaitGuard {
            coordinator: Arc::clone(self),
            node_id: queued_node_id.clone(),
        };
        let queue_pos = u16::try_from(prev.saturating_add(1)).unwrap_or(u16::MAX);
        self.emit_waiting(WaitingStatus {
            request_id: request_id.to_owned(),
            reason: WaitingReason::Queued,
            node_id: queued_node_id,
            queue_position: Some(queue_pos),
            elapsed_ms: Some(0),
        });

        let wait_started = Instant::now();
        let deadline = wait_started + self.coord_config.queue_wait_timeout;
        loop {
            // Register and enable the notification BEFORE checking slots to prevent lost wakeups (C4).
            let notified = self.queue_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            for (idx, cand) in candidates.iter().enumerate().skip(start_idx) {
                if let Some((backend, permit)) =
                    self.try_acquire_worker_slot(&cand.node_id, max_in_flight)
                {
                    return Ok((idx, backend, permit));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CoordinatorError::Busy);
            }
            let _ = timeout(remaining, notified).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_plan(
        self: &Arc<Self>,
        kind: InferenceKind,
        base_body: Value,
        stream: bool,
        cfg: &RouterConfigV1,
        plan: RoutingPlan,
        conversation_key: Option<[u8; 32]>,
        agent_id: Option<String>,
    ) -> Result<CoordinatorExecution, CoordinatorError> {
        let mut last_error = "no candidate attempted".to_owned();
        let mut tried = vec![false; plan.candidates.len()];
        let overall_req_id = self.next_request_id();
        let total_candidates = plan.candidates.len();

        for attempt in 0..total_candidates {
            // Find the next untried candidate index (with bounded queueing if all remaining are busy).
            let untried_candidates: Vec<_> = plan
                .candidates
                .iter()
                .enumerate()
                .filter(|(idx, _)| !tried[*idx])
                .map(|(_, c)| c.clone())
                .collect();
            if untried_candidates.is_empty() {
                break;
            }
            let (rel_idx, backend, permit) = self
                .acquire_any_candidate(
                    &overall_req_id,
                    &untried_candidates,
                    0,
                    cfg.max_in_flight_per_worker,
                    cfg.max_queue_depth,
                )
                .await?;

            // Map back to original plan index.
            let target_cand = &untried_candidates[rel_idx];
            if let Some(orig_idx) = plan.candidates.iter().enumerate().position(|(i, c)| {
                !tried[i] && c.node_id == target_cand.node_id && c.model_id == target_cand.model_id
            }) {
                tried[orig_idx] = true;
            }

            let attempt_req_id = if attempt == 0 {
                overall_req_id.clone()
            } else {
                self.emit_waiting(WaitingStatus {
                    request_id: overall_req_id.clone(),
                    reason: WaitingReason::FailoverRetry,
                    node_id: Some(target_cand.node_id.clone()),
                    queue_position: None,
                    elapsed_ms: Some(0),
                });
                format!("{overall_req_id}-r{attempt}")
            };

            let mut forward_body = base_body.clone();
            if let Some(obj) = forward_body.as_object_mut() {
                obj.insert(
                    "model".to_owned(),
                    Value::String(target_cand.model_id.clone()),
                );
            }
            let body_json = serde_json::to_string(&forward_body)
                .map_err(|err| CoordinatorError::BadRequest(format!("invalid JSON body: {err}")))?;
            if body_json.len() > MAX_INFERENCE_BODY_BYTES {
                return Err(CoordinatorError::PayloadTooLarge {
                    max_bytes: MAX_INFERENCE_BODY_BYTES,
                });
            }

            let wire_msg = WireMessage::InferenceRequest(InferenceRequest {
                request_id: attempt_req_id.clone(),
                engine: Some(target_cand.engine),
                model: target_cand.model_id.clone(),
                kind,
                stream,
                body_json,
            });

            // Pre-validate the fully JSON-escaped framed size BEFORE enqueuing on outbound_tx (C2).
            match wire_msg.validate_framed_size() {
                Ok(_) => {}
                Err(ProtocolError::PayloadTooLarge { max_bytes, .. }) => {
                    return Err(CoordinatorError::PayloadTooLarge { max_bytes });
                }
                Err(err) => {
                    return Err(CoordinatorError::BadRequest(format!(
                        "invalid inference request: {err}"
                    )));
                }
            }
            let WireMessage::InferenceRequest(wire_req) = wire_msg else {
                return Err(CoordinatorError::BadRequest(
                    "unexpected wire message variant".to_owned(),
                ));
            };

            let started = Instant::now();
            let mut handle = match self.dispatch_to_backend(backend, wire_req).await {
                Ok(h) => h,
                Err(err) => {
                    self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                    last_error = err;
                    continue;
                }
            };

            if stream {
                match self
                    .await_first_stream_chunk(
                        &mut handle,
                        &attempt_req_id,
                        &target_cand.node_id,
                        &target_cand.model_id,
                        started,
                    )
                    .await
                {
                    Ok(StreamCommit::Sse {
                        status,
                        content_type,
                        first_chunk,
                        already_ended,
                    }) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let first_token_at = Instant::now();
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if let Some(key) = conversation_key
                            && let Ok(mut routing) = self.routing.lock()
                        {
                            routing.record_affinity(
                                key,
                                &target_cand.node_id,
                                &target_cand.model_id,
                                plan.weight,
                                now_unix_ms(),
                            );
                        }

                        let (out_tx, out_rx) = mpsc::channel::<Bytes>(32);
                        let (cancel_tx, mut cancel_rx) = watch::channel(false);
                        let chunk_timeout = self.coord_config.stream_chunk_timeout;
                        let req_id_log = attempt_req_id.clone();
                        let coord_for_metrics = Arc::clone(self);
                        let node_id_metrics = target_cand.node_id.clone();
                        let model_id_metrics = target_cand.model_id.clone();
                        let agent_id_metrics = agent_id.clone();

                        tokio::spawn(async move {
                            let _permit = permit;
                            let mut delta_tokens = 0_u64;
                            let mut usage_tokens = None;

                            if let Some(chunk) = first_chunk {
                                let stats = count_sse_chunk_tokens(&chunk);
                                delta_tokens = delta_tokens.saturating_add(stats.delta_events);
                                if let Some(u) = stats.usage_completion_tokens {
                                    usage_tokens = Some(u);
                                }
                                if !send_downstream_bounded(
                                    &out_tx,
                                    Bytes::from(chunk),
                                    &mut cancel_rx,
                                    chunk_timeout,
                                )
                                .await
                                {
                                    handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                                    coord_for_metrics.metrics.record_activity(ActivityRecord {
                                        timestamp_unix_ms: now_unix_ms(),
                                        agent_id: agent_id_metrics,
                                        node_id: node_id_metrics,
                                        model: model_id_metrics,
                                        ttft_ms: Some(ttft_ms),
                                        tokens_per_sec: None,
                                        status: ActivityOutcome::Cancelled,
                                    });
                                    return;
                                }
                            }
                            if already_ended {
                                handle.unregister_only();
                                let total_tokens = usage_tokens.unwrap_or(delta_tokens);
                                let tps = compute_tokens_per_sec(
                                    total_tokens,
                                    started.elapsed().as_secs_f64(),
                                );
                                if let Some(rate) = tps {
                                    coord_for_metrics.record_worker_tps(&node_id_metrics, rate);
                                }
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, true);
                                coord_for_metrics.metrics.record_activity(ActivityRecord {
                                    timestamp_unix_ms: now_unix_ms(),
                                    agent_id: agent_id_metrics,
                                    node_id: node_id_metrics,
                                    model: model_id_metrics,
                                    ttft_ms: Some(ttft_ms),
                                    tokens_per_sec: tps,
                                    status: ActivityOutcome::Ok,
                                });
                                return;
                            }
                            let stream_stats = pump_remaining_sse(
                                handle,
                                out_tx,
                                cancel_rx,
                                chunk_timeout,
                                &req_id_log,
                                delta_tokens,
                                usage_tokens,
                            )
                            .await;
                            let elapsed_secs = first_token_at
                                .elapsed()
                                .as_secs_f64()
                                .max(started.elapsed().as_secs_f64() * 0.1);
                            let total_tokens = stream_stats
                                .usage_tokens
                                .unwrap_or(stream_stats.delta_tokens);
                            let tps = compute_tokens_per_sec(total_tokens, elapsed_secs);
                            if stream_stats.outcome == ActivityOutcome::Ok {
                                if let Some(rate) = tps {
                                    coord_for_metrics.record_worker_tps(&node_id_metrics, rate);
                                }
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, true);
                            } else if stream_stats.outcome == ActivityOutcome::Error {
                                coord_for_metrics
                                    .metrics
                                    .record_node_outcome(&node_id_metrics, false);
                            }
                            coord_for_metrics.metrics.record_activity(ActivityRecord {
                                timestamp_unix_ms: now_unix_ms(),
                                agent_id: agent_id_metrics,
                                node_id: node_id_metrics,
                                model: model_id_metrics,
                                ttft_ms: Some(ttft_ms),
                                tokens_per_sec: tps,
                                status: stream_stats.outcome,
                            });
                        });

                        return Ok(CoordinatorExecution::Stream {
                            status,
                            content_type,
                            rx: out_rx,
                            cancel_tx,
                        });
                    }
                    Ok(StreamCommit::NonStreamBuffered {
                        status,
                        content_type,
                        body,
                    }) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let tokens = estimate_buffered_completion_tokens(&body).unwrap_or(0);
                        let tps = compute_tokens_per_sec(tokens, started.elapsed().as_secs_f64());
                        let ok = status < 400;
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if ok && let Some(rate) = tps {
                            self.record_worker_tps(&target_cand.node_id, rate);
                        }
                        self.metrics.record_node_outcome(&target_cand.node_id, ok);
                        self.metrics.record_activity(ActivityRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            agent_id: agent_id.clone(),
                            node_id: target_cand.node_id.clone(),
                            model: target_cand.model_id.clone(),
                            ttft_ms: Some(ttft_ms),
                            tokens_per_sec: tps,
                            status: if ok {
                                ActivityOutcome::Ok
                            } else {
                                ActivityOutcome::Error
                            },
                        });
                        handle.unregister_only();
                        return Ok(CoordinatorExecution::Buffered {
                            status,
                            content_type,
                            body,
                        });
                    }
                    Err(AttemptFailure::Retryable(reason)) => {
                        handle.cancel_and_cleanup(CancelReason::Failover);
                        self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                        last_error = reason;
                        continue;
                    }
                    Err(AttemptFailure::FatalStatus { status, message }) => {
                        handle.unregister_only();
                        return Err(CoordinatorError::UpstreamStatus { status, message });
                    }
                }
            } else {
                match self
                    .collect_buffered_response(&mut handle, &target_cand.node_id, started)
                    .await
                {
                    Ok((status, content_type, bytes)) => {
                        let ttft_ms = started.elapsed().as_secs_f64() * 1_000.0;
                        let tokens = estimate_buffered_completion_tokens(&bytes).unwrap_or(0);
                        let tps = compute_tokens_per_sec(tokens, started.elapsed().as_secs_f64());
                        let ok = status < 400;
                        self.record_worker_success(&target_cand.node_id, ttft_ms);
                        if ok && let Some(rate) = tps {
                            self.record_worker_tps(&target_cand.node_id, rate);
                        }
                        self.metrics.record_node_outcome(&target_cand.node_id, ok);
                        self.metrics.record_activity(ActivityRecord {
                            timestamp_unix_ms: now_unix_ms(),
                            agent_id: agent_id.clone(),
                            node_id: target_cand.node_id.clone(),
                            model: target_cand.model_id.clone(),
                            ttft_ms: Some(ttft_ms),
                            tokens_per_sec: tps,
                            status: if ok {
                                ActivityOutcome::Ok
                            } else {
                                ActivityOutcome::Error
                            },
                        });
                        if let Some(key) = conversation_key
                            && let Ok(mut routing) = self.routing.lock()
                        {
                            routing.record_affinity(
                                key,
                                &target_cand.node_id,
                                &target_cand.model_id,
                                plan.weight,
                                now_unix_ms(),
                            );
                        }
                        handle.unregister_only();
                        return Ok(CoordinatorExecution::Buffered {
                            status,
                            content_type,
                            body: bytes,
                        });
                    }
                    Err(AttemptFailure::Retryable(reason)) => {
                        handle.cancel_and_cleanup(CancelReason::Failover);
                        self.record_worker_failure(&target_cand.node_id, now_unix_ms());
                        last_error = reason;
                        continue;
                    }
                    Err(AttemptFailure::FatalStatus { status, message }) => {
                        handle.unregister_only();
                        return Err(CoordinatorError::UpstreamStatus { status, message });
                    }
                }
            }
        }

        Err(CoordinatorError::UpstreamUnavailable(last_error))
    }

    async fn await_first_stream_chunk(
        &self,
        handle: &mut DispatchHandle,
        _request_id: &str,
        node_id: &str,
        _model_id: &str,
        started: Instant,
    ) -> Result<StreamCommit, AttemptFailure> {
        let deadline = started + self.coord_config.first_token_timeout;
        let mut resp_start: Option<(u16, String, bool)> = None;
        let mut non_stream_buf = Vec::new();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(AttemptFailure::Retryable(format!(
                    "worker '{node_id}' timed out before first token"
                )));
            }
            let next = match timeout(remaining, handle.recv()).await {
                Ok(Some(msg)) => msg,
                Ok(None) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' disconnected before first token"
                    )));
                }
                Err(_) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' timed out before first token"
                    )));
                }
            };

            match next {
                WireMessage::Waiting(wait) => {
                    self.emit_waiting(wait);
                }
                WireMessage::InferenceResponseStart(start) => {
                    if start.status >= 500 {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' returned HTTP {}",
                            start.status
                        )));
                    }
                    resp_start = Some((start.status, start.content_type, start.is_stream));
                }
                WireMessage::InferenceChunk(chunk) => {
                    let Some((status, content_type, is_stream)) = resp_start.clone() else {
                        return Err(AttemptFailure::Retryable(
                            "worker sent InferenceChunk before InferenceResponseStart".to_owned(),
                        ));
                    };
                    if is_stream && status < 400 {
                        return Ok(StreamCommit::Sse {
                            status,
                            content_type,
                            first_chunk: Some(chunk.data),
                            already_ended: false,
                        });
                    }
                    if non_stream_buf.len().saturating_add(chunk.data.len())
                        > MAX_OPENAI_RESPONSE_BYTES
                    {
                        return Err(AttemptFailure::FatalStatus {
                            status: 502,
                            message: "Upstream worker response exceeded maximum size".to_owned(),
                        });
                    }
                    non_stream_buf.extend_from_slice(chunk.data.as_bytes());
                }
                WireMessage::InferenceEnd(_) => {
                    let Some((status, content_type, is_stream)) = resp_start else {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' ended request before response headers"
                        )));
                    };
                    if is_stream && status < 400 {
                        return Ok(StreamCommit::Sse {
                            status,
                            content_type,
                            first_chunk: None,
                            already_ended: true,
                        });
                    }
                    return Ok(StreamCommit::NonStreamBuffered {
                        status,
                        content_type,
                        body: Bytes::from(non_stream_buf),
                    });
                }
                WireMessage::Error(err) => {
                    if err.retryable
                        || matches!(
                            err.code,
                            WireErrorCode::WorkerPaused
                                | WireErrorCode::WorkerBusy
                                | WireErrorCode::Timeout
                                | WireErrorCode::ModelNotFound
                                | WireErrorCode::InternalError
                        )
                    {
                        return Err(AttemptFailure::Retryable(err.message));
                    }
                    let status = match err.code {
                        WireErrorCode::ToolsUnsupported => 400,
                        WireErrorCode::Unauthorized | WireErrorCode::PeerRevoked => 401,
                        WireErrorCode::PayloadTooLarge => 413,
                        _ => 502,
                    };
                    return Err(AttemptFailure::FatalStatus {
                        status,
                        message: err.message,
                    });
                }
                _ => {}
            }
        }
    }

    async fn collect_buffered_response(
        &self,
        handle: &mut DispatchHandle,
        node_id: &str,
        started: Instant,
    ) -> Result<(u16, String, Bytes), AttemptFailure> {
        let first_deadline = started + self.coord_config.first_token_timeout;
        let mut resp_start: Option<(u16, String)> = None;
        let mut buf = Vec::new();

        loop {
            let wait_dur = if resp_start.is_none() {
                first_deadline.saturating_duration_since(Instant::now())
            } else {
                self.coord_config.stream_chunk_timeout
            };
            if wait_dur.is_zero() {
                return Err(AttemptFailure::Retryable(format!(
                    "worker '{node_id}' timed out before response"
                )));
            }
            let next = match timeout(wait_dur, handle.recv()).await {
                Ok(Some(msg)) => msg,
                Ok(None) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' disconnected before completing response"
                    )));
                }
                Err(_) => {
                    return Err(AttemptFailure::Retryable(format!(
                        "worker '{node_id}' timed out during response"
                    )));
                }
            };

            match next {
                WireMessage::Waiting(wait) => self.emit_waiting(wait),
                WireMessage::InferenceResponseStart(start) => {
                    if start.status >= 500 {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' returned HTTP {}",
                            start.status
                        )));
                    }
                    resp_start = Some((start.status, start.content_type));
                }
                WireMessage::InferenceChunk(chunk) => {
                    if buf.len().saturating_add(chunk.data.len()) > MAX_OPENAI_RESPONSE_BYTES {
                        return Err(AttemptFailure::FatalStatus {
                            status: 502,
                            message: "Upstream worker response exceeded maximum size".to_owned(),
                        });
                    }
                    buf.extend_from_slice(chunk.data.as_bytes());
                }
                WireMessage::InferenceEnd(_) => {
                    let Some((status, content_type)) = resp_start else {
                        return Err(AttemptFailure::Retryable(format!(
                            "worker '{node_id}' ended response without headers"
                        )));
                    };
                    return Ok((status, content_type, Bytes::from(buf)));
                }
                WireMessage::Error(err) => {
                    if err.retryable
                        || matches!(
                            err.code,
                            WireErrorCode::WorkerPaused
                                | WireErrorCode::WorkerBusy
                                | WireErrorCode::Timeout
                                | WireErrorCode::ModelNotFound
                                | WireErrorCode::InternalError
                        )
                    {
                        return Err(AttemptFailure::Retryable(err.message));
                    }
                    let status = match err.code {
                        WireErrorCode::ToolsUnsupported => 400,
                        WireErrorCode::Unauthorized | WireErrorCode::PeerRevoked => 401,
                        WireErrorCode::PayloadTooLarge => 413,
                        _ => 502,
                    };
                    return Err(AttemptFailure::FatalStatus {
                        status,
                        message: err.message,
                    });
                }
                _ => {}
            }
        }
    }
}

enum StreamCommit {
    Sse {
        status: u16,
        content_type: String,
        first_chunk: Option<String>,
        already_ended: bool,
    },
    NonStreamBuffered {
        status: u16,
        content_type: String,
        body: Bytes,
    },
}

enum AttemptFailure {
    Retryable(String),
    FatalStatus { status: u16, message: String },
}

async fn wait_for_watch_true(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
        if *rx.borrow() {
            return;
        }
    }
}

fn format_mid_stream_sse_error(code: &str, message: &str) -> Bytes {
    let payload = serde_json::json!({
        "error": {
            "message": message,
            "type": "server_error",
            "code": code,
        }
    });
    Bytes::from(format!("event: error\ndata: {payload}\n\n"))
}

struct SseStreamStats {
    delta_tokens: u64,
    usage_tokens: Option<u64>,
    outcome: ActivityOutcome,
}

async fn send_downstream_bounded(
    out_tx: &mpsc::Sender<Bytes>,
    chunk: Bytes,
    cancel_rx: &mut watch::Receiver<bool>,
    send_timeout: Duration,
) -> bool {
    tokio::select! {
        biased;
        () = wait_for_watch_true(cancel_rx) => false,
        res = timeout(send_timeout, out_tx.send(chunk)) => matches!(res, Ok(Ok(()))),
    }
}

async fn pump_remaining_sse(
    mut handle: DispatchHandle,
    out_tx: mpsc::Sender<Bytes>,
    mut cancel_rx: watch::Receiver<bool>,
    chunk_timeout: Duration,
    request_id: &str,
    mut delta_tokens: u64,
    mut usage_tokens: Option<u64>,
) -> SseStreamStats {
    loop {
        tokio::select! {
            biased;
            () = wait_for_watch_true(&mut cancel_rx) => {
                tracing::debug!(request_id = %request_id, "client disconnected; sending Cancel to worker");
                handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                return SseStreamStats {
                    delta_tokens,
                    usage_tokens,
                    outcome: ActivityOutcome::Cancelled,
                };
            }
            () = out_tx.closed() => {
                tracing::debug!(request_id = %request_id, "downstream SSE channel closed; sending Cancel to worker");
                handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                return SseStreamStats {
                    delta_tokens,
                    usage_tokens,
                    outcome: ActivityOutcome::Cancelled,
                };
            }
            next = timeout(chunk_timeout, handle.recv()) => {
                match next {
                    Ok(Some(WireMessage::InferenceChunk(chunk))) => {
                        let stats = count_sse_chunk_tokens(&chunk.data);
                        delta_tokens = delta_tokens.saturating_add(stats.delta_events);
                        if let Some(u) = stats.usage_completion_tokens {
                            usage_tokens = Some(u);
                        }
                        if !send_downstream_bounded(
                            &out_tx,
                            Bytes::from(chunk.data),
                            &mut cancel_rx,
                            chunk_timeout,
                        )
                        .await
                        {
                            handle.cancel_and_cleanup(CancelReason::ClientDisconnected);
                            return SseStreamStats {
                                delta_tokens,
                                usage_tokens,
                                outcome: ActivityOutcome::Cancelled,
                            };
                        }
                    }
                    Ok(Some(WireMessage::InferenceEnd(end))) => {
                        handle.unregister_only();
                        let outcome = if end.cancelled {
                            let _ = send_downstream_bounded(
                                &out_tx,
                                format_mid_stream_sse_error(
                                    "upstream_cancelled",
                                    "Upstream worker cancelled the stream before completion",
                                ),
                                &mut cancel_rx,
                                Duration::from_secs(2),
                            )
                            .await;
                            ActivityOutcome::Cancelled
                        } else {
                            ActivityOutcome::Ok
                        };
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome,
                        };
                    }
                    Ok(Some(WireMessage::Error(err))) => {
                        handle.unregister_only();
                        let _ = send_downstream_bounded(
                            &out_tx,
                            format_mid_stream_sse_error(
                                "upstream_error",
                                &err.message,
                            ),
                            &mut cancel_rx,
                            Duration::from_secs(2),
                        )
                        .await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) => {
                        handle.unregister_only();
                        let _ = send_downstream_bounded(
                            &out_tx,
                            format_mid_stream_sse_error(
                                "upstream_disconnected",
                                "Upstream worker disconnected mid-stream",
                            ),
                            &mut cancel_rx,
                            Duration::from_secs(2),
                        )
                        .await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                    Err(_) => {
                        handle.cancel_and_cleanup(CancelReason::Timeout);
                        let _ = send_downstream_bounded(
                            &out_tx,
                            format_mid_stream_sse_error(
                                "upstream_timeout",
                                "Upstream worker timed out mid-stream",
                            ),
                            &mut cancel_rx,
                            Duration::from_secs(2),
                        )
                        .await;
                        return SseStreamStats {
                            delta_tokens,
                            usage_tokens,
                            outcome: ActivityOutcome::Error,
                        };
                    }
                }
            }
        }
    }
}
