//! Bounded peer manager, abuse scoring with decay, duplicate/self-connection rejection,
//! and handshake validation.
//!
//! NEVER bans on `SoftFuture`, `MissingDependency`, `PrunedOrUnavailable`, `ResourceLimit`, or `IoOrDb`!

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::identity::PeerId;
use crate::wire::{HelloMsg, P2P_PROTOCOL_VERSION};
use upow_primitives::{Hash256, Hash384};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerLimits {
    pub max_inbound: usize,
    pub max_outbound: usize,
    pub max_per_ip_group: usize,
    pub max_banned_entries: usize,
    pub ban_threshold: u32,
    pub ban_duration: Duration,
}

impl PeerLimits {
    pub fn low_mem_1gib() -> Self {
        Self {
            max_inbound: 4,
            max_outbound: 4,
            max_per_ip_group: 4, // loopback pilot allows multiple local ports
            max_banned_entries: 256,
            ban_threshold: 100,
            ban_duration: Duration::from_secs(600),
        }
    }

    pub fn balanced_2gib() -> Self {
        Self {
            max_inbound: 8,
            max_outbound: 8,
            max_per_ip_group: 4,
            max_banned_entries: 512,
            ban_threshold: 100,
            ban_duration: Duration::from_secs(600),
        }
    }

    pub fn desktop() -> Self {
        Self {
            max_inbound: 16,
            max_outbound: 12,
            max_per_ip_group: 4,
            max_banned_entries: 1024,
            ban_threshold: 100,
            ban_duration: Duration::from_secs(600),
        }
    }
}

/// Only provable abuse classes carry score penalties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbuseKind {
    InvalidWire,
    UnsolicitedBody,
    RepeatedTimeout,
    ProvablyInvalidConsensus,
}

impl AbuseKind {
    pub fn points(self) -> u32 {
        match self {
            AbuseKind::InvalidWire => 20,
            AbuseKind::UnsolicitedBody => 25,
            AbuseKind::RepeatedTimeout => 10,
            AbuseKind::ProvablyInvalidConsensus => 100,
        }
    }
}

/// Evidence class for the most recent chain-agreement check with a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainEvidenceKind {
    None,
    LimitedLegacy,
    CompatibleEmptyHeaders,
    VerifiedTipOrHeaders,
}

impl ChainEvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChainEvidenceKind::None => "none",
            ChainEvidenceKind::LimitedLegacy => "limited_legacy",
            ChainEvidenceKind::CompatibleEmptyHeaders => "compatible_empty_headers",
            ChainEvidenceKind::VerifiedTipOrHeaders => "verified_tip_or_headers",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerObservation {
    pub peer_id: PeerId,
    pub is_outbound: bool,
    pub services: u64,
    pub tip_height: u64,
    pub tip_work: upow_primitives::U512,
    pub last_fresh_contact_unix: u64,
    pub last_transport_pong_unix: Option<u64>,
    pub last_transport_pong_instant: Option<Instant>,
    pub last_chain_check_unix: Option<u64>,
    pub last_chain_check_instant: Option<Instant>,
    pub last_accepted_block_unix: Option<u64>,
    pub chain_evidence: ChainEvidenceKind,
    pub clock_skew_advisory_secs: Option<i64>,
    pub pending_ping: Option<(u64, Instant)>,
}

struct ScoreEntry {
    score: u32,
    last_updated: Instant,
}

