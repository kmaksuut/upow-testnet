//! Optional DNS bootstrap for the public profile. Peers still pass the normal handshake.
use std::{collections::HashSet, net::Ipv4Addr, time::Duration};

fn eligible(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && (1..224).contains(&a)
        && !matches!(
            (a, b, c),
            (100, 64..=127, _) | (198, 18..=19, _) | (192, 0, 0) | (192, 88, 99)
        )
}

pub fn start(node: upow_node::NodeHandle) {
    if !upow_primitives::PUBLIC_TESTNET {
        return;
    }
    let raw = std::env::var("UPOW_TESTNET_SEEDS").unwrap_or_else(|_| {
        option_env!("UPOW_TESTNET_SEEDS")
            .unwrap_or_default()
            .to_owned()
    });
    let seeds: Vec<_> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| {
            s.contains('.')
                && s.len() <= 253
                && s.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
        .take(4)
        .map(str::to_owned)
        .collect();
    if seeds.is_empty() {
        return;
    }
    tokio::spawn(async move {
        loop {
            let mut seen = HashSet::new();
            for host in &seeds {
                let Ok(Ok(addrs)) = tokio::time::timeout(
                    Duration::from_secs(4),
                    tokio::net::lookup_host((host.as_str(), 14101)),
                )
                .await
                else {
                    continue;
                };
                for addr in addrs
                    .filter(|a| matches!(a.ip(), std::net::IpAddr::V4(v) if eligible(v)))
                    .take(3)
                {
                    if !seen.insert(addr)
                        || node.connected_to(addr)
                        || addr == node.p2p_listen_addr()
                    {
                        continue;
                    }
                    if node.status().await.map_or(true, |s| s.peer_count >= 8) {
                        break;
                    }
                    let _ = node.dial_peer(addr).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn filters_non_public_targets() {
        for s in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "10.1.1.1",
            "192.0.2.1",
            "224.0.0.1",
        ] {
            assert!(!super::eligible(s.parse().unwrap()));
        }
        assert!(super::eligible("8.8.8.8".parse().unwrap()));
    }
}
