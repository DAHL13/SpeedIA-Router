//! Handlers for `pair listen` and `pair join`.

use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use speedia_router_core::{PeerStore, RouterPaths};
use speedia_router_net::{
    LanPolicy, MdnsAnnouncer, MdnsConfig, NetError, NodeIdentity, PAIRING_WINDOW_TTL_SECS,
    PairingConfig, PairingServer, SasPromptContext, SystemClock, is_private_lan_ip,
    pair_join_cli_token, pair_join_manual, select_system_lan_interfaces,
};
use speedia_router_protocol::{DEFAULT_LAN_PORT, PeerRole};
use zeroize::Zeroizing;

use super::{build_async_runtime, default_node_display_name};

fn prompt_line_blocking(prompt: &str) -> io::Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line)
}

async fn confirm_sas_interactive(ctx: SasPromptContext) -> bool {
    tokio::task::spawn_blocking(move || {
        println!();
        println!("Incoming pairing peer:");
        println!("  Name    : {}", ctx.peer_display_name);
        println!("  Node ID : {}", ctx.peer_node_id);
        println!("  Address : {}", ctx.peer_addr);
        println!("  SAS code: {}", ctx.sas_code);
        match prompt_line_blocking("Confirm this SAS code matches the other PC? [y/N]: ") {
            Ok(answer) => matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
            Err(_) => false,
        }
    })
    .await
    .unwrap_or(false)
}

pub(crate) fn run_pair_listen(
    paths: &RouterPaths,
    bind: Option<SocketAddr>,
    advertise: Option<SocketAddr>,
    name: Option<String>,
    role: PeerRole,
    interface: Option<String>,
    no_mdns: bool,
) -> Result<(), String> {
    let display_name = name.unwrap_or_else(|| default_node_display_name("SpeedIA Worker"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let bind_addr = bind.unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], DEFAULT_LAN_PORT)));
    let policy = LanPolicy::strict_private_lan();
    policy
        .validate_bind_addr(bind_addr)
        .map_err(|err| err.to_string())?;

    let rt = build_async_runtime()?;
    rt.block_on(async move {
        let clock = Arc::new(SystemClock);
        let config = PairingConfig {
            lan_policy: policy,
            ..PairingConfig::default()
        };
        let server = PairingServer::bind(bind_addr, identity.clone(), peers, role, clock, config)
            .await
            .map_err(|err| err.to_string())?;

        let bound_port = server.local_addr().port();
        let advertise_addr = match advertise {
            Some(addr) => addr,
            None if is_private_lan_ip(bind_addr.ip()) => SocketAddr::new(bind_addr.ip(), bound_port),
            None => {
                let selection = select_system_lan_interfaces(interface.as_deref())
                    .map_err(|err| err.to_string())?;
                match selection.primary_ip() {
                    Some(lan_ip) => SocketAddr::new(lan_ip, bound_port),
                    None => {
                        return Err(
                            "could not auto-detect an eligible physical private-LAN IP address; re-run with --advertise <PRIVATE_LAN_IP:PORT> or --interface <NAME>"
                                .to_owned(),
                        );
                    }
                }
            }
        };

        let _mdns = if !no_mdns {
            let mdns_cfg = MdnsConfig {
                enabled: true,
                preferred_interface: interface.clone(),
                lan_policy: policy,
            };
            let explicit_ip = [advertise_addr.ip()];
            match MdnsAnnouncer::start(
                &mdns_cfg,
                identity.node_id(),
                identity.display_name(),
                role,
                bound_port,
                Some(&explicit_ip),
            ) {
                Ok(announcer) => Some(announcer),
                Err(err) => {
                    tracing::warn!(error = %err, "mDNS announcement unavailable; continuing with manual pairing");
                    None
                }
            }
        } else {
            None
        };

        let opened = server
            .open_window(advertise_addr)
            .map_err(|err| err.to_string())?;

        println!("SpeedIA Router pairing window open ({PAIRING_WINDOW_TTL_SECS}s, max 5 attempts)");
        println!("Node ID          : {}", identity.node_id());
        println!("Listening on     : {}", server.local_addr());
        println!("LAN address      : {}", opened.advertise_addr);
        println!(
            "mDNS discovery   : {}",
            if no_mdns {
                "disabled (--no-mdns)"
            } else {
                "enabled (presence only)"
            }
        );
        let manual_code_display = Zeroizing::new(opened.manual_code.expose_formatted());
        println!("Manual code      : {}", manual_code_display.as_str());
        drop(manual_code_display);
        println!("1-line CLI token : {}", opened.cli_token.expose_token_str());
        println!("Waiting for peer on private LAN... (Ctrl+C to cancel)");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(PAIRING_WINDOW_TTL_SECS);
        loop {
            if !server.is_window_open() {
                return Err("pairing window closed (expired or locked out)".to_owned());
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err("pairing window expired after 120 seconds".to_owned());
            }

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    return Err("pairing cancelled by user".to_owned());
                }
                _ = tokio::time::sleep(remaining) => {
                    return Err("pairing window expired after 120 seconds".to_owned());
                }
                res = server.accept_one_attempt(confirm_sas_interactive) => {
                    match res {
                        Ok(outcome) => {
                            println!(
                                "Paired successfully with '{}' (node_id: {}, flow: {:?}).",
                                outcome.peer.display_name, outcome.peer.node_id, outcome.flow
                            );
                            return Ok(());
                        }
                        Err(NetError::PairingLockedOut { remaining_secs }) => {
                            return Err(format!(
                                "pairing locked out after 5 failed attempts ({remaining_secs}s)"
                            ));
                        }
                        Err(NetError::PairingWindowExpired) => {
                            return Err("pairing window expired after 120 seconds".to_owned());
                        }
                        Err(NetError::PairingSasRejected) => {
                            return Err(
                                "pairing aborted because SAS verification was rejected; window closed"
                                    .to_owned(),
                            );
                        }
                        Err(NetError::PairingWindowClosed) => {
                            return Err("pairing window closed".to_owned());
                        }
                        Err(err) => {
                            eprintln!("Pairing attempt rejected: {err}");
                        }
                    }
                }
            }
        }
    })
}

