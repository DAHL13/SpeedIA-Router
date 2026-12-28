//! Optional mDNS/DNS-SD presence discovery (`_speedia-router._tcp.local.`).
//!
//! Security invariant (Decision R9):
//! - mDNS announces and discovers **presence only** — it NEVER grants trust or bypasses pairing.
//! - Disabled mode (`enabled = false` / `--no-mdns`) opens zero sockets and starts no background
//!   daemon; manual `IP:PORT` pairing and connection always work independently.
//! - Virtual/container/tunnel adapters are filtered out before enabling mDNS interfaces.
//! - Every resolved IP address is strictly filtered through [`LanPolicy`].

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use speedia_router_protocol::{
    MAX_DISPLAY_NAME_LEN, NETWORK_VERSION, PeerRole, is_bidi_control,
    is_network_version_compatible, is_valid_node_id, strip_control_chars, validate_display_name,
};

use crate::NetError;
use crate::lan_filter::LanPolicy;
use crate::lan_interfaces::select_system_lan_interfaces;

/// Official DNS-SD service type for SpeedIA Router LAN presence discovery.
///
/// The service name (`speedia-router`) is 14 bytes, within the RFC 6763 15-byte limit.
pub const MDNS_SERVICE_TYPE: &str = "_speedia-router._tcp.local.";

/// Maximum number of distinct discovered LAN nodes retained during a single mDNS browse window.
pub const MAX_DISCOVERED_LAN_NODES: usize = 64;

struct DaemonCleanupGuard(Option<ServiceDaemon>);

impl DaemonCleanupGuard {
    fn new(daemon: ServiceDaemon) -> Self {
        Self(Some(daemon))
    }

    fn as_ref(&self) -> Option<&ServiceDaemon> {
        self.0.as_ref()
    }

    fn into_inner(mut self) -> Option<ServiceDaemon> {
        self.0.take()
    }
}

impl Drop for DaemonCleanupGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take()
            && let Ok(rx) = daemon.shutdown()
        {
            let _ = rx.recv_timeout(Duration::from_millis(500));
        }
    }
}

const TXT_NODE_ID: &str = "node_id";
const TXT_NAME: &str = "name";
const TXT_NET_VER: &str = "net_ver";
const TXT_ROLE: &str = "role";

/// Configuration for optional mDNS/DNS-SD advertising and discovery.
#[derive(Debug, Clone)]
pub struct MdnsConfig {
    pub enabled: bool,
    pub preferred_interface: Option<String>,
    pub lan_policy: LanPolicy,
}

impl Default for MdnsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            preferred_interface: None,
            lan_policy: LanPolicy::strict_private_lan(),
        }
    }
}

/// Sanitized LAN node presence record discovered via mDNS.
///
/// Always carries `requires_pairing = true`: mDNS never establishes cryptographic trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredLanNode {
    pub node_id: String,
    pub display_name: String,
    pub addrs: Vec<SocketAddr>,
    pub network_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<PeerRole>,
    pub compatible_network_version: bool,
    pub requires_pairing: bool,
}

fn role_to_txt(role: PeerRole) -> &'static str {
    match role {
        PeerRole::Worker => "worker",
        PeerRole::Coordinator => "coordinator",
        PeerRole::Observer => "observer",
        PeerRole::Controller => "controller",
    }
}

fn role_from_txt(raw: &str) -> Option<PeerRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "worker" => Some(PeerRole::Worker),
        "coordinator" => Some(PeerRole::Coordinator),
        "observer" => Some(PeerRole::Observer),
        "controller" => Some(PeerRole::Controller),
        _ => None,
    }
}

