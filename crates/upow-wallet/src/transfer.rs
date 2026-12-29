//! Exact 8-decimal atomic parsing, deterministic coin selection, unsigned transfer plan,
//! and offline ML-DSA-44 signing with immediate local verification.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::{build_signed_tx, UtxoRecord};
use upow_crypto::{auth_message, tx_id, witness_id, InputRecord, MlDsa44KeyPair, MlDsa44Signature};
use upow_primitives::{
    ByteReader, Hash256, Hash384, OutPoint, Transaction, TxBody, TxOutput, COIN, COINBASE_MATURITY,
    MAX_TX_ITEMS, MAX_AMOUNT,
};

use crate::address::{decode_owner_address, encode_owner_address, AddressError, AddressNetwork};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TransferError {
    #[error("minimum miner fee is {0} uni for this transaction")]
    FeeTooLow(u64),
    #[error("invalid decimal amount string")]
    InvalidAmountFormat,
    #[error("amount exceeds supply bounds or overflowed")]
    AmountOverflow,
    #[error("zero transfer amount forbidden")]
    ZeroAmount,
    #[error("address error: {0}")]
    Address(#[from] AddressError),
    #[error("insufficient mature spendable funds (available={available}, required={required})")]
    InsufficientFunds { available: u64, required: u64 },
    #[error("selection exceeded MAX_TX_ITEMS ({MAX_TX_ITEMS})")]
    TooManyInputs,
    #[error("wallet owner does not match selected input owner")]
    OwnerMismatch,
    #[error("signing failed: {0}")]
    SignFailed(String),
}

/// Strictly parses a decimal UPOW amount string with at most 8 fractional digits (NO floats!).
pub fn parse_upow_atomic(s: &str) -> Result<u64, TransferError> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.starts_with('+') {
        return Err(TransferError::InvalidAmountFormat);
    }
    let mut parts = trimmed.split('.');
    let whole_s = parts.next().ok_or(TransferError::InvalidAmountFormat)?;
    let frac_s = parts.next();
    if parts.next().is_some() {
        return Err(TransferError::InvalidAmountFormat);
    }
    if whole_s.is_empty() || !whole_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(TransferError::InvalidAmountFormat);
    }
    let whole: u128 = whole_s.parse().map_err(|_| TransferError::AmountOverflow)?;
    let frac: u128 = match frac_s {
        None => 0,
        Some(f) => {
            if f.is_empty() || f.len() > 8 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err(TransferError::InvalidAmountFormat);
            }
            let scale = 10u128.pow((8 - f.len()) as u32);
            let v: u128 = f.parse().map_err(|_| TransferError::AmountOverflow)?;
            v.checked_mul(scale).ok_or(TransferError::AmountOverflow)?
        }
    };
    let total = whole
        .checked_mul(u128::from(COIN))
        .and_then(|v| v.checked_add(frac))
        .ok_or(TransferError::AmountOverflow)?;
    if total > u128::from(MAX_AMOUNT) {
        return Err(TransferError::AmountOverflow);
    }
    Ok(total as u64)
}

