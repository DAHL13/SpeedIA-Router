//! Cross-platform LAN network interface enumeration and virtual-adapter filtering.
//!
//! Prioritizes physical private-LAN interfaces associated with the local default route while
//! filtering out WSL, Hyper-V (`vEthernet`), Docker/container bridges, hypervisor NICs, VPN/tunnel
//! interfaces, loopback, and non-private-LAN addresses.
//!
//! Route probing uses strictly RFC 1918 local destinations over unconnected/UDP route lookups
//! (zero packets sent, zero external internet addresses).

use std::net::{IpAddr, Ipv6Addr, UdpSocket};

use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::lan_filter::is_private_lan_ip;

/// Portable snapshot of a single interface IP entry on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInterfaceCandidate {
    pub name: String,
    pub ip: IpAddr,
    pub is_up: bool,
    pub is_loopback: bool,
    pub is_p2p: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Reason a network interface was excluded from LAN advertising/discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceExclusionReason {
    InterfaceDown,
    Loopback,
    NonPrivateLanIp,
    PointToPointTunnel,
    VirtualAdapter,
}

/// Evaluation outcome for one discovered network interface IP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedInterface {
    pub name: String,
    pub ip: IpAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    pub selected: bool,
    pub is_default_route: bool,
    pub is_preferred: bool,
    pub is_virtual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_reason: Option<InterfaceExclusionReason>,
}

/// Complete ranked result of LAN interface filtering.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanInterfaceSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_interface: Option<String>,
    pub selected: Vec<EvaluatedInterface>,
    pub excluded: Vec<EvaluatedInterface>,
}

impl LanInterfaceSelection {
    /// Returns the top-ranked private LAN IP address if any interface passed filtering.
    pub fn primary_ip(&self) -> Option<IpAddr> {
        self.selected.first().map(|entry| entry.ip)
    }

    /// Returns all selected private LAN IP addresses in priority order.
    pub fn selected_ips(&self) -> Vec<IpAddr> {
        self.selected.iter().map(|entry| entry.ip).collect()
    }
}

/// Returns `true` if the interface name, optional description, or p2p flag indicates a virtual,
/// container, hypervisor, tunnel, or loopback adapter (e.g., WSL, Hyper-V, Docker, Tailscale).
pub fn is_virtual_adapter(name: &str, description: Option<&str>, is_p2p: bool) -> bool {
    if is_p2p {
        return true;
    }

    if matches_virtual_label(name) {
        return true;
    }

    if let Some(desc) = description
        && matches_virtual_label(desc)
    {
        return true;
    }

    false
}

fn matches_virtual_label(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }

    // Exact loopback / tunnel names.
    if matches!(lower.as_str(), "lo" | "lo0" | "docker0" | "podman0") {
        return true;
    }

    // Substring markers common across Windows (WSL/Hyper-V/VirtualBox/VMware/VPN) and Unix.
    const VIRTUAL_SUBSTRINGS: &[&str] = &[
        "vethernet",
        "wsl",
        "hyper-v",
        "default switch",
        "docker",
        "podman",
        "container",
        "flannel",
        "calico",
        "kube",
        "tailscale",
        "wireguard",
        "zerotier",
        "nordlynx",
        "openvpn",
        "wintun",
        "hamachi",
        "vmware",
        "vmnet",
        "virtualbox",
        "vbox",
        "parallels",
        "qemu",
        "libvirt",
        "virbr",
        "teredo",
        "isatap",
        "loopback",
        "pseudo-interface",
        "virtual",
    ];
    if VIRTUAL_SUBSTRINGS.iter().any(|tok| lower.contains(tok)) {
        return true;
    }

    // Prefix patterns for virtual/container/tunnel interfaces (`br-*`, `veth*`, `utun*`, etc.).
    const VIRTUAL_PREFIXES: &[&str] = &[
        "br-", "veth", "utun", "awdl", "llw", "anpi", "cni", "lxc", "lxd", "vnet", "virbr", "zt",
    ];
    if VIRTUAL_PREFIXES.iter().any(|pre| lower.starts_with(pre)) {
        return true;
    }

    // Indexed tunnel prefixes: `wg0`, `tun0`, `tap0`.
    starts_with_prefix_and_digit(&lower, "wg")
        || starts_with_prefix_and_digit(&lower, "tun")
        || starts_with_prefix_and_digit(&lower, "tap")
}

