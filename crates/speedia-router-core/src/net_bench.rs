//! Honest LAN network benchmark classifier, RTT/jitter statistics, localizable explanations,
//! and D18-protected bounded persistence (`net_bench_history.json`, max 168 samples per node).

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::Serialize;
use speedia_router_protocol::{
    MAX_NET_BENCH_BYTES, MAX_NET_BENCH_NODES, MAX_NET_BENCH_SAMPLES_PER_NODE,
    NET_BENCH_SCHEMA_KIND, NET_BENCH_SCHEMA_V1, NET_BENCH_SCHEMA_VERSION, NetBenchHistoryV1,
    NetBenchSampleV1, NetVerdict, NetVerdictReason, NodeNetBenchHistoryV1, is_valid_node_id,
};

use crate::error::CoreError;
use crate::storage::{
    StateLoadOutcome, format_newer_schema_notice, load_versioned_json, path_label,
    save_versioned_json,
};

/// Minimum sustained encrypted throughput (Mbps) required for a `Green` verdict.
pub const GREEN_MIN_BANDWIDTH_MBPS: f64 = 800.0;

/// Exclusive upper bound on `rtt_p95_ms` required for a `Green` verdict.
pub const GREEN_MAX_RTT_P95_MS: f64 = 2.5;

/// Exclusive upper bound on `jitter_ms` required for a `Green` verdict.
pub const GREEN_MAX_JITTER_MS: f64 = 1.0;

/// Inclusive lower bound on `jitter_ms` that triggers a `Red` verdict.
pub const RED_MIN_JITTER_MS: f64 = 15.0;

/// Inclusive lower bound on `rtt_p95_ms` that triggers a `Red` verdict.
pub const RED_MIN_RTT_P95_MS: f64 = 50.0;

/// Input metrics fed into the pure LAN verdict classifier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetBenchInput {
    pub rtt_p50_ms: f64,
    pub rtt_p95_ms: f64,
    pub jitter_ms: f64,
    pub bandwidth_mbps: f64,
    pub lost_probes: u32,
    pub had_errors: bool,
}

/// Pure traffic-light decision emitted by [`classify_net_bench`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetBenchVerdictDecision {
    pub verdict: NetVerdict,
    pub reason: NetVerdictReason,
    pub phase2_eligible: bool,
}

/// Summary RTT statistics computed from sequential probe round-trip times in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RttStats {
    pub rtt_p50_ms: f64,
    pub rtt_p95_ms: f64,
    pub jitter_ms: f64,
}

/// Bilingual (`en` / `es`) human-readable explanation and recommended action for a verdict reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NetVerdictExplanation {
    pub i18n_key: &'static str,
    pub summary_en: &'static str,
    pub action_en: &'static str,
    pub summary_es: &'static str,
    pub action_es: &'static str,
}

