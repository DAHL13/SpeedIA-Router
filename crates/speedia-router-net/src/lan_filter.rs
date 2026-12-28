//! Strict private-LAN IP address filter (Section 5.1, Invariant 2).
//!
//! Only RFC 1918 IPv4 ranges (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`)
//! and IPv6 ULA/link-local ranges (`fc00::/7`, `fe80::/10`) are allowed in production.
//! Loopback (`127.0.0.0/8`, `::1`) is denied unless `allow_loopback_for_tests` is
//! explicitly enabled for hermetic test harnesses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::NetError;

/// Policy governing which IP addresses are permitted on SpeedIA Router LAN sockets.
///
/// Defaults strictly to private LAN ranges only (`allow_loopback_for_tests: false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LanPolicy {
    /// Permits loopback (`127.0.0.0/8` / `::1`) strictly for automated lab/CI tests.
    ///
    /// Must NEVER be enabled by default in production.
    pub allow_loopback_for_tests: bool,
}

impl LanPolicy {
    /// Production policy permitting only RFC 1918 IPv4 and IPv6 ULA/link-local addresses.
    pub const fn strict_private_lan() -> Self {
        Self {
            allow_loopback_for_tests: false,
        }
    }

    /// Explicit lab/CI policy that additionally permits loopback (`127.0.0.1` / `::1`).
    pub const fn with_loopback_for_tests() -> Self {
        Self {
            allow_loopback_for_tests: true,
        }
    }

    /// Returns `true` if `ip` is permitted as a remote peer or connect target under this policy.
    pub fn is_ip_allowed(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => is_allowed_ipv4(v4, self.allow_loopback_for_tests),
            IpAddr::V6(v6) => {
                if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                    return is_allowed_ipv4(mapped_v4, self.allow_loopback_for_tests);
                }
                is_allowed_ipv6(v6, self.allow_loopback_for_tests)
            }
        }
    }

    /// Validates an inbound peer socket address before starting a TLS handshake.
    pub fn validate_peer_addr(&self, addr: SocketAddr) -> Result<(), NetError> {
        if self.is_ip_allowed(addr.ip()) {
            Ok(())
        } else {
            Err(NetError::DisallowedIp {
                ip: addr.ip(),
                direction: "inbound",
            })
        }
    }

    /// Validates an outbound target socket address before opening a TCP connection.
    pub fn validate_connect_addr(&self, addr: SocketAddr) -> Result<(), NetError> {
        if addr.port() == 0 {
            return Err(NetError::InvalidAddress(
                "target port must be in 1..=65535".to_owned(),
            ));
        }
        if !self.is_ip_allowed(addr.ip()) {
            return Err(NetError::DisallowedIp {
                ip: addr.ip(),
                direction: "outbound",
            });
        }
        Ok(())
    }

    /// Validates a local bind socket address for a LAN listener.
    ///
    /// Unspecified addresses (`0.0.0.0` / `::`) are permitted for binding because every
    /// accepted peer is subsequently validated with [`Self::validate_peer_addr`].
    /// Public, multicast, or link-local IPv4 bind addresses are rejected.
    pub fn validate_bind_addr(&self, addr: SocketAddr) -> Result<(), NetError> {
        let ip = addr.ip();
        if ip.is_unspecified() || self.is_ip_allowed(ip) {
            Ok(())
        } else {
            Err(NetError::DisallowedIp {
                ip,
                direction: "bind",
            })
        }
    }
}

/// Returns `true` if `ip` is strictly within RFC 1918 IPv4 or IPv6 ULA (`fc00::/7`) /
/// link-local (`fe80::/10`) private LAN ranges (never loopback, never WAN, never multicast).
pub fn is_private_lan_ip(ip: IpAddr) -> bool {
    LanPolicy::strict_private_lan().is_ip_allowed(ip)
}

fn is_allowed_ipv4(ip: Ipv4Addr, allow_loopback_for_tests: bool) -> bool {
    if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return false;
    }
    if ip.is_loopback() {
        return allow_loopback_for_tests;
    }
    let [a, b, _, _] = ip.octets();
    // RFC 1918: 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