pub fn format_upow_atomic(atomic: u64) -> String {
    let whole = atomic / COIN;
    let frac = atomic % COIN;
    format!("{whole}.{frac:08}")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct WalletBalance {
    pub tip_id: String,
    pub tip_height: u64,
    pub total_confirmed_atomic: u64,
    pub mature_spendable_atomic: u64,
    pub immature_coinbase_atomic: u64,
    pub utxo_count: usize,
}

pub fn compute_balance(
    tip_id: Hash384,
    tip_height: u64,
    utxos: &[(OutPoint, UtxoRecord)],
) -> WalletBalance {
    let spend_h = tip_height.saturating_add(1);
    let mut total = 0u64;
    let mut mature = 0u64;
    let mut immature = 0u64;
    for (_, rec) in utxos {
        total = total.saturating_add(rec.amount);
        let is_mature = !rec.is_coinbase
            || spend_h
                .checked_sub(rec.created_height)
                .map(|age| age >= COINBASE_MATURITY)
                .unwrap_or(false);
        if is_mature {
            mature = mature.saturating_add(rec.amount);
        } else {
            immature = immature.saturating_add(rec.amount);
        }
    }
    WalletBalance {
        tip_id: tip_id.to_hex(),
        tip_height,
        total_confirmed_atomic: total,
        mature_spendable_atomic: mature,
        immature_coinbase_atomic: immature,
        utxo_count: utxos.len(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanInput {
    pub txid_hex: String,
    pub output_index: u32,
    pub amount: u64,
    pub owner_hex: String,
    pub created_height: u64,
    pub is_coinbase: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnsignedTransferPlan {
    pub network: String,
    pub chain_id_hex: String,
    pub spend_height: u64,
    pub inputs: Vec<PlanInput>,
    pub recipient_address: String,
    pub recipient_owner_hex: String,
    pub send_amount: u64,
    pub fee: u64,
    pub burn: u64,
    pub change_amount: u64,
    pub change_owner_hex: String,
}

/// Deterministic coin selection (ascending `(amount, txid, vout)`), explicit fee/burn/change.
#[allow(clippy::too_many_arguments)]
pub fn prepare_transfer_plan(
    network: AddressNetwork,
    chain_id: Hash256,
    tip_height: u64,
    available_utxos: &[(OutPoint, UtxoRecord)],
    sender_owner: Hash384,
    recipient_address: &str,
    send_amount: u64,
    fee: u64,
    burn: u64,
) -> Result<UnsignedTransferPlan, TransferError> {
    if upow_primitives::PUBLIC_TESTNET && (network != AddressNetwork::active()
        || chain_id.0 != upow_primitives::TESTNET_CHAIN_ID_BYTES) {
        return Err(AddressError::WrongNetwork.into());
    }
    if send_amount == 0 {
        return Err(TransferError::ZeroAmount);
    }
    let recipient_owner = decode_owner_address(network, recipient_address)?;
    let canon_addr = encode_owner_address(network, &recipient_owner)?;
    let spend_height = tip_height
        .checked_add(1)
        .ok_or(TransferError::AmountOverflow)?;
    let required_u128 = u128::from(send_amount)
        .checked_add(u128::from(fee))
        .and_then(|v| v.checked_add(u128::from(burn)))
        .ok_or(TransferError::AmountOverflow)?;
    if required_u128 > u128::from(MAX_AMOUNT) {
        return Err(TransferError::AmountOverflow);
    }
    let required = required_u128 as u64;

    let mut spendable: Vec<&(OutPoint, UtxoRecord)> = available_utxos
        .iter()
        .filter(|(_, r)| {
            r.owner == sender_owner
                && (!r.is_coinbase
                    || spend_height
                        .checked_sub(r.created_height)
                        .map(|age| age >= COINBASE_MATURITY)
                        .unwrap_or(false))
        })
        .collect();
    // Deterministic ordering: smallest amount first, then txid, then output_index.
    spendable.sort_by(|a, b| {
        a.1.amount
            .cmp(&b.1.amount)
            .then_with(|| a.0.txid.0.cmp(&b.0.txid.0))
            .then_with(|| a.0.output_index.cmp(&b.0.output_index))
    });

    let mut chosen = Vec::new();
    let mut sum: u128 = 0;
    for (op, rec) in spendable {
        if chosen.len() >= MAX_TX_ITEMS {
            return Err(TransferError::TooManyInputs);
        }
        chosen.push(PlanInput {
            txid_hex: op.txid.to_hex(),
            output_index: op.output_index,
            amount: rec.amount,
            owner_hex: rec.owner.to_hex(),
            created_height: rec.created_height,
            is_coinbase: rec.is_coinbase,
        });
        sum = sum
            .checked_add(u128::from(rec.amount))
            .ok_or(TransferError::AmountOverflow)?;
        if sum >= required_u128 {
            break;
        }
    }
    if sum < required_u128 {
        return Err(TransferError::InsufficientFunds {
            available: sum.min(u128::from(u64::MAX)) as u64,
            required,
        });
    }
    let change = u64::try_from(sum - required_u128).map_err(|_| TransferError::AmountOverflow)?;
    // V1 framing, fixed body, inputs, outputs, group count and one signature group.
    let size = 8 + 59 + 54 * chosen.len() + 56 * (1 + usize::from(change > 0))
        + 2 + upow_primitives::MLDSA44_PUBLIC_KEY_LEN + upow_primitives::MLDSA44_SIGNATURE_LEN;
    let minimum = upow_primitives::minimum_fee(size);
    if fee < minimum { return Err(TransferError::FeeTooLow(minimum)); }

    Ok(UnsignedTransferPlan {
        network: network.hrp_str().into(),
        chain_id_hex: chain_id.to_hex(),
        spend_height,
        inputs: chosen,
        recipient_address: canon_addr,
        recipient_owner_hex: recipient_owner.to_hex(),
        send_amount,
        fee,
        burn,
        change_amount: change,
        change_owner_hex: sender_owner.to_hex(),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedTransferPacket {
    pub txid_hex: String,
    pub witness_id_hex: String,
    pub raw_tx_hex: String,
    pub fee: u64,
    pub burn: u64,
}

/// Offline signing using the canonical consensus `auth_msg` builder + immediate local verify.
pub fn sign_transfer_plan(
    keypair: &MlDsa44KeyPair,
    plan: &UnsignedTransferPlan,
) -> Result<SignedTransferPacket, TransferError> {
    let my_owner = keypair.owner();
    let chain_id_b: [u8; 32] = hex::decode(&plan.chain_id_hex)
        .map_err(|_| TransferError::SignFailed("bad chain_id".into()))?
        .try_into()
        .map_err(|_| TransferError::SignFailed("bad chain_id len".into()))?;
    let recipient_b: [u8; 48] = hex::decode(&plan.recipient_owner_hex)
        .map_err(|_| TransferError::SignFailed("bad recipient".into()))?
        .try_into()
        .map_err(|_| TransferError::SignFailed("bad recipient len".into()))?;
    let change_b: [u8; 48] = hex::decode(&plan.change_owner_hex)
        .map_err(|_| TransferError::SignFailed("bad change owner".into()))?
        .try_into()
        .map_err(|_| TransferError::SignFailed("bad change owner len".into()))?;

    if upow_primitives::PUBLIC_TESTNET {
        if chain_id_b != upow_primitives::TESTNET_CHAIN_ID_BYTES
            || plan.network != AddressNetwork::active().hrp_str()
            || decode_owner_address(AddressNetwork::active(), &plan.recipient_address)?.0 != recipient_b
            || change_b != my_owner.0 || plan.inputs.is_empty() || plan.inputs.len() > MAX_TX_ITEMS
            || plan.send_amount == 0 {
            return Err(TransferError::SignFailed("inconsistent public testnet plan".into()));
        }
        let debit = [plan.send_amount,plan.change_amount,plan.fee,plan.burn].into_iter().map(u128::from).sum::<u128>();
        if debit != plan.inputs.iter().map(|i| u128::from(i.amount)).sum::<u128>() || debit > i64::MAX as u128 {
            return Err(TransferError::AmountOverflow);
        }
    }
    let mut inputs: Vec<(OutPoint, UtxoRecord)> = Vec::with_capacity(plan.inputs.len());
    let mut input_records: Vec<InputRecord> = Vec::with_capacity(plan.inputs.len());
    for pi in &plan.inputs {
        let txid_b: [u8; 48] = hex::decode(&pi.txid_hex)
            .map_err(|_| TransferError::SignFailed("bad input txid".into()))?
            .try_into()
            .map_err(|_| TransferError::SignFailed("bad input txid len".into()))?;
        let owner_b: [u8; 48] = hex::decode(&pi.owner_hex)
            .map_err(|_| TransferError::SignFailed("bad input owner".into()))?
            .try_into()
            .map_err(|_| TransferError::SignFailed("bad input owner len".into()))?;
        if Hash384(owner_b) != my_owner {
            return Err(TransferError::OwnerMismatch);
        }
        inputs.push((
            OutPoint {
                txid: Hash384(txid_b),
                output_index: pi.output_index,
            },
            UtxoRecord {
                amount: pi.amount,
                owner: my_owner,
                created_height: pi.created_height,
                is_coinbase: pi.is_coinbase,
            },
        ));
        input_records.push(InputRecord {
            amount: pi.amount,
            owner: my_owner,
            created_height: pi.created_height,
            is_coinbase: pi.is_coinbase,
        });
    }

    let mut outputs = vec![TxOutput {
        amount: plan.send_amount,
        owner: Hash384(recipient_b),
    }];
    if plan.change_amount > 0 {
        outputs.push(TxOutput {
            amount: plan.change_amount,
            owner: Hash384(change_b),
        });
    }

    let refs: Vec<(OutPoint, &MlDsa44KeyPair, &UtxoRecord)> =
        inputs.iter().map(|(op, rec)| (*op, keypair, rec)).collect();
    let tx = build_signed_tx(Hash256(chain_id_b), refs, outputs, plan.fee, plan.burn);
    let raw = tx
        .encode_framed()
        .map_err(|e| TransferError::SignFailed(e.to_string()))?;
    let minimum = upow_primitives::minimum_fee(raw.len());
    if plan.fee < minimum { return Err(TransferError::FeeTooLow(minimum)); }
    // Local decode + ML-DSA-44 signature self-check before emitting signed packet.
    let mut reader = ByteReader::new(&raw);
    let decoded = Transaction::decode_from_reader(&mut reader)
        .map_err(|e| TransferError::SignFailed(e.to_string()))?;
    if reader.remaining() != 0 {
        return Err(TransferError::SignFailed("trailing bytes".into()));
    }
    let body_b = decoded
        .body
        .encode()
        .map_err(|e| TransferError::SignFailed(e.to_string()))?;
    let wit_b = decoded
        .witness
        .encode_for(false)
        .map_err(|e| TransferError::SignFailed(e.to_string()))?;
    if let TxBody::Normal(ref nb) = decoded.body {
        for (gi, g) in decoded.witness.groups.iter().enumerate() {
            let msg_g = auth_message(&body_b, &input_records, gi as u16);
            if !keypair
                .pk
                .verify_pure(&msg_g.0, &MlDsa44Signature(g.signature))
            {
                return Err(TransferError::SignFailed(
                    "local signature self-verify failed".into(),
                ));
            }
        }
        if nb.fee != plan.fee || nb.burn != plan.burn {
            return Err(TransferError::SignFailed("fee/burn mismatch".into()));
        }
    }
    let tid = tx_id(&body_b);
    let wid = witness_id(&body_b, &wit_b);
    Ok(SignedTransferPacket {
        txid_hex: tid.to_hex(),
        witness_id_hex: wid.to_hex(),
        raw_tx_hex: hex::encode(raw),
        fee: plan.fee,
        burn: plan.burn,
    })
}
