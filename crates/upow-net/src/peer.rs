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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerObservation {
    pub peer_id: PeerId,
    pub is_outbound: bool,
    pub services: u64,
    pub tip_height: u64,
    pub tip_work: upow_primitives::U512,
    pub last_fresh_contact_unix: u64,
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
        self.observations.insert(
            peer_id,
            PeerObservation {
                peer_id,
                is_outbound,
                services: hello.services,
                tip_height: hello.tip_height,
                tip_work: hello.tip_work,
                last_fresh_contact_unix: now_unix,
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
            .any(|o| now_unix.saturating_sub(o.last_fresh_contact_unix) <= max_age_secs)
    }
}
