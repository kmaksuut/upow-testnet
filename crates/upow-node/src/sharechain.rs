//! Isolated sharechain experiment. No submission or spend authority.
//! The parent chain and budget are local inputs, never selected by an incoming peer.
use crate::p2pool::allocate;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use tokio::net::TcpStream;
use upow_consensus::ChainManifest;
use upow_crypto::{block_id, sha3_384};
use upow_net::{
    NodeIdentity, PeerAuthPolicy, PeerId, PqTlsTransport, TransportBindContext, TransportService,
};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{BlockHeader, Hash384, Target256, TxOutput, U512};

const VERSION: u16 = 1;
const LIMIT: usize = 256;
const MAX_WIRE: usize = 192 * 1024;
const WINDOW: u64 = 34560;
#[derive(Clone, Copy)]
pub struct Anchor {
    pub pool: Hash384,
    pub policy_epoch: u64,
    pub tip: Hash384,
    pub height: u64,
    pub median_time: u64,
    pub target: Target256,
}
impl Anchor {
    fn domain(&self) -> Hash384 {
        let m = ChainManifest::active_network();
        let mut d = b"UPOW-SHARECHAIN-LAB-V1".to_vec();
        for a in [
            &m.chain_id.0[..],
            &m.genesis_id.0,
            &self.pool.0,
            &self.tip.0,
            &self.target.0,
        ] {
            d.extend_from_slice(a);
        }
        for v in [self.policy_epoch, self.height, self.median_time, WINDOW] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        sha3_384(&d)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub parent: String,
    pub owner: String,
    pub timestamp: u64,
    pub nonce: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    version: u16,
    domain: String,
    records: Vec<Share>,
}
#[derive(Clone)]
struct Record {
    data: Share,
    parent: Hash384,
    owner: Hash384,
    work: U512,
    total: U512,
}

#[derive(Clone)]
pub struct Chain {
    anchor: Anchor,
    domain: Hash384,
    tip: Hash384,
    nodes: BTreeMap<Hash384, Record>,
}

impl Chain {
    pub fn new(anchor: Anchor) -> Result<Self, String> {
        let m = ChainManifest::active_network();
        if !anchor.target.is_valid_within(&m.pow_limit)
            || anchor.pool == Hash384::ZERO
            || anchor.height == u64::MAX
            || anchor.tip == Hash384::ZERO
        {
            return Err("invalid local anchor".into());
        }
        let domain = anchor.domain();
        Ok(Self {
            anchor,
            domain,
            tip: domain,
            nodes: BTreeMap::new(),
        })
    }

    pub fn tip(&self) -> Hash384 {
        self.tip
    }
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn weights(&self, mut id: Hash384) -> BTreeMap<Hash384, U512> {
        let mut result = BTreeMap::new();
        let mut left = U512::from_u64(WINDOW);
        while let Some(r) = self.nodes.get(&id) {
            let amount = r.work.min(left);
            let w = result.entry(r.owner).or_insert(U512::ZERO);
            *w = w.checked_add(amount).unwrap();
            left = left.wrapping_sub(amount);
            if left.is_zero() {
                break;
            }
            id = r.parent;
        }
        result
    }

    pub fn payout_preview(&self) -> Vec<TxOutput> {
        allocate(
            upow_consensus::block_subsidy(self.anchor.height + 1),
            &self.weights(self.tip),
        )
    }

    pub fn proposal(&self, owner: Hash384, timestamp: u64) -> Share {
        Share {
            parent: self.tip.to_hex(),
            owner: owner.to_hex(),
            timestamp,
            nonce: 0,
        }
    }

    /// Reconstruct the same shadow template locally. No untrusted body or claimed work.
    pub fn template(&self, s: &Share, now: u64) -> Result<BlockHeader, String> {
        let parent = Hash384::from_hex(&s.parent).map_err(|_| "invalid share parent")?;
        let owner = Hash384::from_hex(&s.owner).map_err(|_| "invalid beneficiary")?;
        if owner == Hash384::ZERO || s.parent != parent.to_hex() || s.owner != owner.to_hex() {
            return Err("noncanonical share".into());
        }
        let last = if parent == self.domain {
            self.anchor.median_time
        } else {
            self.nodes
                .get(&parent)
                .ok_or("missing share parent")?
                .data
                .timestamp
        };
        if s.timestamp <= self.anchor.median_time
            || s.timestamp < last
            || s.timestamp > now.saturating_add(60)
        {
            return Err("timestamp outside policy".into());
        }
        let weights = self.weights(parent);
        let mut outputs = allocate(
            upow_consensus::block_subsidy(self.anchor.height + 1),
            &weights,
        );
        if weights.is_empty() {
            outputs.push(TxOutput {
                owner,
                amount: upow_consensus::block_subsidy(self.anchor.height + 1),
            });
        }
        let mut rewards = b"UPOW-SHARE-OUTPUTS-V1".to_vec();
        for out in outputs {
            rewards.extend_from_slice(&out.owner.0);
            rewards.extend_from_slice(&out.amount.to_le_bytes());
        }
        let mut binding = self.domain.0.to_vec();
        binding.extend_from_slice(&parent.0);
        binding.extend_from_slice(&owner.0);
        let m = ChainManifest::active_network();
        Ok(BlockHeader {
            version: 1,
            chain_id: m.chain_id,
            height: self.anchor.height + 1,
            timestamp: s.timestamp,
            parent_id: self.anchor.tip,
            tx_root: sha3_384(&rewards),
            witness_root: sha3_384(&binding),
            target: self.anchor.target,
            nonce: s.nonce,
        })
    }

