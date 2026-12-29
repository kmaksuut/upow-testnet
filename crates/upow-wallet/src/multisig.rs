//! Real single-party portable `m-of-n` ML-DSA-44 multisig workflow for `UPOW-TESTNET-2`.
//!
//! Security guarantees:
//! - Canonical sorted unique participant commitments (`1 <= m <= n <= 16`).
//! - Never accepts two private keys in one call: each participant signs an exported
//!   `MultisigProposal` independently on their own device.
//! - Verifies every partial signature and exact proposal/chain/expiry binding before merging.
//! - Produces a canonical `TX_VERSION_V2` transaction using `ExtendedAuthGroup::Multisig`.

use serde::{Deserialize, Serialize};
use upow_consensus::UtxoRecord;
use upow_crypto::{
    auth_message, multisig_owner_commitment, owner_commitment, sha3_384, tx_id, InputRecord,
    MlDsa44KeyPair, MlDsa44PublicKey, MlDsa44Signature,
};
use upow_primitives::{
    ExtendedAuthGroup, Hash256, Hash384, MultisigSigEntry, NormalTxBody, OutPoint, Transaction,
    TxBody, TxInput, TxOutput, TxWitness, MAX_MULTISIG_SIGNERS, MLDSA44_PUBLIC_KEY_LEN,
    MLDSA44_SIGNATURE_LEN, TX_VERSION_V2,
};

use crate::address::{decode_owner_address, encode_owner_address, AddressNetwork};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultisigDescriptor {
    pub schema_version: u32,
    pub network: String,
    pub chain_id_hex: String,
    pub threshold: u8,
    pub sorted_member_owners_hex: Vec<String>,
    pub policy_id_hex: String,
    pub address: String,
}

