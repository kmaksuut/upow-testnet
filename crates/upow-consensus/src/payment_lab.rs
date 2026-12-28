//! Offline execution against disposable UTXOs. No wallet, RPC or broadcast.
use crate::*;
use std::collections::BTreeMap;
use upow_crypto::{sha256, MlDsa44KeyPair as Key};
use upow_primitives::{Hash384, OutPoint, Transaction, TxOutput, LOCK_MODE_ABSOLUTE_HEIGHT};

struct View {
    base: RefChainState,
    coins: BTreeMap<OutPoint, UtxoRecord>,
}
impl ChainReadView for View {
    fn manifest(&self) -> &ChainManifest {
        self.base.manifest()
    }
    fn tip(&self) -> &TipInfo {
        self.base.tip()
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        Ok(vec![self.tip().timestamp])
    }
    fn total_minted(&self) -> u64 {
        0
    }
    fn total_burned(&self) -> u64 {
        0
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        Ok(self.coins.get(op).cloned())
    }
}
type ResultOf<T> = Result<T, ConsensusError>;
impl View {
    fn check(&self, tx: &Transaction, h: u64) -> ResultOf<ValidatedNormalTx> {
        validate_normal_tx_against_view(self, tx, h)
    }
    fn apply(&mut self, tx: &Transaction, h: u64) -> ResultOf<Hash384> {
        let delta = self.check(tx, h)?;
        for (op, _) in delta.spent {
            self.coins.remove(&op);
        }
        self.coins.extend(delta.created);
        Ok(delta.txid)
    }
    fn seed(&mut self, n: u8, owner: Hash384) -> (OutPoint, UtxoRecord) {
        let op = OutPoint {
            txid: Hash384([n; 48]),
            output_index: 0,
        };
        let rec = UtxoRecord {
            owner,
            amount: 1_000_000,
            created_height: 1,
            is_coinbase: false,
        };
        self.coins.insert(op, rec.clone());
        (op, rec)
    }
}

/// A local appointment stores only a signed sweep for one exact commitment.
pub struct Appointment {
    pub commitment: Hash384,
    pub delay: u64,
    pub sweep: Transaction,
}

impl Appointment {
    /// Caller provides a confirmed transaction ID and its current active-chain height.
    pub fn respond(&self, txid: Hash384, confirmed: u64, next: u64) -> Option<&Transaction> {
        if txid != self.commitment
            || next <= confirmed
            || next >= confirmed.checked_add(self.delay)?
        {
            return None;
        }
        Some(&self.sweep)
    }
}

/// Route from node 0 to node 3 over two independent two-hop paths.
/// Each leg is bounded by outbound liquidity. No partial plan on failure.
pub fn split_payment(amount: u64, capacity: [[u64; 2]; 2]) -> Option<[u64; 2]> {
    if amount == 0 {
        return None;
    }
    let a = amount.min(capacity[0][0]).min(capacity[0][1]);
    let b = amount - a;
    (b <= capacity[1][0].min(capacity[1][1])).then_some([a, b])
}

fn ensure(ok: bool) -> ResultOf<()> {
    if ok {
        Ok(())
    } else {
        Err(ConsensusError::RevocableDelayVerificationFailed)
    }
}