    /// Validate a bounded batch, including branches, in topological order. No partial publication.
    pub fn accept(
        &mut self,
        batch: Vec<Share>,
        now: u64,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<(), String> {
        if batch.len() > LIMIT {
            return Err("share batch limit".into());
        }
        let mut next = self.clone();
        let mut queue = batch;
        while !queue.is_empty() {
            let before = queue.len();
            let mut pending = Vec::new();
            for share in queue {
                let parent = Hash384::from_hex(&share.parent).map_err(|_| "bad parent")?;
                if parent != next.domain && !next.nodes.contains_key(&parent) {
                    pending.push(share);
                    continue;
                }
                let header = next.template(&share, now)?;
                let id = block_id(&header.encode());
                if next.nodes.contains_key(&id) {
                    continue;
                }
                if next.len() >= LIMIT {
                    return Err("checkpoint full".into());
                }
                let ev = evaluate_consensus_header_pow(
                    &header,
                    &next.anchor.target,
                    &Target256::POW_LIMIT,
                    scratch,
                )
                .map_err(|e| e.to_string())?;
                if !ev.accepted || ev.block_id != id {
                    return Err("invalid share proof".into());
                }
                let work = next.anchor.target.block_work().ok_or("invalid work")?;
                let prev = next.nodes.get(&parent).map_or(U512::ZERO, |n| n.total);
                let total = prev.checked_add(work).ok_or("work overflow")?;
                let owner = Hash384::from_hex(&share.owner).map_err(|_| "invalid beneficiary")?;
                let best = next.nodes.get(&next.tip).map_or(U512::ZERO, |n| n.total);
                next.nodes.insert(
                    id,
                    Record {
                        data: share,
                        parent,
                        owner,
                        work,
                        total,
                    },
                );
                if total > best || (total == best && id < next.tip) {
                    next.tip = id;
                }
            }
            if pending.len() == before {
                return Err("unresolved share ancestry".into());
            }
            queue = pending;
        }
        *self = next;
        Ok(())
    }

    pub fn checkpoint(&self) -> Result<Vec<u8>, String> {
        let out = serde_json::to_vec(&Batch {
            version: VERSION,
            domain: self.domain.to_hex(),
            records: self.nodes.values().map(|r| r.data.clone()).collect(),
        })
        .map_err(|e| e.to_string())?;
        if out.len() > MAX_WIRE {
            return Err("checkpoint overflow".into());
        }
        Ok(out)
    }

    fn merge(
        &mut self,
        bytes: &[u8],
        now: u64,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<(), String> {
        if bytes.len() > MAX_WIRE {
            return Err("oversize checkpoint".into());
        }
        let batch: Batch = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if batch.version != VERSION || batch.domain != self.domain.to_hex() {
            return Err("sharechain domain mismatch".into());
        }
        self.accept(batch.records, now, scratch)
    }

    pub fn persist(&self, path: &Path) -> Result<(), String> {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        let bytes = self.checkpoint()?;
        tmp.write_all(&sha3_384(&bytes).0)
            .and_then(|_| tmp.write_all(&bytes))
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        std::fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn restore(
        anchor: Anchor,
        path: &Path,
        now: u64,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<Self, String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take((MAX_WIRE + 49) as u64).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() < 48 || sha3_384(&bytes[48..]).0 != bytes[..48] {
            return Err("checkpoint corrupt".into());
        }
        let mut chain = Self::new(anchor)?;
        chain.merge(&bytes[48..], now, scratch)?;
        Ok(chain)
    }

    /// Retain only a verified branch when an operator explicitly closes this experimental epoch.
    pub fn retain_canonical(&mut self) {
        let mut path = BTreeSet::new();
        let mut id = self.tip;
        while let Some(r) = self.nodes.get(&id) {
            path.insert(id);
            id = r.parent;
        }
        self.nodes.retain(|id, _| path.contains(id));
    }

    /// Invalidate all shadow work when the verified L1 anchor changes.
    pub fn reanchor(&mut self, anchor: Anchor) -> Result<(), String> {
        let new = Self::new(anchor)?;
        if new.domain != self.domain {
            *self = new;
        }
        Ok(())
    }

    /// One bounded exchange between explicitly pinned private operators.
    /// The caller runs verification on a dedicated worker with one scratch allocation.
    pub async fn exchange(
        &mut self,
        stream: TcpStream,
        inbound: bool,
        local: &NodeIdentity,
        peer: PeerId,
        now: u64,
        scratch: &mut ConsensusPowScratch,
    ) -> Result<(), String> {
        if !stream
            .local_addr()
            .map_err(|e| e.to_string())?
            .ip()
            .is_loopback()
            || !stream
                .peer_addr()
                .map_err(|e| e.to_string())?
                .ip()
                .is_loopback()
            || peer == local.peer_id()
        {
            return Err("sharechain lab requires different identities on loopback".into());
        }
        let m = ChainManifest::active_network();
        let bind = TransportBindContext {
            service: TransportService::Sharechain,
            protocol_version: VERSION,
            chain_id: m.chain_id,
            genesis_id: m.genesis_id,
        };
        let policy = PeerAuthPolicy {
            expected_peer_id: Some(peer),
            ..Default::default()
        };
        let tls = if inbound {
            PqTlsTransport::accept_with_policy(stream, local, &bind, policy).await
        } else {
            PqTlsTransport::connect_with_policy(stream, local, &bind, policy).await
        }
        .map_err(|e| e.to_string())?;
        let bytes = self.checkpoint()?;
        let (mut read, mut write) = tls.into_split();
        let (recv, sent) = tokio::join!(
            read.recv_app_frame(MAX_WIRE, Duration::from_secs(15)),
            write.send_app_frame(&bytes)
        );
        sent.map_err(|e| e.to_string())?;
        self.merge(&recv.map_err(|e| e.to_string())?, now, scratch)
    }
}
