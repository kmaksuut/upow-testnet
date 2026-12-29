//! Real L1 block-height timelock (CLTV absolute height & CSV relative delay) wallet workflow.

use serde::{Deserialize, Serialize};
use upow_consensus::UtxoRecord;
use upow_crypto::{auth_message, timelock_owner_commitment, tx_id, InputRecord, MlDsa44KeyPair};
use upow_primitives::{
    ExtendedAuthGroup, Hash256, Hash384, NormalTxBody, OutPoint, Transaction, TxBody, TxInput,
    TxOutput, TxWitness, LOCK_MODE_ABSOLUTE_HEIGHT, LOCK_MODE_RELATIVE_HEIGHT,
    TARGET_BLOCK_SPACING_SECS, TX_VERSION_V2,
};

use crate::address::{decode_owner_address, encode_owner_address, AddressNetwork};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimelockDescriptor {
    pub schema_version: u32,
    pub network: String,
    pub chain_id_hex: String,
    /// `"absolute_height"` (CLTV) or `"relative_blocks"` (CSV).
    pub mode: String,
    pub lock_blocks: u64,
    pub inner_owner_hex: String,
    pub policy_owner_hex: String,
    pub address: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimelockEligibility {
    pub spendable: bool,
    pub current_height: u64,
    pub unlock_height: u64,
    pub remaining_blocks: u64,
    pub estimated_unlock_unix: u64,
}

impl TimelockDescriptor {
    fn mode_byte(&self) -> Result<u8, String> {
        match self.mode.as_str() {
            "absolute_height" => Ok(LOCK_MODE_ABSOLUTE_HEIGHT),
            "relative_blocks" => Ok(LOCK_MODE_RELATIVE_HEIGHT),
            other => Err(format!("unknown timelock mode '{other}'")),
        }
    }

    pub fn create_absolute(
        network: AddressNetwork,
        chain_id: Hash256,
        unlock_height: u64,
        recipient_address_or_owner: &str,
    ) -> Result<Self, String> {
        if unlock_height == 0 {
            return Err("unlock_height must be >= 1".into());
        }
        Self::build(network, chain_id, LOCK_MODE_ABSOLUTE_HEIGHT, unlock_height, recipient_address_or_owner)
    }

    pub fn create_relative(
        network: AddressNetwork,
        chain_id: Hash256,
        delay_blocks: u64,
        recipient_address_or_owner: &str,
    ) -> Result<Self, String> {
        if delay_blocks == 0 {
            return Err("delay_blocks must be >= 1".into());
        }
        Self::build(network, chain_id, LOCK_MODE_RELATIVE_HEIGHT, delay_blocks, recipient_address_or_owner)
    }

    fn build(
        network: AddressNetwork,
        chain_id: Hash256,
        lock_mode: u8,
        lock_blocks: u64,
        raw_owner: &str,
    ) -> Result<Self, String> {
        let s = raw_owner.trim();
        let inner = if s.len() == 96 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            Hash384::from_hex(s).map_err(|e| e.to_string())?
        } else {
            decode_owner_address(network, s).map_err(|e| e.to_string())?
        };
        let policy = timelock_owner_commitment(lock_mode, lock_blocks, &inner);
        let addr = encode_owner_address(network, &policy).map_err(|e| e.to_string())?;
        Ok(Self {
            schema_version: 1,
            network: network.hrp_str().to_string(),
            chain_id_hex: chain_id.to_hex(),
            mode: if lock_mode == LOCK_MODE_ABSOLUTE_HEIGHT {
                "absolute_height".into()
            } else {
                "relative_blocks".into()
            },
            lock_blocks,
            inner_owner_hex: inner.to_hex(),
            policy_owner_hex: policy.to_hex(),
            address: addr,
        })
    }

    pub fn eligibility(
        &self,
        created_height: u64,
        current_tip_height: u64,
        current_tip_unix: u64,
    ) -> Result<TimelockEligibility, String> {
        let mode = self.mode_byte()?;
        let spend_height = current_tip_height.saturating_add(1);
        let unlock_height = if mode == LOCK_MODE_ABSOLUTE_HEIGHT {
            self.lock_blocks
        } else {
            created_height.saturating_add(self.lock_blocks)
        };
        let remaining = unlock_height.saturating_sub(spend_height);
        let est_unix = current_tip_unix
            .saturating_add(remaining.saturating_mul(TARGET_BLOCK_SPACING_SECS as u64));
        Ok(TimelockEligibility {
            spendable: spend_height >= unlock_height,
            current_height: current_tip_height,
            unlock_height,
            remaining_blocks: remaining,
            estimated_unlock_unix: est_unix,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn build_and_sign_spend(
        &self,
        network: AddressNetwork,
        chain_id: Hash256,
        outpoint: OutPoint,
        utxo: &UtxoRecord,
        current_tip_height: u64,
        signer: &MlDsa44KeyPair,
        recipient_address: &str,
        send_amount: u64,
        fee: u64,
        burn: u64,
    ) -> Result<(Transaction, Hash384), String> {
        if self.network != network.hrp_str()
            || self.chain_id_hex.to_ascii_lowercase() != chain_id.to_hex()
        {
            return Err("timelock descriptor network/chain mismatch".into());
        }
        let mode = self.mode_byte()?;
        let elig = self.eligibility(utxo.created_height, current_tip_height, 0)?;
        if !elig.spendable {
            return Err(format!(
                "timelock not yet spendable: unlock at block height {}, {} blocks remaining",
                elig.unlock_height, elig.remaining_blocks
            ));
        }
        let inner = Hash384::from_hex(&self.inner_owner_hex).map_err(|e| e.to_string())?;
        if signer.owner() != inner {
            return Err("signer key does not match timelock beneficiary".into());
        }
        let expected_policy = timelock_owner_commitment(mode, self.lock_blocks, &inner);
        if utxo.owner != expected_policy {
            return Err("UTXO owner does not match timelock descriptor".into());
        }
        let recipient = decode_owner_address(network, recipient_address).map_err(|e| e.to_string())?;
        let required = u128::from(send_amount)
            .checked_add(u128::from(fee))
            .and_then(|v| v.checked_add(u128::from(burn)))
            .ok_or("amount overflow")?;
        if required != u128::from(utxo.amount) {
            return Err("send_amount + fee + burn must equal locked UTXO amount".into());
        }
        let body = TxBody::Normal(NormalTxBody {
            version: TX_VERSION_V2,
            chain_id,
            inputs: vec![TxInput {
                outpoint,
                auth_group_index: 0,
            }],
            outputs: vec![TxOutput {
                amount: send_amount,
                owner: recipient,
            }],
            fee,
            burn,
        });
        let body_bytes = body.encode().map_err(|e| e.to_string())?;
        let msg = auth_message(
            &body_bytes,
            &[InputRecord {
                amount: utxo.amount,
                owner: utxo.owner,
                created_height: utxo.created_height,
                is_coinbase: utxo.is_coinbase,
            }],
            0,
        );
        let sig = signer.sign_pure(&msg.0).map_err(|_| "signing failed".to_string())?;
        let tid = tx_id(&body_bytes);
        Ok((
            Transaction {
                body,
                witness: TxWitness::v2(vec![ExtendedAuthGroup::Timelock {
                    lock_mode: mode,
                    lock_blocks: self.lock_blocks,
                    public_key: signer.pk.0,
                    signature: sig.0,
                }]),
            },
            tid,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timelock_cltv_csv_early_exact_and_reorg_relock() {
        let net = AddressNetwork::Testnet;
        let cid = Hash256([0x33; 32]);
        let kp = MlDsa44KeyPair::generate().unwrap();
        let addr = encode_owner_address(net, &kp.owner()).unwrap();

        let cltv = TimelockDescriptor::create_absolute(net, cid, 50, &addr).unwrap();
        let utxo = UtxoRecord {
            amount: 500_000,
            owner: Hash384::from_hex(&cltv.policy_owner_hex).unwrap(),
            created_height: 10,
            is_coinbase: false,
        };
        let op = OutPoint { txid: Hash384([1; 48]), output_index: 0 };
        // One block early (tip=48 -> spend=49 < 50)
        assert!(cltv.build_and_sign_spend(net, cid, op, &utxo, 48, &kp, &addr, 450_000, 50_000, 0).is_err());
        // Exact boundary (tip=49 -> spend=50 >= 50)
        assert!(cltv.build_and_sign_spend(net, cid, op, &utxo, 49, &kp, &addr, 450_000, 50_000, 0).is_ok());

        let csv = TimelockDescriptor::create_relative(net, cid, 10, &addr).unwrap();
        let utxo_csv = UtxoRecord {
            amount: 500_000,
            owner: Hash384::from_hex(&csv.policy_owner_hex).unwrap(),
            created_height: 100,
            is_coinbase: false,
        };
        assert!(csv.build_and_sign_spend(net, cid, op, &utxo_csv, 108, &kp, &addr, 450_000, 50_000, 0).is_err());
        assert!(csv.build_and_sign_spend(net, cid, op, &utxo_csv, 109, &kp, &addr, 450_000, 50_000, 0).is_ok());
        // Reorg relocks CSV if tip rewinds below created_height + delay
        assert!(!csv.eligibility(100, 105, 1_800_000_000).unwrap().spendable);
    }
}