fn is_valid_metric(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

/// Pure, deterministic traffic-light classifier implementing Section 6.3 thresholds.
///
/// Precedence:
/// 1. Any non-finite/negative metric, probe loss, or error -> `Red` (`PacketLossOrErrors`).
/// 2. `jitter_ms >= 15.0` -> `Red` (`HighJitter`).
/// 3. `rtt_p95_ms >= 50.0` -> `Red` (`HighLatency`).
/// 4. `bandwidth_mbps >= 800.0 && rtt_p95_ms < 2.5 && jitter_ms < 1.0` -> `Green` (`OptimalLan`, `phase2_eligible = true`).
/// 5. Otherwise -> `Yellow` (`WifiOrLimitedBandwidth`, `phase2_eligible = false`).
pub fn classify_net_bench(input: &NetBenchInput) -> NetBenchVerdictDecision {
    let all_valid = is_valid_metric(input.rtt_p50_ms)
        && is_valid_metric(input.rtt_p95_ms)
        && is_valid_metric(input.jitter_ms)
        && is_valid_metric(input.bandwidth_mbps);

    if !all_valid || input.lost_probes > 0 || input.had_errors {
        return NetBenchVerdictDecision {
            verdict: NetVerdict::Red,
            reason: NetVerdictReason::PacketLossOrErrors,
            phase2_eligible: false,
        };
    }

    if input.jitter_ms >= RED_MIN_JITTER_MS {
        return NetBenchVerdictDecision {
            verdict: NetVerdict::Red,
            reason: NetVerdictReason::HighJitter,
            phase2_eligible: false,
        };
    }

    if input.rtt_p95_ms >= RED_MIN_RTT_P95_MS {
        return NetBenchVerdictDecision {
            verdict: NetVerdict::Red,
            reason: NetVerdictReason::HighLatency,
            phase2_eligible: false,
        };
    }

    if input.bandwidth_mbps >= GREEN_MIN_BANDWIDTH_MBPS
        && input.rtt_p95_ms < GREEN_MAX_RTT_P95_MS
        && input.jitter_ms < GREEN_MAX_JITTER_MS
    {
        return NetBenchVerdictDecision {
            verdict: NetVerdict::Green,
            reason: NetVerdictReason::OptimalLan,
            phase2_eligible: true,
        };
    }

    NetBenchVerdictDecision {
        verdict: NetVerdict::Yellow,
        reason: NetVerdictReason::WifiOrLimitedBandwidth,
        phase2_eligible: false,
    }
}

/// Computes `p50`, `p95`, and mean consecutive-difference jitter from RTT probe samples (ms).
///
/// Returns `None` if there are no finite, non-negative samples. Guarantees `rtt_p95_ms >= rtt_p50_ms`.
pub fn compute_rtt_stats(samples_ms: &[f64]) -> Option<RttStats> {
    let valid: Vec<f64> = samples_ms
        .iter()
        .copied()
        .filter(|v| is_valid_metric(*v))
        .collect();
    if valid.is_empty() {
        return None;
    }

    let jitter_ms = if valid.len() < 2 {
        0.0
    } else {
        let total_diff: f64 = valid.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
        total_diff / (valid.len() - 1) as f64
    };

    let mut sorted = valid;
    sorted.sort_by(f64::total_cmp);

    let rtt_p50_ms = nearest_rank_percentile(&sorted, 0.50);
    let rtt_p95_ms = nearest_rank_percentile(&sorted, 0.95).max(rtt_p50_ms);

    Some(RttStats {
        rtt_p50_ms,
        rtt_p95_ms,
        jitter_ms,
    })
}

fn nearest_rank_percentile(sorted: &[f64], percentile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((percentile * sorted.len() as f64).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[rank]
}

fn sanitize_metric(value: f64, max: f64) -> f64 {
    if is_valid_metric(value) {
        value.min(max)
    } else {
        0.0
    }
}

/// Builds a validated [`NetBenchSampleV1`] from raw measured inputs.
pub fn build_bench_sample(measured_at_unix_ms: u64, input: &NetBenchInput) -> NetBenchSampleV1 {
    let decision = classify_net_bench(input);
    let rtt_p50_ms = sanitize_metric(input.rtt_p50_ms, 600_000.0);
    let rtt_p95_ms = sanitize_metric(input.rtt_p95_ms, 600_000.0).max(rtt_p50_ms);
    let jitter_ms = sanitize_metric(input.jitter_ms, 600_000.0);
    let bandwidth_mbps = sanitize_metric(input.bandwidth_mbps, 1_000_000.0);

    NetBenchSampleV1 {
        measured_at_unix_ms,
        rtt_p50_ms,
        rtt_p95_ms,
        jitter_ms,
        bandwidth_mbps,
        verdict: decision.verdict,
        reason: decision.reason,
        phase2_eligible: decision.phase2_eligible,
    }
}

/// Builds a sentinel sample recording that an hourly benchmark cycle was skipped because
/// inference was active on the target node (anti-interfering rule).
pub fn skipped_busy_sample(measured_at_unix_ms: u64) -> NetBenchSampleV1 {
    NetBenchSampleV1 {
        measured_at_unix_ms,
        rtt_p50_ms: 0.0,
        rtt_p95_ms: 0.0,
        jitter_ms: 0.0,
        bandwidth_mbps: 0.0,
        verdict: NetVerdict::Yellow,
        reason: NetVerdictReason::SkippedBusy,
        phase2_eligible: false,
    }
}

/// Returns a localizable `en`/`es` summary and recommended action for a [`NetVerdictReason`].
pub fn explain_net_verdict(reason: NetVerdictReason) -> NetVerdictExplanation {
    match reason {
        NetVerdictReason::OptimalLan => NetVerdictExplanation {
            i18n_key: "net_bench.reason.optimal_lan",
            summary_en: "Fast, low-jitter encrypted LAN link suitable for Mode A and eligible for experimental Phase 2 evaluation.",
            action_en: "No action needed. Wired Ethernet is performing optimally.",
            summary_es: "Enlace LAN cifrado rápido y estable: óptimo para Modo A y apto para evaluar la Fase 2 experimental.",
            action_es: "No se requiere acción. La conexión por cable está rindiendo de forma óptima.",
        },
        NetVerdictReason::WifiOrLimitedBandwidth => NetVerdictExplanation {
            i18n_key: "net_bench.reason.wifi_or_limited_bandwidth",
            summary_en: "Stable link for Mode A routing, but bandwidth or latency does not meet wired thresholds for splitting a single model (Phase 2).",
            action_en: "Use Mode A normally. For experimental Phase 2 memory pooling, connect both PCs via Gigabit Ethernet.",
            summary_es: "Enlace estable para el enrutador (Modo A), pero insuficiente para partir un modelo único en Fase 2.",
            action_es: "Usa el Modo A con normalidad. Para Fase 2 experimental, conecta ambas PCs por cable Ethernet Gigabit.",
        },
        NetVerdictReason::HighLatency => NetVerdictExplanation {
            i18n_key: "net_bench.reason.high_latency",
            summary_en: "High round-trip latency detected (>= 50 ms p95), which may delay the start of streamed responses.",
            action_en: "Check Wi-Fi signal strength, move closer to the router, avoid congested repeaters, or switch to Ethernet.",
            summary_es: "Latencia elevada detectada (>= 50 ms p95), lo que puede retrasar el inicio de respuestas en streaming.",
            action_es: "Revisa la señal Wi-Fi, acércate al router, evita repetidores saturados o usa cable Ethernet.",
        },
        NetVerdictReason::HighJitter => NetVerdictExplanation {
            i18n_key: "net_bench.reason.high_jitter",
            summary_en: "High latency variability (jitter >= 15 ms) detected, which can cause stuttering during streaming.",
            action_en: "Reduce interference or heavy downloads on the Wi-Fi network, or connect with an Ethernet cable.",
            summary_es: "Alta variabilidad de latencia (jitter >= 15 ms), lo que puede causar pausas durante el streaming.",
            action_es: "Reduce interferencias o descargas pesadas en el Wi-Fi, o conecta mediante cable Ethernet.",
        },
        NetVerdictReason::PacketLossOrErrors => NetVerdictExplanation {
            i18n_key: "net_bench.reason.packet_loss_or_errors",
            summary_en: "Probes timed out, dropped, or failed during the encrypted benchmark.",
            action_en: "Verify the Worker is online, check firewall rules on Private Network, and re-run the test.",
            summary_es: "Se perdieron sondas o hubo errores durante la prueba cifrada de red.",
            action_es: "Verifica que el Worker esté en línea, revisa el firewall en Red Privada y repite la prueba.",
        },
        NetVerdictReason::SkippedBusy => NetVerdictExplanation {
            i18n_key: "net_bench.reason.skipped_busy",
            summary_en: "Scheduled benchmark was skipped because active inference was running on this node.",
            action_en: "No action needed. The router avoids interfering with active generations.",
            summary_es: "La medición programada se omitió porque había una inferencia activa en este nodo.",
            action_es: "No se requiere acción. El router evita interferir con generaciones en curso.",
        },
    }
}

/// Thread-safe, atomic, bounded persistence store for `net_bench_history.json`
/// (`speedia.router_net_bench.v1`, max 168 samples per node, D18 newer-schema protection).
pub struct NetBenchStore {
    path: PathBuf,
    history: RwLock<NetBenchHistoryV1>,
    read_only_notice: Option<String>,
    found_newer_schema: Option<String>,
}

impl std::fmt::Debug for NetBenchStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetBenchStore")
            .field("path", &self.path)
            .field("read_only", &self.is_read_only())
            .finish()
    }
}