fn starts_with_prefix_and_digit(lower: &str, prefix: &str) -> bool {
    lower
        .strip_prefix(prefix)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|ch| ch.is_ascii_digit())
}

fn is_preferred_match(candidate: &NetworkInterfaceCandidate, preferred: Option<&str>) -> bool {
    let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if candidate.name.eq_ignore_ascii_case(pref) {
        return true;
    }
    if candidate.ip.to_string() == pref {
        return true;
    }
    false
}

fn is_wired_hint(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("ethernet")
        || lower.starts_with("eth")
        || lower.starts_with("enp")
        || lower.starts_with("eno")
        || lower.starts_with("ens")
        || lower == "en0"
}

fn is_wifi_hint(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wireless")
        || lower.starts_with("wlan")
        || lower.starts_with("wlp")
}

fn ip_family_rank(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(_) => 0,
        IpAddr::V6(v6) if is_ipv6_ula(v6) => 1,
        IpAddr::V6(_) => 2,
    }
}

fn is_ipv6_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn media_rank(name: &str) -> u8 {
    if is_wired_hint(name) {
        0
    } else if is_wifi_hint(name) {
        1
    } else {
        2
    }
}

/// Filters and ranks network interfaces strictly to private-LAN candidates.
///
/// Virtual/container/tunnel adapters (WSL, Hyper-V, Docker, VPNs) are excluded by default unless
/// explicitly pinned via `preferred_interface` AND up with a private-LAN IP.
pub fn select_lan_interfaces(
    candidates: &[NetworkInterfaceCandidate],
    preferred_interface: Option<&str>,
    default_route_ips: &[IpAddr],
) -> LanInterfaceSelection {
    let pref_normalized = preferred_interface
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut selected = Vec::new();
    let mut excluded = Vec::new();

    for cand in candidates {
        let is_preferred = is_preferred_match(cand, pref_normalized.as_deref());
        let is_default_route = default_route_ips.contains(&cand.ip);
        let is_virtual = is_virtual_adapter(&cand.name, cand.description.as_deref(), cand.is_p2p);

        let exclusion_reason = if !cand.is_up {
            Some(InterfaceExclusionReason::InterfaceDown)
        } else if cand.is_loopback || cand.ip.is_loopback() {
            Some(InterfaceExclusionReason::Loopback)
        } else if !is_private_lan_ip(cand.ip) {
            Some(InterfaceExclusionReason::NonPrivateLanIp)
        } else if cand.is_p2p && !is_preferred {
            Some(InterfaceExclusionReason::PointToPointTunnel)
        } else if is_virtual && !is_preferred {
            Some(InterfaceExclusionReason::VirtualAdapter)
        } else {
            None
        };

        if let Some(reason) = exclusion_reason {
            excluded.push(EvaluatedInterface {
                name: cand.name.clone(),
                ip: cand.ip,
                index: cand.index,
                selected: false,
                is_default_route,
                is_preferred,
                is_virtual,
                exclusion_reason: Some(reason),
            });
        } else {
            selected.push(EvaluatedInterface {
                name: cand.name.clone(),
                ip: cand.ip,
                index: cand.index,
                selected: true,
                is_default_route,
                is_preferred,
                is_virtual,
                exclusion_reason: None,
            });
        }
    }

    selected.sort_by(|a, b| {
        (!a.is_preferred)
            .cmp(&(!b.is_preferred))
            .then_with(|| (!a.is_default_route).cmp(&(!b.is_default_route)))
            .then_with(|| ip_family_rank(a.ip).cmp(&ip_family_rank(b.ip)))
            .then_with(|| media_rank(&a.name).cmp(&media_rank(&b.name)))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.ip.cmp(&b.ip))
    });

    excluded.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.ip.cmp(&b.ip)));

    LanInterfaceSelection {
        preferred_interface: pref_normalized,
        selected,
        excluded,
    }
}

