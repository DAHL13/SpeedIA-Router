//! Server-sent events stream (`/api/v1/events`) for live local control UI updates.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};

use crate::local_api::routes::{HttpBody, LocalApiState, apply_security_headers};

const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);

pub(super) struct ActiveSseBody {
    rx: mpsc::Receiver<Bytes>,
    _guard: ActiveSseGuard,
}

struct ActiveSseGuard {
    counter: Arc<AtomicUsize>,
    stop_tx: watch::Sender<bool>,
}

impl Drop for ActiveSseGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
        let _ = self.stop_tx.send(true);
    }
}

impl Body for ActiveSseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.rx).poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub(super) fn format_sse_frame(event_name: &str, payload: &Value) -> Bytes {
    let json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_owned());
    Bytes::from(format!("event: {event_name}\ndata: {json}\n\n"))
}

pub(super) fn handle_events_sse(state: Arc<LocalApiState>) -> Response<HttpBody> {
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    state.active_sse_clients.fetch_add(1, Ordering::AcqRel);
    let guard = ActiveSseGuard {
        counter: Arc::clone(&state.active_sse_clients),
        stop_tx,
    };

    let mut waiting_rx = state.coordinator.subscribe_waiting();
    let mut nodes_changed_rx = state.coordinator.subscribe_nodes_changed();
    let mut event_rx = state.event_tx.subscribe();
    let mut generation_rx = state.auth.subscribe_generation();
    let initial_gen = *generation_rx.borrow();
    let mut shutdown_rx = state.shutdown_rx.clone();

    tokio::spawn(async move {
        if tx
            .try_send(format_sse_frame(
                "connected",
                &json!({ "ok": true, "generation": initial_gen }),
            ))
            .is_err()
        {
            return;
        }

        let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        keepalive.tick().await;

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                changed = generation_rx.changed() => {
                    if changed.is_err() || *generation_rx.borrow() != initial_gen {
                        // Hot token rotation invalidates every open SSE stream immediately.
                        break;
                    }
                }
                res = waiting_rx.recv() => {
                    match res {
                        Ok(wait_event) => {
                            let val = serde_json::to_value(&wait_event).unwrap_or(Value::Null);
                            if tx.try_send(format_sse_frame("waiting", &val)).is_err() {
                                // Evict stalled/disconnected SSE consumers immediately so rotation/shutdown never stall.
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                res = nodes_changed_rx.recv() => {
                    match res {
                        Ok(()) => {
                            if tx.try_send(format_sse_frame("nodes_changed", &json!({}))).is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                res = event_rx.recv() => {
                    match res {
                        Ok(ev) => {
                            if tx.try_send(format_sse_frame(&ev.kind, &ev.data)).is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    if tx.try_send(Bytes::from_static(b": keepalive\n\n")).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let body = ActiveSseBody { rx, _guard: guard };
    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CONNECTION, "close")
        .body(body.boxed())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed()));
    apply_security_headers(&mut resp);
    resp
}