pub fn run(amount: u64) -> ResultOf<String> {
    let mut lab = ChainManifest::devnet_08_a();
    lab.network_name = "UPOW-OFFLINE-LAB";
    lab.chain_id = upow_crypto::chain_id_from_name(lab.network_name);
    let mut v = View {
        base: RefChainState::new_from_manifest(lab),
        coins: BTreeMap::new(),
    };
    let id = v.manifest().chain_id;
    let key = || Key::generate().map_err(|_| ConsensusError::InvalidSignature);
    let keys = [key()?, key()?, key()?, key()?];
    let [a, b, c, d] = &keys;
    let output = |k: &Key| {
        vec![TxOutput {
            owner: k.owner(),
            amount: 999_000,
        }]
    };
    let policy = MultisigPolicy::new(2, vec![a.owner(), b.owner(), c.owner()])?;
    let (op, u) = v.seed(1, policy.owner());
    let spend = policy.build_spend_tx(id, op, &u, &[a, c], output(d), 1000, 0)?;
    v.apply(&spend, 2)?;
    ensure(v.check(&spend, 3).is_err())?;

    let lock = TimelockContract::relative(10, a.owner())?;
    let (op, u) = v.seed(2, lock.owner());
    let spend = lock.build_spend_tx(id, op, &u, a, output(b), 1000, 0)?;
    ensure(v.check(&spend, 10).is_err())?;
    v.apply(&spend, 11)?;

    // Two synthetic legs with staggered refund heights. Never reuse this demo secret.
    let secret = [7u8; 32];
    for (n, from, to, expiry) in [(3, a, b, 80), (4, b, a, 50)] {
        let lock = AtomicSwapHtlc::new_sha256(
            sha256(&secret),
            to.owner(),
            from.owner(),
            LOCK_MODE_ABSOLUTE_HEIGHT,
            expiry,
        )?;
        let (op, u) = v.seed(n, lock.owner());
        let refund = lock.build_refund_tx(id, op, &u, from, output(from), 1000)?;
        ensure(v.check(&refund, expiry - 1).is_err())?;
        v.check(&refund, expiry)?;
        let claim = lock.build_claim_tx(id, op, &u, secret, to, output(to), 1000)?;
        v.apply(&claim, 12)?;
        ensure(v.check(&refund, expiry).is_err())?;
    }

    let parts = split_payment(amount, [[300000, 300000], [300000, 300000]])
        .ok_or(ConsensusError::AmountOverflow)?;
    let mut watched = 0;
    for (i, (from, to, part)) in [
        (a, b, parts[0]),
        (b, d, parts[0]),
        (a, c, parts[1]),
        (c, d, parts[1]),
    ]
    .into_iter()
    .enumerate()
    {
        if part == 0 {
            continue;
        }
        let (op, u) = v.seed(10 + i as u8, from.owner());
        let cfg = ChannelConfig {
            chain_id: id,
            alice_owner: from.owner(),
            bob_owner: to.owner(),
            capacity: 900000,
            csv_delay_blocks: 12,
            commitment_fee: 1000,
        };
        let (mut channel, funding) =
            LightningChannel::open(cfg, op, &u, from, 1000, 13, 300000, from, to)?;
        v.apply(&funding, 13)?;
        let revoked = channel.latest_alice_commit.tx.clone();
        let old = v.check(&revoked, 14)?.txid;
        channel.pay(ChannelSide::Alice, part, from, to)?;
        ensure(channel.bob_balance == 599000 + part && channel.alice_balance == 300000 - part)?;
        let latest = v.check(&channel.latest_alice_commit.tx, 14)?.txid;
        let close = channel.cooperative_close(from, to, 1000)?;
        v.check(&close, 14)?;
        let tower = Appointment {
            commitment: old,
            delay: 12,
            sweep: channel.build_penalty_justice_tx(
                ChannelSide::Bob,
                &revoked,
                14,
                to.owner(),
                1000,
            )?,
        };
        ensure(tower.respond(latest, 14, 15).is_none() && tower.respond(old, 14, 26).is_none())?;
        let observed = v.apply(&revoked, 14)?;
        let justice = tower
            .respond(observed, 14, 15)
            .ok_or(ConsensusError::RevocableDelayVerificationFailed)?;
        v.apply(justice, 15)?;
        ensure(v.check(justice, 16).is_err())?;
        watched += 1;
    }
    Ok(format!("Offline only | 2 of 3 signatures verified | Relative lock released at 11 | Two HTLC claims verified, refund boundaries checked | Route A-B-D {} uni, A-C-D {} uni | {} signed channel updates and cooperative closes checked | {} revoked states swept on alternative dispute paths. No funds moved.",parts[0],parts[1],watched,watched))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacity_guards() {
        let cap = [[5, 3], [4, 5]];
        assert_eq!(split_payment(0, cap), None);
        assert_eq!(split_payment(7, cap), Some([3, 4]));
        assert_eq!(split_payment(8, cap), None);
        assert_eq!(split_payment(u64::MAX, cap), None);
    }
    #[test]
    fn disputes_and_routes() {
        for amount in [1, 300000, 450000, 600000] {
            run(amount).unwrap();
        }
    }
}

