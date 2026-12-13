//! The addresses a host puts in its share, so a friend on the same network
//! can join without asking DNS anything.
//!
//! iroh binds wildcard sockets (`0.0.0.0:<port>`), which say where to
//! listen but not where to dial. What a friend needs is this computer's
//! own addresses at that port: its LAN address, and any VPN address
//! (Tailscale's `100.64/10`, ZeroTier's ranges) that the host may share
//! with someone on the same overlay.
//!
//! Container and VM bridges are left out: they're addresses no friend is
//! ever on, and they only make the list confusing.
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Prefixes this machine may be reached on from another computer.
fn is_shareable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback()
                && !v4.is_unspecified()
                && !v4.is_link_local()
                // Docker and Podman's default bridges, and the 172.17/16
                // family that comes with them.
                && !is_container_bridge(v4)
        }
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified() && !v6.is_unicast_link_local(),
    }
}

/// Docker/Podman/Kind's default bridge networks.
fn is_container_bridge(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // 172.17.0.0/16 (docker0) and its neighbours 172.18-31.
    o[0] == 172 && (17..=31).contains(&o[1])
}

/// This machine's own addresses at `port`, unsorted for the caller.
///
/// Nothing here is required for the feature to work: with no addresses at
/// all, iroh's address lookup still finds the host. They only make a join
/// on the same network faster and possible without internet.
pub fn own_addresses(port: u16) -> Vec<SocketAddr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<SocketAddr> = interfaces
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.addr.ip())
        .filter(|ip| is_shareable(*ip))
        .map(|ip| SocketAddr::new(ip, port))
        .collect();
    out.sort_by_key(|a| (a.is_ipv6(), a.ip().to_string()));
    out.dedup();
    out
}

/// Replace each wildcard address in `bound` with this machine's real
/// addresses at the same port; keep any that is already specific.
///
/// `[::]` and `0.0.0.0` are where iroh listens, never what a friend dials.
pub fn dialable(bound: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for addr in bound {
        if addr.ip().is_unspecified() {
            out.extend(own_addresses(addr.port()));
        } else if is_shareable(addr.ip()) {
            out.push(addr);
        }
    }
    // A share with no network at all still has loopback, which is what a
    // second instance on this computer (and the tests) joins by.
    if out.is_empty() {
        out.push(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
    }
    out.retain(|a| a.port() != 0);
    out.sort_by_key(|a| (a.is_ipv6(), a.ip().to_string()));
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_are_replaced_by_real_addresses() {
        let got = dialable([SocketAddr::from((Ipv4Addr::UNSPECIFIED, 53561))]);
        assert!(!got.is_empty(), "some address is advertised");
        assert!(
            got.iter().all(|a| a.port() == 53561),
            "the bound port is kept: {got:?}"
        );
        assert!(
            got.iter().all(|a| !a.ip().is_unspecified()),
            "a wildcard is never advertised: {got:?}"
        );
    }

    #[test]
    fn loopback_is_not_advertised_as_a_lan_address() {
        assert!(!is_shareable(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_shareable(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)));
        assert!(!is_shareable(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
    }

    #[test]
    fn container_bridges_are_left_out() {
        assert!(!is_shareable(IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1))));
        assert!(!is_shareable(IpAddr::V4(Ipv4Addr::new(172, 31, 255, 1))));
        // A real private address that happens to be 172.16/12 stays.
        assert!(is_shareable(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))));
        assert!(is_shareable(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
    }

    #[test]
    fn a_specific_address_is_advertised_as_it_is() {
        let addr = SocketAddr::from(([192, 168, 1, 20], 25580));
        let got = dialable([addr]);
        assert_eq!(got, vec![addr]);
    }

    #[test]
    fn link_local_v6_is_left_out() {
        use std::net::Ipv6Addr;
        let ll = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        assert!(!is_shareable(IpAddr::V6(ll)));
    }
}