/// Pure validator/sanitizer converting raw mDNS TXT/address fields into a [`DiscoveredLanNode`].
///
/// Returns `None` if `node_id` is invalid, `port == 0`, `display_name` is empty after sanitization,
/// or no resolved IP passes `lan_policy`.
pub fn parse_discovered_service(
    node_id: Option<&str>,
    display_name: Option<&str>,
    network_version: Option<&str>,
    role: Option<&str>,
    port: u16,
    ips: &[IpAddr],
    lan_policy: LanPolicy,
) -> Option<DiscoveredLanNode> {
    if port == 0 {
        return None;
    }

    let raw_id = node_id?.trim().to_ascii_lowercase();
    if !is_valid_node_id(&raw_id) {
        return None;
    }

    let mut allowed_addrs: Vec<SocketAddr> = ips
        .iter()
        .copied()
        .filter(|ip| lan_policy.is_ip_allowed(*ip))
        .map(|ip| SocketAddr::new(ip, port))
        .collect();
    allowed_addrs.sort_unstable();
    allowed_addrs.dedup();
    if allowed_addrs.is_empty() {
        return None;
    }

    let raw_name = display_name.unwrap_or(&raw_id);
    let sanitized_name: String = strip_control_chars(raw_name)
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_DISPLAY_NAME_LEN)
        .collect();
    let final_name = if validate_display_name("display_name", &sanitized_name).is_ok() {
        sanitized_name
    } else {
        raw_id.clone()
    };

    let net_ver = strip_control_chars(network_version.unwrap_or("unknown"))
        .chars()
        .filter(|&c| !is_bidi_control(c))
        .collect::<String>()
        .trim()
        .chars()
        .take(32)
        .collect::<String>();
    let compatible = is_network_version_compatible(NETWORK_VERSION, &net_ver);

    Some(DiscoveredLanNode {
        node_id: raw_id,
        display_name: final_name,
        addrs: allowed_addrs,
        network_version: net_ver,
        role: role.and_then(role_from_txt),
        compatible_network_version: compatible,
        // mDNS is presence-only; cryptographic pairing is always mandatory.
        requires_pairing: true,
    })
}

/// Handle managing an optional mDNS presence announcement bound to filtered physical LAN interfaces.
pub struct MdnsAnnouncer {
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    advertised_ips: Vec<IpAddr>,
}

impl std::fmt::Debug for MdnsAnnouncer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MdnsAnnouncer")
            .field("active", &self.daemon.is_some())
            .field("fullname", &self.fullname)
            .field("advertised_ips", &self.advertised_ips)
            .finish()
    }
}

impl MdnsAnnouncer {
    /// Returns an inert disabled handle without opening any socket or daemon.
    pub fn disabled() -> Self {
        Self {
            daemon: None,
            fullname: None,
            advertised_ips: Vec::new(),
        }
    }

    /// Returns `true` if an active mDNS announcement is currently registered.
    pub fn is_active(&self) -> bool {
        self.daemon.is_some()
    }

    /// Returns the filtered private-LAN IP addresses announced over mDNS.
    pub fn advertised_ips(&self) -> &[IpAddr] {
        &self.advertised_ips
    }

