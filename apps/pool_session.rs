//! Shared closed-pilot session for native clients. No wallet secrets or gateway credentials.
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Instant;
use upow_node::stratum::{run_reviewed_miner, PoolConsent, PoolReview, StratumClientStats};

struct Session {
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<StratumClientStats>>,
    started: Instant,
    review: Arc<PoolReview>,
    end: Option<(&'static str, Instant)>,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn endpoint(server: &str, pin: &str) -> Result<(SocketAddr, upow_node::PeerId), String> {
    let addr = server
        .parse::<SocketAddr>()
        .map_err(|_| "Enter a private IP and port")?;
    let local =
        addr.ip().is_loopback() || matches!(addr.ip(), std::net::IpAddr::V4(ip) if ip.is_private());
    if !local || addr.port() == 0 {
        return Err("Closed pilot requires a private or loopback pool".into());
    }
    if pin.len() != 64
        || !pin.bytes().all(|b| b.is_ascii_hexdigit())
        || pin.bytes().all(|b| b == b'0')
    {
        return Err("Enter the 64-digit hexadecimal pool identity".into());
    }
    let peer = upow_node::PeerId::from_hex(pin).map_err(|_| "Invalid pool identity")?;
    Ok((addr, peer))
}

#[cfg(not(target_os = "android"))]
pub fn active() -> bool {
    SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|s| s.end.is_none())
}

pub fn approve(id: &str) -> Result<Value, String> {
    let mut lock = SESSION.lock().map_err(|_| "Pool session unavailable")?;
    let session = lock.as_mut().ok_or("No pending pool session")?;
    if session.end.is_some() || session.stop.load(Ordering::SeqCst) {
        return Err("Pool session stopped".into());
    }
    session.review.approve(id)?;
    session.started = Instant::now();
    drop(lock);
    Ok(status(false))
}

pub fn status(stop: bool) -> Value {
    let lock = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = lock.as_ref() else {
        return json!({"state":"idle","active":false});
    };
    if stop {
        s.stop.store(true, Ordering::SeqCst);
    }
    let pending = s.review.pending();
    let fallback = pending.as_ref().and_then(|(_, owner)| {
        upow_wallet::encode_owner_address(upow_wallet::AddressNetwork::active(), owner).ok()
    });
    let stats = s.stats.lock().unwrap_or_else(|e| e.into_inner());
    let state = match s.end {
        Some((label, _)) => label,
        None if s.stop.load(Ordering::SeqCst) => "stopping",
        None if pending.is_some() => "review",
        None if stats.jobs_received > 0 => "hashing",
        None => "connecting",
    };
    let elapsed = s
        .end
        .map(|(_, t)| t)
        .unwrap_or_else(Instant::now)
        .duration_since(s.started);
    json!({"state":state,"active":s.end.is_none(),
        "review":pending.map(|(id,_)| id), "fallback":fallback, "unresolved":stats.shares_unresolved,"accepted":stats.shares_accepted,
        "rejected":stats.shares_rejected,"blocks":stats.blocks_found,"jobs":stats.jobs_received,
        "attempts":stats.attempts,"hps":stats.attempts as f64 / elapsed.as_secs_f64().max(1.0)})
}

pub fn start(
    server: &str,
    pin: &str,
    payout: &str,
    threads: usize,
    duty: u8,
    profile: &str,
) -> Result<Value, String> {
    let (addr, peer) = endpoint(server, pin)?;
    let profile = upow_node::stratum::WorkerProfile::parse(profile)?;
    if !(1..=16).contains(&threads) || !(10..=100).contains(&duty) {
        return Err("Check worker count and CPU duty".into());
    }
    let owner = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), payout)
        .map_err(|_| "Invalid testnet payout address")?;
    let mut lock = SESSION.lock().map_err(|_| "Pool session unavailable")?;
    if lock.as_ref().is_some_and(|s| s.end.is_none()) {
        return Err("Wait for the previous session to stop".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Mutex::new(StratumClientStats::default()));
    let review = Arc::new(PoolReview::default());
    let session = Session {
        review: review.clone(),
        stop: stop.clone(),
        stats: stats.clone(),
        started: Instant::now(),
        end: None,
    };
    std::thread::Builder::new()
        .name("upow-pilot".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(|| -> Result<(), String> {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?;
                let policy = upow_node::PeerAuthPolicy {
                    expected_peer_id: Some(peer),
                    ..Default::default()
                };
                runtime.block_on(run_reviewed_miner(
                    addr,
                    owner,
                    "pilot".into(),
                    threads,
                    duty,
                    stop.clone(),
                    policy,
                    stats,
                    profile,
                    PoolConsent::Interactive(review),
                ))?;
                Ok(())
            });
            stop.store(true, Ordering::SeqCst);
            let mut lock = SESSION.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = lock.as_mut() {
                let label = if matches!(result, Ok(Ok(()))) {
                    "disconnected"
                } else {
                    "pool_error"
                };
                s.end = Some((label, Instant::now()));
            }
        })
        .map_err(|_| "Cannot start pool session")?;
    *lock = Some(session);
    drop(lock);
    Ok(status(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_pool_requires_an_independent_pin_and_a_private_socket() {
        let pin = "ab".repeat(32);
        for addr in [
            "192.0.2.1:3333",
            "127.0.0.1:0",
            "example.org:3333",
            "[::]:3333",
        ] {
            assert!(endpoint(addr, &pin).is_err());
        }
        assert!(endpoint("127.0.0.1:3333", "").is_err());
        assert!(endpoint("127.0.0.1:3333", &"0".repeat(64)).is_err());
        assert!(endpoint("192.168.1.2:3333", &pin).is_ok());
        assert!(start("127.0.0.1:3333", &pin, "bad", 1, 25, "mini").is_err());
    }
}