/// Infers local source IPs associated with the default route using strictly RFC 1918 UDP route
/// probes (zero packets transmitted, zero external internet addresses).
pub fn detect_default_route_lan_ips() -> Vec<IpAddr> {
    let mut votes: Vec<(IpAddr, usize)> = Vec::new();
    for probe in ["10.255.255.254:1", "192.168.255.254:1", "172.31.255.254:1"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
            && sock.connect(probe).is_ok()
            && let Ok(local) = sock.local_addr()
            && is_private_lan_ip(local.ip())
        {
            if let Some((_, count)) = votes.iter_mut().find(|(ip, _)| *ip == local.ip()) {
                *count += 1;
            } else {
                votes.push((local.ip(), 1));
            }
        }
    }
    votes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    votes.into_iter().map(|(ip, _)| ip).collect()
}

/// Enumerates host network interfaces using strictly cross-platform `if-addrs` fields.
pub fn enumerate_system_interfaces() -> Result<Vec<NetworkInterfaceCandidate>, NetError> {
    let list = if_addrs::get_if_addrs()
        .map_err(|err| NetError::Io(format!("failed to enumerate network interfaces: {err}")))?;

    Ok(list
        .into_iter()
        .map(|iface| {
            let is_up = iface.is_oper_up();
            let is_loopback = iface.is_loopback();
            let is_p2p = iface.is_p2p();
            let ip = iface.ip();
            NetworkInterfaceCandidate {
                name: iface.name,
                ip,
                is_up,
                is_loopback,
                is_p2p,
                index: iface.index,
                description: None,
            }
        })
        .collect())
}