    /// Starts announcing `_speedia-router._tcp.local.` on filtered physical LAN interfaces.
    ///
    /// When `config.enabled` is `false`, returns [`Self::disabled`] immediately with zero sockets.
    pub fn start(
        config: &MdnsConfig,
        node_id: &str,
        display_name: &str,
        role: PeerRole,
        lan_port: u16,
        explicit_ips: Option<&[IpAddr]>,
    ) -> Result<Self, NetError> {
        if !config.enabled {
            return Ok(Self::disabled());
        }
        if lan_port == 0 {
            return Err(NetError::InvalidAddress(
                "mDNS announce port must be in 1..=65535".to_owned(),
            ));
        }

        let ips: Vec<IpAddr> = match explicit_ips {
            Some(list) => list
                .iter()
                .copied()
                .filter(|ip| config.lan_policy.is_ip_allowed(*ip))
                .collect(),
            None => select_system_lan_interfaces(config.preferred_interface.as_deref())?
                .selected_ips()
                .into_iter()
                .filter(|ip| config.lan_policy.is_ip_allowed(*ip))
                .collect(),
        };

        if ips.is_empty() {
            return Err(NetError::InvalidAddress(
                "no eligible physical private-LAN IP address available for mDNS".to_owned(),
            ));
        }

        let daemon_guard = DaemonCleanupGuard::new(
            ServiceDaemon::new()
                .map_err(|err| NetError::Io(format!("failed to start mDNS daemon: {err}")))?,
        );
        let Some(daemon) = daemon_guard.as_ref() else {
            return Err(NetError::Io("mDNS daemon unavailable".to_owned()));
        };

        let if_kinds: Vec<IfKind> = ips.iter().copied().map(IfKind::Addr).collect();
        // Restrict daemon strictly to selected physical private-LAN interfaces.
        daemon
            .disable_interface(IfKind::All)
            .map_err(|err| NetError::Io(format!("failed to isolate mDNS interfaces: {err}")))?;
        daemon
            .enable_interface(if_kinds.clone())
            .map_err(|err| NetError::Io(format!("failed to enable mDNS LAN interfaces: {err}")))?;

        let clean_name: String = strip_control_chars(display_name)
            .chars()
            .filter(|&c| !is_bidi_control(c))
            .collect::<String>()
            .trim()
            .chars()
            .take(MAX_DISPLAY_NAME_LEN)
            .collect();
        let mut props = HashMap::new();
        props.insert(TXT_NODE_ID.to_owned(), node_id.to_owned());
        props.insert(TXT_NAME.to_owned(), clean_name);
        props.insert(TXT_NET_VER.to_owned(), NETWORK_VERSION.to_owned());
        props.insert(TXT_ROLE.to_owned(), role_to_txt(role).to_owned());

        let instance_name = format!("speedia-{node_id}");
        let host_name = format!("speedia-{node_id}.local.");
        let mut info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_name,
            ips.as_slice(),
            lan_port,
            props,
        )
        .map_err(|err| NetError::Io(format!("failed to build mDNS ServiceInfo: {err}")))?;
        info.set_interfaces(if_kinds);
        let fullname = info.get_fullname().to_owned();

        daemon
            .register(info)
            .map_err(|err| NetError::Io(format!("failed to register mDNS service: {err}")))?;

        tracing::info!(
            node_id = %node_id,
            service = %fullname,
            lan_port,
            "mDNS presence announcement active on filtered LAN interface(s)"
        );

        Ok(Self {
            daemon: daemon_guard.into_inner(),
            fullname: Some(fullname),
            advertised_ips: ips,
        })
    }

    /// Gracefully unregisters the mDNS record and shuts down the daemon thread.
    pub fn shutdown(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Some(fullname) = self.fullname.take()
                && let Ok(rx) = daemon.unregister(&fullname)
            {
                let _ = rx.recv_timeout(Duration::from_millis(250));
            }
            if let Ok(rx) = daemon.shutdown() {
                let _ = rx.recv_timeout(Duration::from_millis(500));
            }
        }
    }
}