/// Compute an owner commitment from public data only, without a wallet.
pub fn inspect(spec: &str) -> Result<String, String> {
    if spec.len() > 1700 {
        return Err("Policy exceeds 1700 bytes".into());
    }
    let parts = spec.split_ascii_whitespace().collect::<Vec<_>>();
    let owner =
        |s: &str| Hash384::from_hex(s).map_err(|_| "Expected a public owner ID (96 hex digits)");
    let height = |s: &str| s.parse::<u64>().map_err(|_| "Expected a height in blocks");
    let bad = |e: ConsensusError| e.to_string();
    let result = match parts.as_slice() {
        ["absolute", n, key] => TimelockContract::absolute(height(n)?, owner(key)?)
            .map_err(bad)?
            .owner(),
        ["relative", n, key] => TimelockContract::relative(height(n)?, owner(key)?)
            .map_err(bad)?
            .owner(),
        ["multisig", k, keys @ ..] => {
            let threshold = k.parse::<u8>().map_err(|_| "Invalid threshold")?;
            let owners = keys
                .iter()
                .map(|s| owner(s))
                .collect::<Result<Vec<_>, _>>()?;
            let policy = MultisigPolicy::new(threshold, owners).map_err(bad)?;
            if policy.member_owners.len() != keys.len() {
                return Err("Duplicate owner".into());
            }
            policy.owner()
        }
        ["htlc", expiry, hash, to, refund] => {
            let digest = upow_primitives::Hash256::from_hex(hash)
                .map_err(|_| "Expected a 64-digit SHA-256 digest")?;
            let (to, refund) = (owner(to)?, owner(refund)?);
            if to == refund {
                return Err("Use distinct recipient and refund owners".into());
            }
            AtomicSwapHtlc::new_sha256(
                digest,
                to,
                refund,
                LOCK_MODE_ABSOLUTE_HEIGHT,
                height(expiry)?,
            )
            .map_err(bad)?
            .owner()
        }
        _ => {
            return Err(
                "Expected absolute, relative, multisig or htlc with public parameters".into(),
            )
        }
    };
    Ok(result.to_hex())
}

#[test]
fn policy_inspection() {
    let a = "01".repeat(48);
    let b = "02".repeat(48);
    let h = "03".repeat(32);
    let one = inspect(&format!("multisig 2 {a} {b}")).unwrap();
    assert_eq!(one, inspect(&format!("multisig 2 {b} {a}")).unwrap());
    assert!(inspect(&format!("multisig 1 {a} {a}")).is_err());
    assert_ne!(
        inspect(&format!("absolute 3 {a}")).unwrap(),
        inspect(&format!("relative 3 {a}")).unwrap()
    );
    assert!(inspect(&format!("htlc 20 {h} {a} {b}")).is_ok());
    assert!(inspect(&format!("relative 0 {a}")).is_err());
}

#[cfg(all(test, feature = "public-testnet"))]
#[test]
fn testnet_accepts_l1_policies_but_refuses_channel_witnesses() -> ResultOf<()> {
    let mut v = View {
        base: RefChainState::new_devnet_genesis(),
        coins: BTreeMap::new(),
    };
    let id = v.manifest().chain_id;
    let a = Key::generate().unwrap();
    let b = Key::generate().unwrap();
    let payout = || {
        vec![TxOutput {
            owner: b.owner(),
            amount: 999_990,
        }]
    };
    let policy = MultisigPolicy::new(2, vec![a.owner(), b.owner()])?;
    let (op, coin) = v.seed(1, policy.owner());
    v.apply(
        &policy.build_spend_tx(id, op, &coin, &[&a, &b], payout(), 10, 0)?,
        2,
    )?;
    let lock = TimelockContract::absolute(10, a.owner())?;
    let (op, coin) = v.seed(2, lock.owner());
    let tx = lock.build_spend_tx(id, op, &coin, &a, payout(), 10, 0)?;
    assert!(v.check(&tx, 9).is_err());
    v.apply(&tx, 10)?;
    let secret = [7u8; 32];
    let policy = AtomicSwapHtlc::new_sha256(
        sha256(&secret),
        b.owner(),
        a.owner(),
        LOCK_MODE_ABSOLUTE_HEIGHT,
        50,
    )?;
    let (op, coin) = v.seed(3, policy.owner());
    v.apply(
        &policy.build_claim_tx(id, op, &coin, secret, &b, payout(), 10)?,
        11,
    )?;
    let cfg = ChannelConfig {
        chain_id: id,
        alice_owner: a.owner(),
        bob_owner: b.owner(),
        capacity: 900000,
        csv_delay_blocks: 12,
        commitment_fee: 1000,
    };
    let (op, coin) = v.seed(4, a.owner());
    let (mut channel, funding) =
        LightningChannel::open(cfg, op, &coin, &a, 1000, 13, 300000, &a, &b)?;
    v.apply(&funding, 13)?;
    let old = channel.latest_alice_commit.clone();
    channel.pay(ChannelSide::Alice, 100, &a, &b)?;
    let penalty =
        channel.build_penalty_justice_tx(ChannelSide::Bob, &old.tx, 14, b.owner(), 1000)?;
    let delayed = channel.claim_delayed_local(&old, 14, &a, a.owner(), 1000)?;
    for tx in [penalty, delayed] {
        assert!(matches!(
            v.check(&tx, 30),
            Err(ConsensusError::ExperimentalWitness)
        ));
    }
    Ok(())
}