impl NetBenchStore {
    /// Opens `net_bench_history.json` non-destructively with D18 newer-schema protection.
    ///
    /// - Missing -> empty history.
    /// - Newer schema -> leaves disk file untouched, marks store read-only, returns warning notice.
    /// - Corrupt -> quarantines aside to `.corrupt.*.bak`, returns empty history plus warning notice.
    pub fn open(path: PathBuf) -> Result<(Self, Option<String>), CoreError> {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("net_bench_history.json");

        match load_versioned_json::<NetBenchHistoryV1, _>(
            &path,
            MAX_NET_BENCH_BYTES as u64,
            NET_BENCH_SCHEMA_KIND,
            NET_BENCH_SCHEMA_VERSION,
            None,
            false,
            NetBenchHistoryV1::validate,
        )? {
            StateLoadOutcome::Missing => Ok((
                Self {
                    path,
                    history: RwLock::new(NetBenchHistoryV1::default()),
                    read_only_notice: None,
                    found_newer_schema: None,
                },
                None,
            )),
            StateLoadOutcome::Loaded(history) => Ok((
                Self {
                    path,
                    history: RwLock::new(history),
                    read_only_notice: None,
                    found_newer_schema: None,
                },
                None,
            )),
            StateLoadOutcome::NewerSchemaReadOnly { found_schema, .. } => {
                let notice =
                    format_newer_schema_notice(file_name, &found_schema, NET_BENCH_SCHEMA_V1);
                Ok((
                    Self {
                        path,
                        history: RwLock::new(NetBenchHistoryV1::default()),
                        read_only_notice: Some(notice.clone()),
                        found_newer_schema: Some(found_schema),
                    },
                    Some(notice),
                ))
            }
            StateLoadOutcome::QuarantinedCorrupt {
                backup_path,
                reason,
            } => {
                let backup_note = backup_path
                    .map(|p| format!(" (quarantined to '{}')", path_label(&p)))
                    .unwrap_or_default();
                let notice = format!(
                    "{file_name} was invalid ({reason}){backup_note}; starting with empty history."
                );
                Ok((
                    Self {
                        path,
                        history: RwLock::new(NetBenchHistoryV1::default()),
                        read_only_notice: None,
                        found_newer_schema: None,
                    },
                    Some(notice),
                ))
            }
        }
    }