fn is_allowed_ipv6(ip: Ipv6Addr, allow_loopback_for_tests: bool) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if ip.is_loopback() {
        return allow_loopback_for_tests;
    }
    let first = ip.segments()[0];
    // ULA fc00::/7 or unicast link-local fe80::/10
    (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn ip(s: &str) -> IpAddr {
        IpAddr::from_str(s).expect("valid test IP literal")
    }

    #[test]
    fn strict_policy_allows_only_rfc1918_and_ipv6_ula_link_local() {
        let strict = LanPolicy::default();
        assert!(!strict.allow_loopback_for_tests);

        for allowed in [
            "10.0.0.1",
            "10.255.255.254",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "192.168.1.42",
            "::ffff:10.0.0.1",
            "::ffff:172.16.0.1",
            "::ffff:192.168.1.42",
            "fc00::1",
            "fd12:3456:789a::1",
            "fdff::1",
            "fe80::1",
            "febf::1234",
        ] {
            assert!(
                strict.is_ip_allowed(ip(allowed)),
                "expected {allowed} to be allowed"
            );
        }

        for denied in [
            "8.8.8.8",
            "1.1.1.1",
            "172.15.255.255",
            "172.32.0.1",
            "100.64.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "::ffff:169.254.1.1",
            "::ffff:224.0.0.1",
            "::ffff:0.0.0.0",
            "::ffff:255.255.255.255",
            "::ffff:100.64.0.1",
            "::ffff:172.32.0.1",
            "64:ff9b::8.8.8.8",
            "::8.8.8.8",
            "::192.168.1.1",
            "::ffff:0:192.168.1.1",
            "2001:db8::1",
            "2002:c0a8:0101::1",
            "fec0::1",
            "fbff::1",
            "fe00::1",
            "fe7f::1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "255.255.255.255",
            "2001:4860:4860::8888",
            "ff02::1",
        ] {
            assert!(
                !strict.is_ip_allowed(ip(denied)),
                "expected {denied} to be rejected"
            );
        }
    }

    #[test]
    fn test_policy_enables_loopback_without_allowing_public_wan() {
        let test_policy = LanPolicy::with_loopback_for_tests();
        assert!(test_policy.is_ip_allowed(ip("127.0.0.1")));
        assert!(test_policy.is_ip_allowed(ip("::1")));
        assert!(test_policy.is_ip_allowed(ip("::ffff:127.0.0.1")));
        assert!(test_policy.is_ip_allowed(ip("192.168.1.10")));

        assert!(!test_policy.is_ip_allowed(ip("8.8.8.8")));
        assert!(!test_policy.is_ip_allowed(ip("::ffff:8.8.8.8")));
        assert!(!test_policy.is_ip_allowed(ip("2001:4860::8888")));
        assert!(!test_policy.is_ip_allowed(ip("0.0.0.0")));
    }

    #[test]
    fn bind_and_connect_validators_enforce_boundaries() {
        let strict = LanPolicy::strict_private_lan();
        assert!(
            strict
                .validate_bind_addr("0.0.0.0:4668".parse().expect("addr"))
                .is_ok()
        );
        assert!(
            strict
                .validate_bind_addr("[::]:4668".parse().expect("addr"))
                .is_ok()
        );
        assert!(
            strict
                .validate_bind_addr("192.168.1.5:4668".parse().expect("addr"))
                .is_ok()
        );
        for bad_bind in [
            "8.8.8.8:4668",
            "127.0.0.1:4668",
            "[::1]:4668",
            "169.254.1.1:4668",
            "[::ffff:0.0.0.0]:4668",
            "[::ffff:8.8.8.8]:4668",
        ] {
            assert!(
                strict
                    .validate_bind_addr(bad_bind.parse().expect("addr"))
                    .is_err(),
                "must reject bind {bad_bind}"
            );
        }
        assert!(
            strict
                .validate_connect_addr("0.0.0.0:4668".parse().expect("addr"))
                .is_err()
        );
        assert!(
            strict
                .validate_connect_addr("192.168.1.5:0".parse().expect("addr"))
                .is_err()
        );
        assert!(
            strict
                .validate_connect_addr("192.168.1.5:4668".parse().expect("addr"))
                .is_ok()
        );
    }
}