impl Drop for MdnsAnnouncer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Browses `_speedia-router._tcp.local.` on filtered physical LAN interfaces for `duration`.
///
/// Immediately returns an empty list with zero sockets opened when `config.enabled == false`.
pub async fn browse_lan_nodes(
    config: &MdnsConfig,
    duration: Duration,
) -> Result<Vec<DiscoveredLanNode>, NetError> {
    if !config.enabled {
        return Ok(Vec::new());
    }

    let selection = select_system_lan_interfaces(config.preferred_interface.as_deref())?;
    let selected_ips: Vec<IpAddr> = selection
        .selected_ips()
        .into_iter()
        .filter(|ip| config.lan_policy.is_ip_allowed(*ip))
        .collect();
    if selected_ips.is_empty() {
        return Ok(Vec::new());
    }

    let daemon_guard = DaemonCleanupGuard::new(
        ServiceDaemon::new()
            .map_err(|err| NetError::Io(format!("failed to start mDNS browser daemon: {err}")))?,
    );
    let Some(daemon) = daemon_guard.as_ref() else {
        return Err(NetError::Io("mDNS browser daemon unavailable".to_owned()));
    };

    let if_kinds: Vec<IfKind> = selected_ips.into_iter().map(IfKind::Addr).collect();
    daemon
        .disable_interface(IfKind::All)
        .map_err(|err| NetError::Io(format!("failed to isolate mDNS browse interfaces: {err}")))?;
    daemon
        .enable_interface(if_kinds)
        .map_err(|err| NetError::Io(format!("failed to enable mDNS browse interfaces: {err}")))?;

    let rx = daemon
        .browse(MDNS_SERVICE_TYPE)
        .map_err(|err| NetError::Io(format!("failed to browse {MDNS_SERVICE_TYPE}: {err}")))?;

    let deadline = tokio::time::Instant::now() + duration;
    let mut found: BTreeMap<String, DiscoveredLanNode> = BTreeMap::new();

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, rx.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                let ips: Vec<IpAddr> = info
                    .get_addresses()
                    .iter()
                    .map(|scoped| scoped.to_ip_addr())
                    .collect();
                if let Some(node) = parse_discovered_service(
                    info.get_property_val_str(TXT_NODE_ID),
                    info.get_property_val_str(TXT_NAME),
                    info.get_property_val_str(TXT_NET_VER),
                    info.get_property_val_str(TXT_ROLE),
                    info.get_port(),
                    &ips,
                    config.lan_policy,
                ) && (found.contains_key(&node.node_id)
                    || found.len() < MAX_DISCOVERED_LAN_NODES)
                {
                    found.insert(node.node_id.clone(), node);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(_)) | Err(_) => break,
        }
    }

    let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
    drop(daemon_guard);

    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_discovered_service_filters_wan_sanitizes_name_and_always_requires_pairing() {
        let ips = vec![
            "8.8.8.8".parse().expect("ip"),
            "127.0.0.1".parse().expect("ip"),
            "192.168.1.50".parse().expect("ip"),
        ];

        let node = parse_discovered_service(
            Some("ABCD1234EF567890"),
            Some("Garage\x07 GPU\nNode"),
            Some(NETWORK_VERSION),
            Some("worker"),
            4668,
            &ips,
            LanPolicy::strict_private_lan(),
        )
        .expect("valid LAN node");

        assert_eq!(node.node_id, "abcd1234ef567890");
        assert_eq!(node.display_name, "Garage GPUNode");
        assert_eq!(node.addrs, vec!["192.168.1.50:4668".parse().expect("addr")]);
        assert_eq!(node.role, Some(PeerRole::Worker));
        assert!(node.compatible_network_version);
        assert!(node.requires_pairing);

        // Reject service advertising only public WAN or loopback IPs.
        assert!(
            parse_discovered_service(
                Some("abcd1234ef567890"),
                Some("Evil WAN"),
                Some(NETWORK_VERSION),
                Some("worker"),
                4668,
                &[
                    "8.8.8.8".parse().expect("ip"),
                    "127.0.0.1".parse().expect("ip")
                ],
                LanPolicy::strict_private_lan(),
            )
            .is_none()
        );

        // Reject invalid node_id and port 0.
        assert!(
            parse_discovered_service(
                Some("../bad"),
                Some("Node"),
                Some(NETWORK_VERSION),
                Some("worker"),
                4668,
                &["192.168.1.50".parse().expect("ip")],
                LanPolicy::strict_private_lan(),
            )
            .is_none()
        );
        assert!(
            parse_discovered_service(
                Some("abcd1234ef567890"),
                Some("Node"),
                Some(NETWORK_VERSION),
                Some("worker"),
                0,
                &["192.168.1.50".parse().expect("ip")],
                LanPolicy::strict_private_lan(),
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn disabled_mdns_opens_zero_sockets_and_returns_empty() {
        let cfg = MdnsConfig {
            enabled: false,
            preferred_interface: None,
            lan_policy: LanPolicy::strict_private_lan(),
        };
        let announcer = MdnsAnnouncer::start(
            &cfg,
            "abcd1234ef567890",
            "Test Worker",
            PeerRole::Worker,
            4668,
            None,
        )
        .expect("disabled announcer succeeds");
        assert!(!announcer.is_active());

        let nodes = browse_lan_nodes(&cfg, Duration::from_millis(200))
            .await
            .expect("disabled browse succeeds");
        assert!(nodes.is_empty());
    }
}