    /// Returns the filesystem path backing this store.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `true` when the store is locked read-only due to a newer schema on disk (D18).
    pub fn is_read_only(&self) -> bool {
        self.read_only_notice.is_some()
    }

    /// Returns the D18 read-only warning notice, if any.
    pub fn read_only_notice(&self) -> Option<&str> {
        self.read_only_notice.as_deref()
    }

    /// Appends a benchmark sample for `node_id`, truncating to the newest 168 samples per node,
    /// and atomically persists `net_bench_history.json` with owner-only permissions.
    pub fn record_sample(&self, node_id: &str, sample: NetBenchSampleV1) -> Result<(), CoreError> {
        if let Some(found) = &self.found_newer_schema {
            let file_name = self
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("net_bench_history.json")
                .to_owned();
            return Err(CoreError::NewerSchema {
                file_name,
                expected: NET_BENCH_SCHEMA_V1.to_owned(),
                found: found.clone(),
            });
        }

        if !is_valid_node_id(node_id) {
            return Err(CoreError::Validation(format!(
                "invalid node_id '{node_id}' for net_bench_history"
            )));
        }

        let mut guard = self
            .history
            .write()
            .map_err(|_| CoreError::Validation("net_bench_history lock poisoned".to_owned()))?;

        // Build and persist candidate disk-first under the write lock so concurrent recorders
        // cannot overwrite each other or diverge RAM from disk on write failure.
        let mut next = guard.clone();
        if let Some(node_hist) = next.nodes.iter_mut().find(|n| n.node_id == node_id) {
            node_hist.samples.push(sample);
            if node_hist.samples.len() > MAX_NET_BENCH_SAMPLES_PER_NODE {
                let drop_count = node_hist.samples.len() - MAX_NET_BENCH_SAMPLES_PER_NODE;
                node_hist.samples.drain(0..drop_count);
            }
        } else {
            if next.nodes.len() >= MAX_NET_BENCH_NODES
                && let Some((oldest_idx, _)) = next.nodes.iter().enumerate().min_by_key(|(_, n)| {
                    n.samples.last().map(|s| s.measured_at_unix_ms).unwrap_or(0)
                })
            {
                next.nodes.remove(oldest_idx);
            }
            next.nodes.push(NodeNetBenchHistoryV1 {
                node_id: node_id.to_owned(),
                samples: vec![sample],
            });
        }

        next.validate()?;

        save_versioned_json(
            &self.path,
            MAX_NET_BENCH_BYTES as u64,
            NET_BENCH_SCHEMA_KIND,
            NET_BENCH_SCHEMA_VERSION,
            &next,
            true,
        )?;
        *guard = next;
        Ok(())
    }