impl MultisigDescriptor {
    /// Creates a canonical sorted unique `m-of-n` descriptor and derives its `ut21...` address.
    pub fn create(
        network: AddressNetwork,
        chain_id: Hash256,
        threshold: u8,
        member_addresses_or_owners: &[String],
    ) -> Result<Self, String> {
        let mut owners = Vec::with_capacity(member_addresses_or_owners.len());
        for raw in member_addresses_or_owners {
            let s = raw.trim();
            let own = if s.len() == 96 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
                Hash384::from_hex(s).map_err(|e| format!("invalid owner hex: {e}"))?
            } else {
                decode_owner_address(network, s).map_err(|e| e.to_string())?
            };
            owners.push(own);
        }
        owners.sort_by(|a, b| a.0.cmp(&b.0));
        let before = owners.len();
        owners.dedup();
        if owners.len() != before {
            return Err("duplicate participant owner in multisig descriptor".into());
        }
        let n = owners.len();
        if threshold == 0 || n == 0 || usize::from(threshold) > n || n > MAX_MULTISIG_SIGNERS {
            return Err(format!(
                "invalid multisig threshold {threshold}-of-{n} (require 1 <= m <= n <= {MAX_MULTISIG_SIGNERS})"
            ));
        }
        let policy_owner = multisig_owner_commitment(threshold, &owners);
        let address = encode_owner_address(network, &policy_owner).map_err(|e| e.to_string())?;
        Ok(Self {
            schema_version: 1,
            network: network.hrp_str().to_string(),
            chain_id_hex: chain_id.to_hex(),
            threshold,
            sorted_member_owners_hex: owners.iter().map(Hash384::to_hex).collect(),
            policy_id_hex: policy_owner.to_hex(),
            address,
        })
    }

    pub fn verify(&self, expected_network: AddressNetwork, expected_chain_id: Hash256) -> Result<Vec<Hash384>, String> {
        if self.network != expected_network.hrp_str() {
            return Err("multisig descriptor network mismatch".into());
        }
        if self.chain_id_hex.to_ascii_lowercase() != expected_chain_id.to_hex() {
            return Err("multisig descriptor chain_id mismatch".into());
        }
        let rebuilt = Self::create(
            expected_network,
            expected_chain_id,
            self.threshold,
            &self.sorted_member_owners_hex,
        )?;
        if rebuilt.policy_id_hex != self.policy_id_hex.to_ascii_lowercase()
            || rebuilt.address != self.address
        {
            return Err("multisig descriptor policy_id or address mismatch".into());
        }
        let mut owners = Vec::with_capacity(self.sorted_member_owners_hex.len());
        for h in &self.sorted_member_owners_hex {
            owners.push(Hash384::from_hex(h).map_err(|e| e.to_string())?);
        }
        Ok(owners)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultisigOutputSpec {
    pub recipient_address: String,
    pub amount_atomic: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartialSignature {
    pub proposal_digest_hex: String,
    pub signer_index: u8,
    pub signer_owner_hex: String,
    pub public_key_hex: String,
    pub signature_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultisigProposal {
    pub schema_version: u32,
    pub descriptor: MultisigDescriptor,
    pub input_txid_hex: String,
    pub input_vout: u32,
    pub input_amount_atomic: String,
    pub input_created_height: u64,
    pub input_is_coinbase: bool,
    pub outputs: Vec<MultisigOutputSpec>,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub expiry_height: u64,
    pub proposal_digest_hex: String,
    pub partials: Vec<PartialSignature>,
}

fn build_body_from_proposal(
    expected_network: AddressNetwork,
    expected_chain_id: Hash256,
    p: &MultisigProposal,
) -> Result<(TxBody, Vec<u8>, UtxoRecord), String> {
    let policy_owners = p.descriptor.verify(expected_network, expected_chain_id)?;
    let _ = policy_owners;
    let policy_owner = Hash384::from_hex(&p.descriptor.policy_id_hex).map_err(|e| e.to_string())?;
    let in_txid = Hash384::from_hex(&p.input_txid_hex).map_err(|e| e.to_string())?;
    let in_amt = p
        .input_amount_atomic
        .parse::<u64>()
        .map_err(|_| "invalid input_amount_atomic".to_string())?;
    let fee = p
        .fee_atomic
        .parse::<u64>()
        .map_err(|_| "invalid fee_atomic".to_string())?;
    let burn = p
        .burn_atomic
        .parse::<u64>()
        .map_err(|_| "invalid burn_atomic".to_string())?;
    let mut tx_outs = Vec::with_capacity(p.outputs.len());
    let mut out_sum: u128 = 0;
    for o in &p.outputs {
        let amt = o
            .amount_atomic
            .parse::<u64>()
            .map_err(|_| "invalid output amount_atomic".to_string())?;
        if amt == 0 {
            return Err("multisig output amount must be > 0".into());
        }
        let own = decode_owner_address(expected_network, &o.recipient_address)
            .map_err(|e| e.to_string())?;
        tx_outs.push(TxOutput { amount: amt, owner: own });
        out_sum = out_sum.checked_add(u128::from(amt)).ok_or("output sum overflow")?;
    }
    let total_debit = out_sum
        .checked_add(u128::from(fee))
        .and_then(|v| v.checked_add(u128::from(burn)))
        .ok_or("debit overflow")?;
    if total_debit != u128::from(in_amt) {
        return Err("multisig proposal outputs + fee + burn must equal input amount".into());
    }
    let body = TxBody::Normal(NormalTxBody {
        version: TX_VERSION_V2,
        chain_id: expected_chain_id,
        inputs: vec![TxInput {
            outpoint: OutPoint {
                txid: in_txid,
                output_index: p.input_vout,
            },
            auth_group_index: 0,
        }],
        outputs: tx_outs,
        fee,
        burn,
    });
    let body_bytes = body.encode().map_err(|e| e.to_string())?;
    let rec = UtxoRecord {
        amount: in_amt,
        owner: policy_owner,
        created_height: p.input_created_height,
        is_coinbase: p.input_is_coinbase,
    };
    Ok((body, body_bytes, rec))
}

fn compute_proposal_digest(
    expected_network: AddressNetwork,
    expected_chain_id: Hash256,
    p: &MultisigProposal,
) -> Result<(Hash384, TxBody, Vec<u8>, UtxoRecord), String> {
    let (body, body_bytes, rec) = build_body_from_proposal(expected_network, expected_chain_id, p)?;
    let mut preimage = Vec::new();
    preimage.extend_from_slice(b"UPOW-MSIG-PROP-v1");
    preimage.extend_from_slice(&expected_chain_id.0);
    preimage.extend_from_slice(&p.expiry_height.to_le_bytes());
    preimage.extend_from_slice(&rec.owner.0);
    preimage.extend_from_slice(&body_bytes);
    Ok((sha3_384(&preimage), body, body_bytes, rec))
}

pub fn create_multisig_proposal(
    network: AddressNetwork,
    chain_id: Hash256,
    descriptor: MultisigDescriptor,
    input_txid: Hash384,
    input_vout: u32,
    input_amount: u64,
    input_created_height: u64,
    input_is_coinbase: bool,
    outputs: Vec<MultisigOutputSpec>,
    fee: u64,
    burn: u64,
    expiry_height: u64,
) -> Result<MultisigProposal, String> {
    let mut p = MultisigProposal {
        schema_version: 1,
        descriptor,
        input_txid_hex: input_txid.to_hex(),
        input_vout,
        input_amount_atomic: input_amount.to_string(),
        input_created_height,
        input_is_coinbase,
        outputs,
        fee_atomic: fee.to_string(),
        burn_atomic: burn.to_string(),
        expiry_height,
        proposal_digest_hex: String::new(),
        partials: Vec::new(),
    };
    let (digest, _, _, _) = compute_proposal_digest(network, chain_id, &p)?;
    p.proposal_digest_hex = digest.to_hex();
    Ok(p)
}

/// Independent single-party signing: ONLY accepts a single local keypair.
pub fn sign_multisig_proposal(
    network: AddressNetwork,
    chain_id: Hash256,
    current_height: u64,
    proposal: &MultisigProposal,
    signer: &MlDsa44KeyPair,
) -> Result<PartialSignature, String> {
    if proposal.expiry_height > 0 && current_height > proposal.expiry_height {
        return Err("multisig proposal has expired".into());
    }
    let owners = proposal.descriptor.verify(network, chain_id)?;
    let (digest, _, body_bytes, rec) = compute_proposal_digest(network, chain_id, proposal)?;
    if digest.to_hex() != proposal.proposal_digest_hex.to_ascii_lowercase() {
        return Err("multisig proposal digest mismatch (proposal was modified)".into());
    }
    let my_owner = signer.owner();
    let idx = owners
        .iter()
        .position(|o| *o == my_owner)
        .ok_or("signer is not a member of this multisig descriptor")?;
    let msg = auth_message(
        &body_bytes,
        &[InputRecord {
            amount: rec.amount,
            owner: rec.owner,
            created_height: rec.created_height,
            is_coinbase: rec.is_coinbase,
        }],
        0,
    );
    let sig = signer.sign_pure(&msg.0).map_err(|_| "signing failed".to_string())?;
    Ok(PartialSignature {
        proposal_digest_hex: digest.to_hex(),
        signer_index: idx as u8,
        signer_owner_hex: my_owner.to_hex(),
        public_key_hex: hex::encode(signer.pk.0),
        signature_hex: hex::encode(sig.0),
    })
}

/// Verifies independent partial signatures and merges them into a canonical `TX_VERSION_V2` tx.
pub fn merge_multisig_proposal(
    network: AddressNetwork,
    chain_id: Hash256,
    current_height: u64,
    proposal: &MultisigProposal,
    partials: &[PartialSignature],
) -> Result<(Transaction, Hash384), String> {
    if proposal.expiry_height > 0 && current_height > proposal.expiry_height {
        return Err("multisig proposal has expired".into());
    }
    let owners = proposal.descriptor.verify(network, chain_id)?;
    let (digest, body, body_bytes, rec) = compute_proposal_digest(network, chain_id, proposal)?;
    if digest.to_hex() != proposal.proposal_digest_hex.to_ascii_lowercase() {
        return Err("multisig proposal digest mismatch (proposal was modified)".into());
    }
    let msg = auth_message(
        &body_bytes,
        &[InputRecord {
            amount: rec.amount,
            owner: rec.owner,
            created_height: rec.created_height,
            is_coinbase: rec.is_coinbase,
        }],
        0,
    );
    let mut seen = std::collections::BTreeMap::<u8, MultisigSigEntry>::new();
    for ps in partials {
        if ps.proposal_digest_hex.to_ascii_lowercase() != digest.to_hex() {
            return Err("partial signature binds to a different proposal".into());
        }
        let idx = usize::from(ps.signer_index);
        let expected_owner = owners.get(idx).ok_or("signer_index out of bounds")?;
        if seen.contains_key(&ps.signer_index) {
            return Err("duplicate signer in partial signatures".into());
        }
        let pk_raw: [u8; MLDSA44_PUBLIC_KEY_LEN] = hex::decode(&ps.public_key_hex)
            .map_err(|_| "invalid partial public key hex")?
            .try_into()
            .map_err(|_| "invalid partial public key length")?;
        if owner_commitment(&pk_raw) != *expected_owner
            || expected_owner.to_hex() != ps.signer_owner_hex.to_ascii_lowercase()
        {
            return Err("partial signature public key does not match descriptor member".into());
        }
        let sig_raw: [u8; MLDSA44_SIGNATURE_LEN] = hex::decode(&ps.signature_hex)
            .map_err(|_| "invalid partial signature hex")?
            .try_into()
            .map_err(|_| "invalid partial signature length")?;
        let pk = MlDsa44PublicKey::from_raw(pk_raw).map_err(|_| "invalid ML-DSA-44 public key")?;
        if !pk.verify_pure(&msg.0, &MlDsa44Signature(sig_raw)) {
            return Err("invalid partial ML-DSA-44 signature".into());
        }
        seen.insert(
            ps.signer_index,
            MultisigSigEntry {
                signer_index: ps.signer_index,
                public_key: pk_raw,
                signature: sig_raw,
            },
        );
    }
    if seen.len() < usize::from(proposal.descriptor.threshold) {
        return Err(format!(
            "insufficient signatures: got {}, need {}",
            seen.len(),
            proposal.descriptor.threshold
        ));
    }
    let sigs: Vec<MultisigSigEntry> = seen.into_values().collect();
    let tid = tx_id(&body_bytes);
    Ok((
        Transaction {
            body,
            witness: TxWitness::v2(vec![ExtendedAuthGroup::Multisig {
                threshold: proposal.descriptor.threshold,
                member_owners: owners,
                signatures: sigs,
            }]),
        },
        tid,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multisig_2of3_single_party_sign_merge_and_rejections() {
        let net = AddressNetwork::Testnet;
        let cid = Hash256([0x11; 32]);
        let kp1 = MlDsa44KeyPair::generate().unwrap();
        let kp2 = MlDsa44KeyPair::generate().unwrap();
        let kp3 = MlDsa44KeyPair::generate().unwrap();
        let kp_other = MlDsa44KeyPair::generate().unwrap();
        let addrs = vec![
            encode_owner_address(net, &kp1.owner()).unwrap(),
            encode_owner_address(net, &kp2.owner()).unwrap(),
            encode_owner_address(net, &kp3.owner()).unwrap(),
        ];
        // Invalid threshold rejected
        assert!(MultisigDescriptor::create(net, cid, 4, &addrs).is_err());
        assert!(MultisigDescriptor::create(net, cid, 0, &addrs).is_err());
        // Duplicate member rejected
        assert!(MultisigDescriptor::create(net, cid, 2, &[addrs[0].clone(), addrs[0].clone()]).is_err());

        let desc = MultisigDescriptor::create(net, cid, 2, &addrs).unwrap();
        let rec_addr = encode_owner_address(net, &kp_other.owner()).unwrap();
        let prop = create_multisig_proposal(
            net,
            cid,
            desc,
            Hash384([0xAA; 48]),
            0,
            1_000_000,
            10,
            false,
            vec![MultisigOutputSpec {
                recipient_address: rec_addr,
                amount_atomic: "900000".into(),
            }],
            100_000,
            0,
            500,
        )
        .unwrap();
        // Non-member rejected
        assert!(sign_multisig_proposal(net, cid, 20, &prop, &kp_other).is_err());
        // Wrong chain rejected
        assert!(sign_multisig_proposal(net, Hash256([0x22; 32]), 20, &prop, &kp1).is_err());
        // Expired proposal rejected
        assert!(sign_multisig_proposal(net, cid, 501, &prop, &kp1).is_err());

        let s1 = sign_multisig_proposal(net, cid, 20, &prop, &kp1).unwrap();
        let s3 = sign_multisig_proposal(net, cid, 20, &prop, &kp3).unwrap();
        // Missing signature rejected
        assert!(merge_multisig_proposal(net, cid, 20, &prop, &[s1.clone()]).is_err());
        // Duplicate signer rejected
        assert!(merge_multisig_proposal(net, cid, 20, &prop, &[s1.clone(), s1.clone()]).is_err());
        // Modified recipient invalidates proposal
        let mut tampered = prop.clone();
        tampered.outputs[0].amount_atomic = "800000".into();
        tampered.fee_atomic = "200000".into();
        assert!(merge_multisig_proposal(net, cid, 20, &tampered, &[s1.clone(), s3.clone()]).is_err());

        let (tx, _tid) = merge_multisig_proposal(net, cid, 20, &prop, &[s3, s1]).unwrap();
        assert_eq!(tx.witness.extended.len(), 1);
    }
}