pub(crate) fn run_pair_join(
    paths: &RouterPaths,
    target: Option<String>,
    token: Option<String>,
    name: Option<String>,
    role: PeerRole,
) -> Result<(), String> {
    let display_name = name.unwrap_or_else(|| default_node_display_name("SpeedIA Coordinator"));
    let identity = Arc::new(
        NodeIdentity::load_or_create(paths, &display_name).map_err(|err| err.to_string())?,
    );
    let peers =
        Arc::new(PeerStore::open(paths.paired_peers_path()).map_err(|err| err.to_string())?);

    let policy = LanPolicy::strict_private_lan();
    let config = PairingConfig {
        lan_policy: policy,
        ..PairingConfig::default()
    };
    let clock = Arc::new(SystemClock);
    let rt = build_async_runtime()?;

    if let Some(token_raw) = token {
        let token_str = Zeroizing::new(token_raw);
        return rt.block_on(async move {
            let outcome = pair_join_cli_token(&token_str, identity, peers, role, clock, config)
                .await
                .map_err(|err| err.to_string())?;
            drop(token_str);
            println!(
                "Paired successfully via CLI token with '{}' (node_id: {}).",
                outcome.peer.display_name, outcome.peer.node_id
            );
            Ok(())
        });
    }

    let raw_target = target.ok_or_else(|| "missing <IP:PORT> or --token <TOKEN>".to_owned())?;
    let target_addr: SocketAddr = raw_target
        .parse()
        .map_err(|_| format!("invalid <IP:PORT> address '{raw_target}'"))?;
    policy
        .validate_connect_addr(target_addr)
        .map_err(|err| err.to_string())?;

    let manual_code = Zeroizing::new(
        prompt_line_blocking("Enter 8-character pairing code (XXXX-XXXX): ")
            .map_err(|err| format!("failed to read pairing code from stdin: {err}"))?,
    );

    rt.block_on(async move {
        let outcome = pair_join_manual(
            target_addr,
            &manual_code,
            identity,
            peers,
            role,
            clock,
            config,
            confirm_sas_interactive,
        )
        .await
        .map_err(|err| err.to_string())?;
        drop(manual_code);
        println!(
            "Paired successfully with '{}' (node_id: {}).",
            outcome.peer.display_name, outcome.peer.node_id
        );
        Ok(())
    })
}