    /// Returns a cloned snapshot of the full benchmark history.
    pub fn history(&self) -> NetBenchHistoryV1 {
        self.history.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Returns stored samples for a single node (oldest to newest).
    pub fn samples_for_node(&self, node_id: &str) -> Vec<NetBenchSampleV1> {
        self.history
            .read()
            .ok()
            .and_then(|g| {
                g.nodes
                    .iter()
                    .find(|n| n.node_id == node_id)
                    .map(|n| n.samples.clone())
            })
            .unwrap_or_default()
    }

    /// Returns the most recent sample recorded for `node_id`, if any.
    pub fn latest_for_node(&self, node_id: &str) -> Option<NetBenchSampleV1> {
        self.history.read().ok().and_then(|g| {
            g.nodes
                .iter()
                .find(|n| n.node_id == node_id)
                .and_then(|n| n.samples.last().cloned())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static BENCH_STORE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = BENCH_STORE_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("speedia_nb_{tag}_{}_{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn verdict_classifier_exact_boundaries_for_green_yellow_and_red() {
        // Exact Green threshold passes.
        let green = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 0.8,
            rtt_p95_ms: 2.49,
            jitter_ms: 0.99,
            bandwidth_mbps: 800.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(green.verdict, NetVerdict::Green);
        assert_eq!(green.reason, NetVerdictReason::OptimalLan);
        assert!(green.phase2_eligible);

        // Just below Green bandwidth -> Yellow.
        let yellow_bw = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 0.8,
            rtt_p95_ms: 2.49,
            jitter_ms: 0.99,
            bandwidth_mbps: 799.99,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(yellow_bw.verdict, NetVerdict::Yellow);
        assert_eq!(yellow_bw.reason, NetVerdictReason::WifiOrLimitedBandwidth);
        assert!(!yellow_bw.phase2_eligible);

        // rtt_p95_ms == 2.5 (exclusive bound) -> Yellow.
        let yellow_rtt = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 1.0,
            rtt_p95_ms: 2.5,
            jitter_ms: 0.5,
            bandwidth_mbps: 1000.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(yellow_rtt.verdict, NetVerdict::Yellow);
        assert!(!yellow_rtt.phase2_eligible);

        // jitter_ms == 1.0 (exclusive bound) -> Yellow.
        let yellow_jitter = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 0.8,
            rtt_p95_ms: 1.5,
            jitter_ms: 1.0,
            bandwidth_mbps: 1000.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(yellow_jitter.verdict, NetVerdict::Yellow);
        assert!(!yellow_jitter.phase2_eligible);

        // jitter_ms == 14.99 -> Yellow; == 15.0 -> Red (HighJitter).
        let just_below_red_jitter = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 5.0,
            rtt_p95_ms: 20.0,
            jitter_ms: 14.99,
            bandwidth_mbps: 200.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(just_below_red_jitter.verdict, NetVerdict::Yellow);

        let red_jitter = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 5.0,
            rtt_p95_ms: 20.0,
            jitter_ms: 15.0,
            bandwidth_mbps: 1000.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(red_jitter.verdict, NetVerdict::Red);
        assert_eq!(red_jitter.reason, NetVerdictReason::HighJitter);
        assert!(!red_jitter.phase2_eligible);

        // rtt_p95_ms == 49.99 -> Yellow; == 50.0 -> Red (HighLatency).
        let just_below_red_rtt = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 20.0,
            rtt_p95_ms: 49.99,
            jitter_ms: 2.0,
            bandwidth_mbps: 200.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(just_below_red_rtt.verdict, NetVerdict::Yellow);

        let red_rtt = classify_net_bench(&NetBenchInput {
            rtt_p50_ms: 20.0,
            rtt_p95_ms: 50.0,
            jitter_ms: 2.0,
            bandwidth_mbps: 1000.0,
            lost_probes: 0,
            had_errors: false,
        });
        assert_eq!(red_rtt.verdict, NetVerdict::Red);
        assert_eq!(red_rtt.reason, NetVerdictReason::HighLatency);
        assert!(!red_rtt.phase2_eligible);

        // Loss, error, NaN, and negative values -> Red (PacketLossOrErrors).
        for bad in [
            NetBenchInput {
                rtt_p50_ms: 0.5,
                rtt_p95_ms: 1.0,
                jitter_ms: 0.1,
                bandwidth_mbps: 1000.0,
                lost_probes: 1,
                had_errors: false,
            },
            NetBenchInput {
                rtt_p50_ms: 0.5,
                rtt_p95_ms: 1.0,
                jitter_ms: 0.1,
                bandwidth_mbps: 1000.0,
                lost_probes: 0,
                had_errors: true,
            },
            NetBenchInput {
                rtt_p50_ms: f64::NAN,
                rtt_p95_ms: 1.0,
                jitter_ms: 0.1,
                bandwidth_mbps: 1000.0,
                lost_probes: 0,
                had_errors: false,
            },
            NetBenchInput {
                rtt_p50_ms: 0.5,
                rtt_p95_ms: 1.0,
                jitter_ms: -0.1,
                bandwidth_mbps: 1000.0,
                lost_probes: 0,
                had_errors: false,
            },
        ] {
            let d = classify_net_bench(&bad);
            assert_eq!(d.verdict, NetVerdict::Red);
            assert_eq!(d.reason, NetVerdictReason::PacketLossOrErrors);
            assert!(!d.phase2_eligible);
        }
    }

    #[test]
    fn compute_rtt_stats_calculates_percentiles_and_jitter() {
        assert!(compute_rtt_stats(&[]).is_none());
        assert!(compute_rtt_stats(&[f64::NAN, -1.0]).is_none());

        let single = compute_rtt_stats(&[1.2]).expect("single sample");
        assert!((single.rtt_p50_ms - 1.2).abs() < 1e-9);
        assert!((single.rtt_p95_ms - 1.2).abs() < 1e-9);
        assert_eq!(single.jitter_ms, 0.0);

        let stats = compute_rtt_stats(&[1.0, 3.0, 2.0, 4.0]).expect("four samples");
        // Sorted: [1, 2, 3, 4] -> p50 = idx 1 (2.0), p95 = idx 3 (4.0)
        // Consecutive diffs: |3-1|=2, |2-3|=1, |4-2|=2 -> mean = 5/3
        assert!((stats.rtt_p50_ms - 2.0).abs() < 1e-9);
        assert!((stats.rtt_p95_ms - 4.0).abs() < 1e-9);
        assert!((stats.jitter_ms - (5.0 / 3.0)).abs() < 1e-9);
        assert!(stats.rtt_p95_ms >= stats.rtt_p50_ms);
    }

    #[test]
    fn explanations_cover_all_reasons_in_english_and_spanish() {
        for reason in [
            NetVerdictReason::OptimalLan,
            NetVerdictReason::WifiOrLimitedBandwidth,
            NetVerdictReason::HighLatency,
            NetVerdictReason::HighJitter,
            NetVerdictReason::PacketLossOrErrors,
            NetVerdictReason::SkippedBusy,
        ] {
            let ex = explain_net_verdict(reason);
            assert!(!ex.i18n_key.is_empty());
            assert!(!ex.summary_en.is_empty());
            assert!(!ex.action_en.is_empty());
            assert!(!ex.summary_es.is_empty());
            assert!(!ex.action_es.is_empty());
        }
    }

    #[test]
    fn net_bench_store_truncates_to_168_samples_and_enforces_d18() {
        let dir = temp_dir("cap168");
        let path = dir.join("net_bench_history.json");

        let (store, warn) = NetBenchStore::open(path.clone()).expect("open missing");
        assert!(warn.is_none());
        assert!(!store.is_read_only());

        for i in 0..180_u64 {
            let sample = if i == 179 {
                skipped_busy_sample(1_766_800_000_000 + i)
            } else {
                build_bench_sample(
                    1_766_800_000_000 + i,
                    &NetBenchInput {
                        rtt_p50_ms: 0.7,
                        rtt_p95_ms: 1.4,
                        jitter_ms: 0.2,
                        bandwidth_mbps: 940.0,
                        lost_probes: 0,
                        had_errors: false,
                    },
                )
            };
            store
                .record_sample("worker01", sample)
                .expect("record sample");
        }

        let (reloaded, warn) = NetBenchStore::open(path.clone()).expect("reload history");
        assert!(warn.is_none());
        let samples = reloaded.samples_for_node("worker01");
        assert_eq!(samples.len(), MAX_NET_BENCH_SAMPLES_PER_NODE);
        assert_eq!(samples[0].measured_at_unix_ms, 1_766_800_000_012);
        assert_eq!(
            samples.last().expect("last").reason,
            NetVerdictReason::SkippedBusy
        );
        #[cfg(target_os = "windows")]
        assert!(crate::has_protected_windows_dacl(&path).unwrap_or(false));

        // Corrupt file is quarantined cleanly.
        let corrupt_path = dir.join("corrupt_bench.json");
        fs::write(&corrupt_path, b"{not json").expect("write corrupt");
        let (corrupt_store, c_warn) =
            NetBenchStore::open(corrupt_path.clone()).expect("open corrupt");
        assert!(c_warn.is_some());
        assert!(!corrupt_path.exists());
        assert!(corrupt_store.history().nodes.is_empty());

        // D18 newer-schema protection refuses writes and leaves file untouched.
        let future_path = dir.join("future_bench.json");
        let future_json = r#"{"schema":"speedia.router_net_bench.v2","nodes":[],"future":true}"#;
        fs::write(&future_path, future_json).expect("write future schema");
        let (ro_store, notice) = NetBenchStore::open(future_path.clone()).expect("open future");
        assert!(ro_store.is_read_only());
        assert!(notice.is_some());
        assert!(matches!(
            ro_store.record_sample("worker01", skipped_busy_sample(1)),
            Err(CoreError::NewerSchema { .. })
        ));
        assert_eq!(
            fs::read_to_string(&future_path).expect("read future untouched"),
            future_json
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
