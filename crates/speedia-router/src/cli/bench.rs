//! Handler for `bench-net [--node <node_id>] [--json]`.

use std::net::SocketAddr;
use std::sync::Arc;

use serde::Serialize;
use speedia_router_core::{NetBenchStore, PeerStore, RouterPaths};
use speedia_router_net::{
    LanPolicy, MtlsConfig, NetBenchConfig, NetBenchReport, NodeIdentity, run_net_bench_to_addr,
};
use speedia_router_protocol::{NetVerdict, PeerRole, PeerStatus};

use super::{build_async_runtime, default_node_display_name};

#[derive(Debug, Serialize)]
struct BenchNetOutput {
    results: Vec<NetBenchReport>,
    warnings: Vec<String>,
}

pub(crate) fn run_bench_net(
    paths: &RouterPaths,
    node_filter: Option<String>,
    as_json: bool,
) -> Result<(), String> {
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);
    let all_peers = peers.list_peers().map_err(|err| err.to_string())?;

    let targets: Vec<_> = if let Some(ref target_id) = node_filter {
        let Some(peer) = all_peers.iter().find(|p| p.node_id == *target_id) else {
            return Err(format!("paired worker '{target_id}' was not found"));
        };
        if peer.role != PeerRole::Worker {
            return Err(format!(
                "paired peer '{target_id}' has role '{:?}', expected Worker",
                peer.role
            ));
        }
        if peer.status != PeerStatus::Active {
            return Err(format!(
                "paired worker '{target_id}' is not active (status: {:?})",
                peer.status
            ));
        }
        vec![peer.clone()]
    } else {
        all_peers
            .into_iter()
            .filter(|p| p.role == PeerRole::Worker && p.status == PeerStatus::Active)
            .collect()
    };

    let (store, store_warn) =
        NetBenchStore::open(paths.net_bench_history_path()).map_err(|err| err.to_string())?;
    let mut warnings = Vec::new();
    if let Some(w) = store_warn {
        warnings.push(w);
    }

    if targets.is_empty() {
        let out = BenchNetOutput {
            results: Vec::new(),
            warnings,
        };
        if as_json {
            let text = serde_json::to_string_pretty(&out)
                .map_err(|err| format!("failed to serialize bench-net output: {err}"))?;
            println!("{text}");
        } else {
            println!("No active paired Worker nodes found.");
            for w in &out.warnings {
                println!("  [warn] {w}");
            }
        }
        return Ok(());
    }

    let display_name = default_node_display_name("SpeedIA Router");
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let policy = LanPolicy::strict_private_lan();
    let mtls_cfg = MtlsConfig {
        lan_policy: policy,
        ..MtlsConfig::default()
    };
    let bench_cfg = NetBenchConfig::default();

    let rt = build_async_runtime()?;
    let mut results = Vec::with_capacity(targets.len());

    for peer in targets {
        let Some(addr_str) = peer.last_lan_addr.as_deref() else {
            warnings.push(format!(
                "worker '{}' ({}) has no recorded last_lan_addr; skipped.",
                peer.display_name, peer.node_id
            ));
            continue;
        };
        let addr: SocketAddr = addr_str.parse().map_err(|_| {
            format!(
                "worker '{}' has invalid last_lan_addr '{addr_str}'",
                peer.node_id
            )
        })?;
        policy
            .validate_connect_addr(addr)
            .map_err(|err| err.to_string())?;

        let report = rt
            .block_on(run_net_bench_to_addr(
                addr,
                Arc::clone(&identity),
                Arc::clone(&peers),
                mtls_cfg.clone(),
                &bench_cfg,
            ))
            .map_err(|err| format!("benchmark failed for '{}': {err}", peer.node_id))?;

        if let Err(err) = store.record_sample(&peer.node_id, report.sample.clone()) {
            warnings.push(format!(
                "could not persist sample for '{}': {err}",
                peer.node_id
            ));
        }
        results.push(report);
    }

    if as_json {
        let out = BenchNetOutput { results, warnings };
        let text = serde_json::to_string_pretty(&out)
            .map_err(|err| format!("failed to serialize bench-net output: {err}"))?;
        println!("{text}");
    } else {
        println!("SpeedIA Router LAN Network Benchmark (encrypted mTLS)");
        for report in &results {
            let verdict = match report.sample.verdict {
                NetVerdict::Green => "GREEN",
                NetVerdict::Yellow => "YELLOW",
                NetVerdict::Red => "RED",
            };
            println!(
                "\n[{verdict:<6}] {} ({})",
                report.display_name, report.node_id
            );
            println!(
                "  RTT p50 / p95 : {:.2} ms / {:.2} ms",
                report.sample.rtt_p50_ms, report.sample.rtt_p95_ms
            );
            println!("  Jitter        : {:.2} ms", report.sample.jitter_ms);
            println!("  Bandwidth     : {:.1} Mbps", report.sample.bandwidth_mbps);
            println!(
                "  Probes lost   : {}/{}",
                report.probes_lost, report.probes_sent
            );
            println!(
                "  Phase 2 ready : {}",
                if report.sample.phase2_eligible {
                    "yes"
                } else {
                    "no"
                }
            );
            println!("  Reason        : {}", report.explanation.summary_en);
            println!("  Action        : {}", report.explanation.action_en);
        }
        for w in &warnings {
            println!("\n[warn] {w}");
        }
    }

    Ok(())
}