pub struct PeerRegistry {
    local_peer_id: PeerId,
    expected_chain_id: Hash256,
    expected_genesis_id: Hash384,
    limits: PeerLimits,
    inbound: BTreeSet<PeerId>,
    outbound: BTreeSet<PeerId>,
    observations: BTreeMap<PeerId, PeerObservation>,
    ip_groups: BTreeMap<IpGroup, usize>,
    scores: BTreeMap<PeerId, ScoreEntry>,
    banned_until: BTreeMap<PeerId, Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum IpGroup {
    V4([u8; 2]),
    V6([u8; 4]),
    Loopback,
}

impl IpGroup {
    fn from_ip(ip: IpAddr) -> Self {
        if ip.is_loopback() {
            return IpGroup::Loopback;
        }
        match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                IpGroup::V4([o[0], o[1]])
            }
            IpAddr::V6(v6) => {
                let o = v6.octets();
                IpGroup::V6([o[0], o[1], o[2], o[3]])
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionError {
    SelfConnection,
    DuplicatePeer,
    Banned,
    SlotsFull,
    IpGroupCap,
    WrongVersion,
    WrongNetwork,
    WrongGenesis,
}

impl PeerRegistry {
    pub fn new(
        local_peer_id: PeerId,
        expected_chain_id: Hash256,
        expected_genesis_id: Hash384,
        limits: PeerLimits,
    ) -> Self {
        Self {
            local_peer_id,
            expected_chain_id,
            expected_genesis_id,
            limits,
            inbound: BTreeSet::new(),
            outbound: BTreeSet::new(),
            observations: BTreeMap::new(),
            ip_groups: BTreeMap::new(),
            scores: BTreeMap::new(),
            banned_until: BTreeMap::new(),
        }
    }

    pub fn validate_hello(&self, hello: &HelloMsg) -> Result<(), AdmissionError> {
        if hello.protocol_version != P2P_PROTOCOL_VERSION {
            return Err(AdmissionError::WrongVersion);
        }
        if hello.chain_id != self.expected_chain_id {
            return Err(AdmissionError::WrongNetwork);
        }
        if hello.genesis_id != self.expected_genesis_id {
            return Err(AdmissionError::WrongGenesis);
        }
        Ok(())
    }

    pub fn admit_peer(
        &mut self,
        peer_id: PeerId,
        ip: IpAddr,
        is_outbound: bool,
        hello: &HelloMsg,
        now: Instant,
    ) -> Result<(), AdmissionError> {
        if peer_id == self.local_peer_id {
            return Err(AdmissionError::SelfConnection);
        }
        if let Some(until) = self.banned_until.get(&peer_id).copied() {
            if now < until {
                return Err(AdmissionError::Banned);
            }
            self.banned_until.remove(&peer_id);
        }
        if self.inbound.contains(&peer_id) || self.outbound.contains(&peer_id) {
            return Err(AdmissionError::DuplicatePeer);
        }
        self.validate_hello(hello)?;
        if is_outbound {
            if self.outbound.len() >= self.limits.max_outbound {
                return Err(AdmissionError::SlotsFull);
            }
        } else if self.inbound.len() >= self.limits.max_inbound {
            return Err(AdmissionError::SlotsFull);
        }
        let grp = IpGroup::from_ip(ip);
        let cnt = self.ip_groups.get(&grp).copied().unwrap_or(0);
        if cnt >= self.limits.max_per_ip_group {
            return Err(AdmissionError::IpGroupCap);
        }
        if is_outbound {
            self.outbound.insert(peer_id);
        } else {
            self.inbound.insert(peer_id);
        }
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let clock_skew = if hello.unix_time_advisory > 0 && now_unix > 0 {
            Some((hello.unix_time_advisory as i128 - now_unix as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64)
        } else {
            None
        };
        self.observations.insert(
            peer_id,
            PeerObservation {
                peer_id,
                is_outbound,
                services: hello.services,
                tip_height: hello.tip_height,
                tip_work: hello.tip_work,
                last_fresh_contact_unix: now_unix,
                last_transport_pong_unix: Some(now_unix),
                last_transport_pong_instant: Some(now),
                last_chain_check_unix: Some(now_unix),
                last_chain_check_instant: Some(now),
                last_accepted_block_unix: None,
                chain_evidence: ChainEvidenceKind::LimitedLegacy,
                clock_skew_advisory_secs: clock_skew,
                pending_ping: None,
            },
        );
        self.ip_groups.insert(grp, cnt + 1);
        Ok(())
    }

    pub fn disconnect_peer(&mut self, peer_id: PeerId, ip: IpAddr) {
        self.observations.remove(&peer_id);
        let removed = self.inbound.remove(&peer_id) || self.outbound.remove(&peer_id);
        if removed {
            let grp = IpGroup::from_ip(ip);
            if let Some(cnt) = self.ip_groups.get_mut(&grp) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    self.ip_groups.remove(&grp);
                }
            }
        }
    }

    /// Records provable abuse with exponential-like linear decay (1 pt per 10 s).
    /// Returns `true` if peer reached ban threshold.
    pub fn record_abuse(&mut self, peer_id: PeerId, kind: AbuseKind, now: Instant) -> bool {
        let entry = self.scores.entry(peer_id).or_insert(ScoreEntry {
            score: 0,
            last_updated: now,
        });
        let elapsed_secs = now.saturating_duration_since(entry.last_updated).as_secs();
        let decay = (elapsed_secs / 10) as u32;
        entry.score = entry
            .score
            .saturating_sub(decay)
            .saturating_add(kind.points());
        entry.last_updated = now;
        if entry.score >= self.limits.ban_threshold {
            if self.banned_until.len() >= self.limits.max_banned_entries {
                if let Some(oldest) = self.banned_until.keys().next().copied() {
                    self.banned_until.remove(&oldest);
                }
            }
            self.banned_until
                .insert(peer_id, now + self.limits.ban_duration);
            entry.score = 0;
            return true;
        }
        false
    }

    pub fn is_banned(&self, peer_id: PeerId, now: Instant) -> bool {
        self.banned_until
            .get(&peer_id)
            .is_some_and(|&until| now < until)
    }

    pub fn peer_count(&self) -> usize {
        self.inbound.len() + self.outbound.len()
    }

    /// Refreshes a connected peer's fresh-contact timestamp and optionally raises observed tip.
    /// Call ONLY after validated block acceptance or validated header agreement — never on raw unvalidated bytes.
    pub fn record_peer_contact(
        &mut self,
        peer_id: PeerId,
        height_work: Option<(u64, upow_primitives::U512)>,
        now_unix: u64,
    ) {
        if let Some(obs) = self.observations.get_mut(&peer_id) {
            obs.last_fresh_contact_unix = obs.last_fresh_contact_unix.max(now_unix);
            if let Some((h, w)) = height_work {
                if w > obs.tip_work || (w == obs.tip_work && h > obs.tip_height) {
                    obs.tip_height = h;
                    obs.tip_work = w;
                }
            }
        }
    }

    /// Records an active outbound Ping challenge token for this peer session.
    pub fn issue_ping(&mut self, peer_id: PeerId, token: u64, now: Instant) {
        if let Some(obs) = self.observations.get_mut(&peer_id) {
            obs.pending_ping = Some((token, now));
        }
    }

    /// Verifies an incoming Pong matches the active challenge token for this peer session.
    /// Unmatched or duplicate Pongs return `false` and NEVER refresh transport liveness.
    pub fn record_pong(
        &mut self,
        peer_id: PeerId,
        token: u64,
        now: Instant,
        now_unix: u64,
    ) -> bool {
        let Some(obs) = self.observations.get_mut(&peer_id) else {
            return false;
        };
        let Some((expected, _sent)) = obs.pending_ping else {
            return false;
        };
        if expected != token {
            return false;
        }
        obs.pending_ping = None;
        obs.last_transport_pong_instant = Some(now);
        if now_unix > 0 {
            obs.last_transport_pong_unix = Some(
                obs.last_transport_pong_unix
                    .map_or(now_unix, |prev| prev.max(now_unix)),
            );
        }
        true
    }

    /// Returns peer IDs whose in-flight Ping exceeded `deadline`.
    pub fn timed_out_ping_peers(&self, now: Instant, deadline: Duration) -> Vec<PeerId> {
        self.observations
            .values()
            .filter(|o| {
                o.pending_ping
                    .is_some_and(|(_, sent)| now.saturating_duration_since(sent) >= deadline)
            })
            .map(|o| o.peer_id)
            .collect()
    }

    /// Records a validated chain-agreement check (either validated non-empty headers/accepted block
    /// or a compatible empty `Headers` reply matched to our in-flight `GetHeaders` request).
    pub fn record_chain_check_agreement(
        &mut self,
        peer_id: PeerId,
        now: Instant,
        now_unix: u64,
        compatible_empty: bool,
    ) {
        if let Some(obs) = self.observations.get_mut(&peer_id) {
            obs.last_chain_check_instant = Some(now);
            if now_unix > 0 {
                obs.last_chain_check_unix = Some(
                    obs.last_chain_check_unix
                        .map_or(now_unix, |prev| prev.max(now_unix)),
                );
                obs.last_fresh_contact_unix = obs.last_fresh_contact_unix.max(now_unix);
            }
            obs.chain_evidence = if compatible_empty {
                ChainEvidenceKind::CompatibleEmptyHeaders
            } else {
                ChainEvidenceKind::VerifiedTipOrHeaders
            };
        }
    }

    /// Records a validated block accepted from this peer (updates both chain check & accepted block time).
    pub fn record_validated_block_from_peer(
        &mut self,
        peer_id: PeerId,
        height: u64,
        work: upow_primitives::U512,
        now: Instant,
        now_unix: u64,
    ) {
        if let Some(obs) = self.observations.get_mut(&peer_id) {
            obs.last_accepted_block_unix = Some(
                obs.last_accepted_block_unix
                    .map_or(now_unix, |prev| prev.max(now_unix)),
            );
            obs.last_chain_check_instant = Some(now);
            obs.last_chain_check_unix = Some(
                obs.last_chain_check_unix
                    .map_or(now_unix, |prev| prev.max(now_unix)),
            );
            obs.last_fresh_contact_unix = obs.last_fresh_contact_unix.max(now_unix);
            obs.chain_evidence = ChainEvidenceKind::VerifiedTipOrHeaders;
            if work > obs.tip_work || (work == obs.tip_work && height > obs.tip_height) {
                obs.tip_height = height;
                obs.tip_work = work;
            }
        }
    }

    /// True if at least one peer answered a matched Ping within `max_age` (monotonic clock).
    pub fn has_responsive_peer(&self, now: Instant, max_age: Duration) -> bool {
        self.observations.values().any(|o| {
            o.last_transport_pong_instant
                .is_some_and(|t| now.saturating_duration_since(t) <= max_age)
        })
    }

    /// Number of connected peers with a matched Pong within `max_age` (monotonic clock).
    pub fn responsive_peer_count(&self, now: Instant, max_age: Duration) -> usize {
        self.observations
            .values()
            .filter(|o| {
                o.last_transport_pong_instant
                    .is_some_and(|t| now.saturating_duration_since(t) <= max_age)
            })
            .count()
    }

    /// True if at least one peer completed a validated chain check within `max_age` (monotonic clock).
    pub fn has_fresh_chain_agreement(&self, now: Instant, max_age: Duration) -> bool {
        self.observations.values().any(|o| {
            o.last_chain_check_instant
                .is_some_and(|t| now.saturating_duration_since(t) <= max_age)
        })
    }

    pub fn last_transport_pong_unix(&self) -> Option<u64> {
        self.observations
            .values()
            .filter_map(|o| o.last_transport_pong_unix)
            .max()
    }

    pub fn last_transport_pong_age_ms(&self, now: Instant) -> Option<u64> {
        self.observations
            .values()
            .filter_map(|o| {
                o.last_transport_pong_instant
                    .map(|t| now.saturating_duration_since(t).as_millis() as u64)
            })
            .min()
    }

    pub fn last_chain_check_unix(&self) -> Option<u64> {
        self.observations
            .values()
            .filter_map(|o| o.last_chain_check_unix)
            .max()
    }

    pub fn last_chain_check_age_ms(&self, now: Instant) -> Option<u64> {
        self.observations
            .values()
            .filter_map(|o| {
                o.last_chain_check_instant
                    .map(|t| now.saturating_duration_since(t).as_millis() as u64)
            })
            .min()
    }

    pub fn last_accepted_block_unix(&self) -> Option<u64> {
        self.observations
            .values()
            .filter_map(|o| o.last_accepted_block_unix)
            .max()
    }

    pub fn best_chain_evidence(&self) -> ChainEvidenceKind {
        let mut best = ChainEvidenceKind::None;
        for o in self.observations.values() {
            match (best, o.chain_evidence) {
                (_, ChainEvidenceKind::VerifiedTipOrHeaders) => {
                    return ChainEvidenceKind::VerifiedTipOrHeaders;
                }
                (ChainEvidenceKind::None | ChainEvidenceKind::LimitedLegacy, ChainEvidenceKind::CompatibleEmptyHeaders) => {
                    best = ChainEvidenceKind::CompatibleEmptyHeaders;
                }
                (ChainEvidenceKind::None, ChainEvidenceKind::LimitedLegacy) => {
                    best = ChainEvidenceKind::LimitedLegacy;
                }
                _ => {}
            }
        }
        best
    }

    pub fn max_abs_clock_skew_secs(&self) -> Option<i64> {
        self.observations
            .values()
            .filter_map(|o| o.clock_skew_advisory_secs)
            .max_by_key(|v| v.unsigned_abs())
    }

    pub fn observations(&self) -> Vec<PeerObservation> {
        self.observations.values().cloned().collect()
    }

    pub fn best_peer_work(&self) -> upow_primitives::U512 {
        self.observations
            .values()
            .map(|o| o.tip_work)
            .max()
            .unwrap_or(upow_primitives::U512::ZERO)
    }

    pub fn last_fresh_contact_unix(&self) -> Option<u64> {
        self.observations
            .values()
            .map(|o| o.last_fresh_contact_unix)
            .max()
    }

    /// True if at least one connected remote peer had fresh contact within `max_age_secs`.
    pub fn has_fresh_peer(&self, now_unix: u64, max_age_secs: u64) -> bool {
        self.observations
            .values()
            .any(|o| {
                o.last_fresh_contact_unix > 0
                    && o.last_fresh_contact_unix <= now_unix.saturating_add(300)
                    && now_unix.saturating_sub(o.last_fresh_contact_unix) <= max_age_secs
            })
    }
}