/// Enumerates system interfaces, probes RFC 1918 local route hints, and returns ranked LAN candidates.
pub fn select_system_lan_interfaces(
    preferred_interface: Option<&str>,
) -> Result<LanInterfaceSelection, NetError> {
    let candidates = enumerate_system_interfaces()?;
    let default_route_ips = detect_default_route_lan_ips();
    Ok(select_lan_interfaces(
        &candidates,
        preferred_interface,
        &default_route_ips,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(
        name: &str,
        ip: &str,
        is_up: bool,
        is_loopback: bool,
        is_p2p: bool,
    ) -> NetworkInterfaceCandidate {
        NetworkInterfaceCandidate {
            name: name.to_owned(),
            ip: ip.parse().expect("valid ip"),
            is_up,
            is_loopback,
            is_p2p,
            index: None,
            description: None,
        }
    }

    #[test]
    fn filters_wsl_hyperv_docker_veth_vpn_and_loopback_preferring_physical_lan() {
        let candidates = vec![
            cand(
                "Loopback Pseudo-Interface 1",
                "127.0.0.1",
                true,
                true,
                false,
            ),
            cand(
                "vEthernet (WSL (Hyper-V firewall))",
                "172.27.16.1",
                true,
                false,
                false,
            ),
            cand(
                "vEthernet (Default Switch)",
                "172.18.0.1",
                true,
                false,
                false,
            ),
            cand("docker0", "172.17.0.1", true, false, false),
            cand("br-a1b2c3d4e5f6", "172.19.0.1", true, false, false),
            cand("veth1234abcd", "172.20.0.5", true, false, false),
            cand("Tailscale", "100.64.10.2", true, false, true),
            cand("utun3", "10.8.0.2", true, false, true),
            cand("Ethernet Down", "192.168.1.99", false, false, false),
            cand("Wi-Fi", "192.168.1.42", true, false, false),
            cand("Ethernet", "192.168.1.10", true, false, false),
            cand("PublicNIC", "203.0.113.5", true, false, false),
        ];

        let sel = select_lan_interfaces(&candidates, None, &["192.168.1.42".parse().expect("ip")]);
        assert_eq!(sel.selected.len(), 2);
        // Default-route IP ranks first.
        assert_eq!(sel.selected[0].name, "Wi-Fi");
        assert_eq!(
            sel.selected[0].ip,
            "192.168.1.42".parse::<IpAddr>().expect("ip")
        );
        assert_eq!(sel.selected[1].name, "Ethernet");

        // All virtual, container, tunnel, down, loopback, and non-private NICs are excluded.
        let selected_names: Vec<&str> = sel.selected.iter().map(|i| i.name.as_str()).collect();
        assert!(!selected_names.iter().any(|n| n.contains("WSL")));
        assert!(!selected_names.iter().any(|n| n.contains("Default Switch")));
        assert!(!selected_names.iter().any(|n| n.contains("docker")));
        assert!(!selected_names.iter().any(|n| n.starts_with("br-")));
        assert!(!selected_names.iter().any(|n| n.starts_with("veth")));
        assert!(!selected_names.iter().any(|n| n.contains("Tailscale")));
        assert!(!selected_names.iter().any(|n| n.contains("utun")));
        assert!(!selected_names.iter().any(|n| n.contains("Loopback")));
        assert!(!selected_names.iter().any(|n| n.contains("PublicNIC")));
        assert!(!selected_names.iter().any(|n| n.contains("Down")));
    }

    #[test]
    fn explicit_preferred_interface_can_select_specific_nic_while_still_rejecting_wan() {
        let candidates = vec![
            cand("Wi-Fi", "192.168.1.42", true, false, false),
            cand("Ethernet", "192.168.1.10", true, false, false),
            cand("vEthernet (WSL)", "172.27.16.1", true, false, false),
            cand("WAN", "8.8.8.8", true, false, false),
        ];

        let sel = select_lan_interfaces(&candidates, Some("Ethernet"), &[]);
        assert_eq!(sel.selected[0].name, "Ethernet");
        assert!(sel.selected[0].is_preferred);

        // Even if explicitly requested, public WAN IPs must NEVER be selected.
        let wan_sel = select_lan_interfaces(&candidates, Some("WAN"), &[]);
        assert!(!wan_sel.selected.iter().any(|i| i.name == "WAN"));

        // Explicit override allows a private-LAN virtual adapter if operator insists.
        let wsl_sel = select_lan_interfaces(&candidates, Some("vEthernet (WSL)"), &[]);
        assert_eq!(wsl_sel.selected[0].name, "vEthernet (WSL)");
        assert!(wsl_sel.selected[0].is_virtual);
    }

    #[test]
    fn virtual_adapter_classifier_avoids_false_positives_on_physical_names() {
        for physical in [
            "Ethernet",
            "Ethernet 2",
            "Wi-Fi",
            "Local Area Connection",
            "en0",
            "enp3s0",
            "eno1",
            "wlan0",
            "wlp2s0",
        ] {
            assert!(
                !is_virtual_adapter(physical, None, false),
                "expected physical name '{physical}' not to be flagged virtual"
            );
        }

        for virt in [
            "vEthernet (WSL)",
            "vEthernet (Default Switch)",
            "docker0",
            "br-9f8e7d6c5b4a",
            "veth4a3b2c1d",
            "VMware Network Adapter VMnet8",
            "VirtualBox Host-Only Ethernet Adapter",
            "wg0",
            "tun0",
            "tap0",
            "utun4",
            "Tailscale",
        ] {
            assert!(
                is_virtual_adapter(virt, None, false),
                "expected virtual name '{virt}' to be flagged virtual"
            );
        }
    }
}
