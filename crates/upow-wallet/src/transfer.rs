//! Exact 8-decimal atomic parsing (EN `.` and TR `,`), deterministic coin selection with
//! large-input fallback & manual Coin Control, versioned `Send`/`MultiSend`/`Burn` plans,
//! local transaction simulation, `Max` calculation, offline ML-DSA-44 signing with immediate
//! verification, and safe CSV history export.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use upow_consensus::{build_signed_tx, UtxoRecord};
use upow_crypto::{auth_message, tx_id, witness_id, InputRecord, MlDsa44KeyPair, MlDsa44Signature};
use upow_primitives::{
    ByteReader, Hash256, Hash384, OutPoint, Transaction, TxBody, TxOutput, COIN,
    COINBASE_MATURITY, FEE_QUANTUM_BYTES, MAX_AMOUNT, MAX_TX_FRAME_BYTES, MAX_TX_ITEMS,
    MLDSA44_PUBLIC_KEY_LEN, MLDSA44_SIGNATURE_LEN,
};

use crate::address::{decode_owner_address, encode_owner_address, AddressError, AddressNetwork};

pub const PLAN_SCHEMA_VERSION_V2: u32 = 2;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AmountLocale {
    #[default]
    En,
    Tr,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanIntent {
    #[default]
    Send,
    MultiSend,
    Burn,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TransferError {
    #[error("minimum miner fee is {0} uni for this transaction")]
    FeeTooLow(u64),
    #[error("invalid decimal amount string")]
    InvalidAmountFormat,
    #[error("amount exceeds supply bounds or overflowed")]
    AmountOverflow,
    #[error("zero transfer or burn amount forbidden")]
    ZeroAmount,
    #[error("address error: {0}")]
    Address(#[from] AddressError),
    #[error("insufficient mature spendable funds (available={available}, required={required})")]
    InsufficientFunds { available: u64, required: u64 },
    #[error("selection exceeded MAX_TX_ITEMS ({MAX_TX_ITEMS})")]
    TooManyInputs,
    #[error("too many outputs ({count}); maximum is {MAX_TX_ITEMS} including change")]
    TooManyOutputs { count: usize },
    #[error("transaction frame exceeds MAX_TX_FRAME_BYTES ({MAX_TX_FRAME_BYTES})")]
    FrameTooLarge,
    #[error("fee calculation did not converge")]
    NonConvergentFee,
    #[error("wallet owner does not match selected input owner")]
    OwnerMismatch,
    #[error("selected outpoint not found, immature, or reserved")]
    InvalidSelectedOutpoint,
    #[error("plan intent violates rules: {0}")]
    InvalidIntent(String),
    #[error("signing failed: {0}")]
    SignFailed(String),
}

/// Strictly parses a decimal UPOW amount string with at most 8 fractional digits (NO floats!).
/// Uses English decimal point `.`.
pub fn parse_upow_atomic(s: &str) -> Result<u64, TransferError> {
    parse_upow_atomic_locale(s, AmountLocale::En)
}

/// Strictly parses a decimal UPOW amount string under `En` (`.`) or `Tr` (`,`).
/// Rejects ambiguous separators (both `.` and `,`), grouping separators, negatives, `+`,
/// exponents, leading/trailing dots, and >8 fractional digits.
pub fn parse_upow_atomic_locale(s: &str, locale: AmountLocale) -> Result<u64, TransferError> {
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.starts_with('+')
        || trimmed.contains('e')
        || trimmed.contains('E')
        || trimmed.contains('_')
        || trimmed.contains(' ')
    {
        return Err(TransferError::InvalidAmountFormat);
    }
    let sep = match locale {
        AmountLocale::En => '.',
        AmountLocale::Tr => ',',
    };
    let forbidden = match locale {
        AmountLocale::En => ',',
        AmountLocale::Tr => '.',
    };
    if trimmed.contains(forbidden) {
        return Err(TransferError::InvalidAmountFormat);
    }
    let mut parts = trimmed.split(sep);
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

/// Exact framed wire byte length for a V1 normal transaction with one signature group:
/// `8 (len headers) + 59 (fixed body) + 54*inputs + 56*outputs + 2 (group count) + 1312 (pk) + 2420 (sig)`
/// = `3801 + 54*inputs + 56*outputs`.
pub fn framed_v1_tx_len(num_inputs: usize, num_outputs: usize) -> usize {
    8 + 59
        + 54 * num_inputs
        + 56 * num_outputs
        + 2
        + MLDSA44_PUBLIC_KEY_LEN
        + MLDSA44_SIGNATURE_LEN
}

/// Exact ceiling minimum fee taking the maximum of protocol minimum and mempool relay policy.
pub fn effective_min_fee(framed_bytes: usize, policy_num: u64, policy_den: u64) -> u64 {
    let proto_min = upow_primitives::minimum_fee(framed_bytes);
    if policy_num == 0 {
        return proto_min;
    }
    let den = u128::from(policy_den.max(1));
    let prod = (framed_bytes as u128).saturating_mul(u128::from(policy_num));
    let policy_min = prod.div_ceil(den).min(u128::from(u64::MAX)) as u64;
    proto_min.max(policy_min)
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
pub struct PlanOutput {
    pub address: String,
    pub owner_hex: String,
    pub amount: u64,
}

fn default_plan_schema() -> u32 {
    1
}

/// Versioned application-level transfer plan (supports legacy v1 single-recipient deserialization
/// AND v2 `Send` / `MultiSend` / address-free `Burn`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnsignedTransferPlan {
    #[serde(default = "default_plan_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub intent: PlanIntent,
    pub network: String,
    pub chain_id_hex: String,
    pub spend_height: u64,
    pub inputs: Vec<PlanInput>,
    #[serde(default)]
    pub outputs: Vec<PlanOutput>,
    /// Legacy v1 fields retained for seamless backwards-compatibility with v1 plans/UI.
    #[serde(default)]
    pub recipient_address: String,
    #[serde(default)]
    pub recipient_owner_hex: String,
    #[serde(default)]
    pub send_amount: u64,
    pub fee: u64,
    pub burn: u64,
    pub change_amount: u64,
    pub change_owner_hex: String,
    #[serde(default)]
    pub estimated_frame_bytes: usize,
    #[serde(default)]
    pub fee_source: String,
}

impl UnsignedTransferPlan {
    /// Returns the effective ordered recipient outputs for both legacy v1 and v2 plans.
    pub fn effective_recipients(&self) -> Result<Vec<PlanOutput>, TransferError> {
        if self.intent == PlanIntent::Burn {
            if !self.outputs.is_empty() || self.send_amount != 0 || !self.recipient_address.is_empty() {
                return Err(TransferError::InvalidIntent(
                    "Burn plan must not contain payment recipients".into(),
                ));
            }
            return Ok(Vec::new());
        }
        if !self.outputs.is_empty() {
            return Ok(self.outputs.clone());
        }
        if self.send_amount > 0 && !self.recipient_address.is_empty() {
            return Ok(vec![PlanOutput {
                address: self.recipient_address.clone(),
                owner_hex: self.recipient_owner_hex.clone(),
                amount: self.send_amount,
            }]);
        }
        Err(TransferError::InvalidIntent("Plan has no valid outputs".into()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MaxTransferEstimate {
    pub intent: PlanIntent,
    pub max_amount_atomic: u64,
    pub fee_atomic: u64,
    pub estimated_frame_bytes: usize,
    pub selected_input_count: usize,
    pub spendable_total_atomic: u64,
    pub consolidation_helpful: bool,
    pub capped_by_tx_limit: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SimulationContext {
    pub expected_network: Option<String>,
    pub expected_chain_id_hex: Option<String>,
    pub tip_id_hex: Option<String>,
    pub tip_height: Option<u64>,
    pub state_version: Option<u64>,
    pub live_evidence: bool,
    #[serde(default)]
    pub reserved_outpoints: Vec<(String, u32)>,
}

impl SimulationContext {
    pub fn offline(plan: &UnsignedTransferPlan) -> Self {
        Self {
            expected_network: Some(plan.network.clone()),
            expected_chain_id_hex: Some(plan.chain_id_hex.clone()),
            tip_id_hex: None,
            tip_height: Some(plan.spend_height.saturating_sub(1)),
            state_version: None,
            live_evidence: false,
            reserved_outpoints: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimulationReport {
    pub eligible: bool,
    pub intent: PlanIntent,
    pub spend_height: u64,
    pub estimated_frame_bytes: usize,
    pub min_fee_atomic: u64,
    pub fee_atomic: u64,
    pub burn_atomic: u64,
    pub total_recipients_atomic: u64,
    pub change_atomic: u64,
    pub total_debit_atomic: u64,
    #[serde(default)]
    pub gross_outputs_atomic: u64,
    #[serde(default)]
    pub external_payments_atomic: u64,
    #[serde(default)]
    pub self_return_atomic: u64,
    #[serde(default)]
    pub immediate_available_after_atomic: u64,
    pub balance_before_atomic: u64,
    pub balance_after_atomic: u64,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub chain_id_hex: String,
    #[serde(default)]
    pub tip_id_hex: Option<String>,
    #[serde(default)]
    pub tip_height: Option<u64>,
    #[serde(default)]
    pub state_version: Option<u64>,
    #[serde(default)]
    pub live_evidence: bool,
    pub outputs_count: usize,
    pub inputs_count: usize,
    pub warnings: Vec<String>,
    pub blockers: Vec<String>,
}

fn is_utxo_mature(rec: &UtxoRecord, spend_height: u64) -> bool {
    !rec.is_coinbase
        || spend_height
            .checked_sub(rec.created_height)
            .map(|age| age >= COINBASE_MATURITY)
            .unwrap_or(false)
}

fn sort_utxos_asc<'a>(list: &mut [&'a (OutPoint, UtxoRecord)]) {
    list.sort_by(|a, b| {
        a.1.amount
            .cmp(&b.1.amount)
            .then_with(|| a.0.txid.0.cmp(&b.0.txid.0))
            .then_with(|| a.0.output_index.cmp(&b.0.output_index))
    });
}

fn sort_utxos_desc<'a>(list: &mut [&'a (OutPoint, UtxoRecord)]) {
    list.sort_by(|a, b| {
        b.1.amount
            .cmp(&a.1.amount)
            .then_with(|| a.0.txid.0.cmp(&b.0.txid.0))
            .then_with(|| a.0.output_index.cmp(&b.0.output_index))
    });
}

fn try_select_from_sorted(
    ordered: &[&(OutPoint, UtxoRecord)],
    target_without_fee: u128,
    recipient_count: usize,
    explicit_fee: Option<u64>,
    policy_num: u64,
    policy_den: u64,
) -> Result<(Vec<PlanInput>, u128, u64, u64, usize), TransferError> {
    let mut chosen: Vec<PlanInput> = Vec::new();
    let mut sum: u128 = 0;

    for (op, rec) in ordered {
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

        // Check exact fit without change, then with change.
        let bytes_no_chg = framed_v1_tx_len(chosen.len(), recipient_count);
        let fee_no_chg = explicit_fee
            .unwrap_or_else(|| effective_min_fee(bytes_no_chg, policy_num, policy_den));
        let min_no_chg = effective_min_fee(bytes_no_chg, policy_num, policy_den);
        if fee_no_chg >= min_no_chg && sum == target_without_fee.saturating_add(u128::from(fee_no_chg)) {
            if recipient_count > MAX_TX_ITEMS {
                return Err(TransferError::TooManyOutputs { count: recipient_count });
            }
            if bytes_no_chg > MAX_TX_FRAME_BYTES {
                return Err(TransferError::FrameTooLarge);
            }
            return Ok((chosen, sum, fee_no_chg, 0, bytes_no_chg));
        }

        let out_with_chg = recipient_count + 1;
        if out_with_chg <= MAX_TX_ITEMS {
            let bytes_chg = framed_v1_tx_len(chosen.len(), out_with_chg);
            let min_chg = effective_min_fee(bytes_chg, policy_num, policy_den);
            let fee_chg = explicit_fee.unwrap_or(min_chg);
            if fee_chg >= min_chg {
                let req_chg = target_without_fee.saturating_add(u128::from(fee_chg));
                if sum > req_chg {
                    let change = u64::try_from(sum - req_chg)
                        .map_err(|_| TransferError::AmountOverflow)?;
                    if bytes_chg > MAX_TX_FRAME_BYTES {
                        return Err(TransferError::FrameTooLarge);
                    }
                    return Ok((chosen, sum, fee_chg, change, bytes_chg));
                }
            }
        } else if fee_no_chg >= min_no_chg
            && sum > target_without_fee.saturating_add(u128::from(fee_no_chg))
        {
            // Cannot add change output because all 128 output slots are taken!
            return Err(TransferError::TooManyOutputs { count: out_with_chg });
        }
    }

    let bytes_est = framed_v1_tx_len(chosen.len().max(1), recipient_count.max(1));
    let fee_est = explicit_fee.unwrap_or_else(|| effective_min_fee(bytes_est, policy_num, policy_den));
    let required = target_without_fee
        .saturating_add(u128::from(fee_est))
        .min(u128::from(MAX_AMOUNT)) as u64;
    Err(TransferError::InsufficientFunds {
        available: sum.min(u128::from(u64::MAX)) as u64,
        required,
    })
}

/// Deterministic coin selection (single-recipient legacy API, strictly `Send` semantics).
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
    if upow_primitives::PUBLIC_TESTNET
        && (network != AddressNetwork::active()
            || chain_id.0 != upow_primitives::TESTNET_CHAIN_ID_BYTES)
    {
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
        .checked_add(u128::from(burn))
        .ok_or(TransferError::AmountOverflow)?;
    if required_u128.saturating_add(u128::from(fee)) > u128::from(MAX_AMOUNT) {
        return Err(TransferError::AmountOverflow);
    }

    let mut spendable: Vec<&(OutPoint, UtxoRecord)> = available_utxos
        .iter()
        .filter(|(_, r)| r.owner == sender_owner && is_utxo_mature(r, spend_height))
        .collect();
    sort_utxos_asc(&mut spendable);

    let res = match try_select_from_sorted(&spendable, required_u128, 1, Some(fee), 1, FEE_QUANTUM_BYTES as u64) {
        Ok(ok) => ok,
        Err(TransferError::TooManyInputs) => {
            sort_utxos_desc(&mut spendable);
            try_select_from_sorted(&spendable, required_u128, 1, Some(fee), 1, FEE_QUANTUM_BYTES as u64)?
        }
        Err(e) => return Err(e),
    };
    let (chosen, _sum, chosen_fee, change, frame_bytes) = res;
    let min_fee = upow_primitives::minimum_fee(frame_bytes);
    if fee < min_fee {
        return Err(TransferError::FeeTooLow(min_fee));
    }

    Ok(UnsignedTransferPlan {
        schema_version: PLAN_SCHEMA_VERSION_V2,
        intent: PlanIntent::Send,
        network: network.hrp_str().into(),
        chain_id_hex: chain_id.to_hex(),
        spend_height,
        inputs: chosen,
        outputs: vec![PlanOutput {
            address: canon_addr.clone(),
            owner_hex: recipient_owner.to_hex(),
            amount: send_amount,
        }],
        recipient_address: canon_addr,
        recipient_owner_hex: recipient_owner.to_hex(),
        send_amount,
        fee: chosen_fee,
        burn,
        change_amount: change,
        change_owner_hex: sender_owner.to_hex(),
        estimated_frame_bytes: frame_bytes,
        fee_source: "explicit_fee".into(),
    })
}

/// Shared v2 transaction planner supporting `Send`, `MultiSend`, address-free `Burn`,
/// manual Coin Control (never silently adds unselected inputs), large-input fallback,
/// and exact codec/mempool-policy ceiling fees.
#[allow(clippy::too_many_arguments)]
pub fn prepare_plan_v2(
    network: AddressNetwork,
    chain_id: Hash256,
    tip_height: u64,
    available_utxos: &[(OutPoint, UtxoRecord)],
    sender_owner: Hash384,
    intent: PlanIntent,
    recipients: &[(String, u64)],
    burn_amount: u64,
    selected_outpoints: Option<&[OutPoint]>,
    policy_num: u64,
    policy_den: u64,
) -> Result<UnsignedTransferPlan, TransferError> {
    if upow_primitives::PUBLIC_TESTNET
        && (network != AddressNetwork::active()
            || chain_id.0 != upow_primitives::TESTNET_CHAIN_ID_BYTES)
    {
        return Err(AddressError::WrongNetwork.into());
    }
    let spend_height = tip_height
        .checked_add(1)
        .ok_or(TransferError::AmountOverflow)?;

    let mut parsed_outs: Vec<PlanOutput> = Vec::new();
    let mut target_u128: u128 = 0;

    match intent {
        PlanIntent::Send => {
            if burn_amount != 0 {
                return Err(TransferError::InvalidIntent("Send requires burn == 0".into()));
            }
            if recipients.len() != 1 {
                return Err(TransferError::InvalidIntent(
                    "Send requires exactly 1 recipient (use MultiSend for batches)".into(),
                ));
            }
        }
        PlanIntent::MultiSend => {
            if burn_amount != 0 {
                return Err(TransferError::InvalidIntent(
                    "MultiSend requires burn == 0".into(),
                ));
            }
            if recipients.is_empty() {
                return Err(TransferError::InvalidIntent(
                    "MultiSend requires at least 1 recipient".into(),
                ));
            }
            if recipients.len() > MAX_TX_ITEMS {
                return Err(TransferError::TooManyOutputs {
                    count: recipients.len(),
                });
            }
        }
        PlanIntent::Burn => {
            if !recipients.is_empty() {
                return Err(TransferError::InvalidIntent(
                    "Burn must have zero payment recipients".into(),
                ));
            }
            if burn_amount == 0 {
                return Err(TransferError::ZeroAmount);
            }
            target_u128 = u128::from(burn_amount);
        }
    }

    for (addr, amt) in recipients {
        if *amt == 0 {
            return Err(TransferError::ZeroAmount);
        }
        let owner = decode_owner_address(network, addr)?;
        let canon = encode_owner_address(network, &owner)?;
        target_u128 = target_u128
            .checked_add(u128::from(*amt))
            .ok_or(TransferError::AmountOverflow)?;
        parsed_outs.push(PlanOutput {
            address: canon,
            owner_hex: owner.to_hex(),
            amount: *amt,
        });
    }
    if target_u128 > u128::from(MAX_AMOUNT) {
        return Err(TransferError::AmountOverflow);
    }

    // Deduplicate available UTXOs by outpoint
    let mut seen = HashSet::new();
    let mut spendable: Vec<&(OutPoint, UtxoRecord)> = available_utxos
        .iter()
        .filter(|(op, r)| {
            r.owner == sender_owner && is_utxo_mature(r, spend_height) && seen.insert(*op)
        })
        .collect();

    let (chosen, _sum, fee, change, frame_bytes) = if let Some(manual) = selected_outpoints {
        if manual.is_empty() {
            return Err(TransferError::InvalidSelectedOutpoint);
        }
        if manual.len() > MAX_TX_ITEMS {
            return Err(TransferError::TooManyInputs);
        }
        let map: HashMap<OutPoint, &UtxoRecord> = spendable.iter().map(|(o, r)| (*o, r)).collect();
        let mut chosen = Vec::with_capacity(manual.len());
        let mut total_in: u128 = 0;
        let mut manual_seen = HashSet::new();
        for op in manual {
            if !manual_seen.insert(*op) {
                continue;
            }
            let rec = map.get(op).ok_or(TransferError::InvalidSelectedOutpoint)?;
            chosen.push(PlanInput {
                txid_hex: op.txid.to_hex(),
                output_index: op.output_index,
                amount: rec.amount,
                owner_hex: rec.owner.to_hex(),
                created_height: rec.created_height,
                is_coinbase: rec.is_coinbase,
            });
            total_in = total_in
                .checked_add(u128::from(rec.amount))
                .ok_or(TransferError::AmountOverflow)?;
        }
        let b_no = framed_v1_tx_len(chosen.len(), parsed_outs.len());
        let f_no = effective_min_fee(b_no, policy_num, policy_den);
        if total_in == target_u128.saturating_add(u128::from(f_no)) {
            if b_no > MAX_TX_FRAME_BYTES {
                return Err(TransferError::FrameTooLarge);
            }
            (chosen, total_in, f_no, 0u64, b_no)
        } else {
            let out_cnt = parsed_outs.len() + 1;
            if out_cnt > MAX_TX_ITEMS {
                return Err(TransferError::TooManyOutputs { count: out_cnt });
            }
            let b_chg = framed_v1_tx_len(chosen.len(), out_cnt);
            let f_chg = effective_min_fee(b_chg, policy_num, policy_den);
            let req = target_u128.saturating_add(u128::from(f_chg));
            if total_in < req {
                return Err(TransferError::InsufficientFunds {
                    available: total_in.min(u128::from(u64::MAX)) as u64,
                    required: req.min(u128::from(u64::MAX)) as u64,
                });
            }
            if b_chg > MAX_TX_FRAME_BYTES {
                return Err(TransferError::FrameTooLarge);
            }
            let chg = u64::try_from(total_in - req).map_err(|_| TransferError::AmountOverflow)?;
            (chosen, total_in, f_chg, chg, b_chg)
        }
    } else {
        // 1. Check exact / adequate single input first (minimizes inputs & fees!).
        let single_hit = {
            let mut single_ok = None;
            let mut asc = spendable.clone();
            sort_utxos_asc(&mut asc);
            for item in &asc {
                let b_no = framed_v1_tx_len(1, parsed_outs.len());
                let f_no = effective_min_fee(b_no, policy_num, policy_den);
                if u128::from(item.1.amount) == target_u128.saturating_add(u128::from(f_no))
                    && b_no <= MAX_TX_FRAME_BYTES
                {
                    single_ok = Some((
                        vec![PlanInput {
                            txid_hex: item.0.txid.to_hex(),
                            output_index: item.0.output_index,
                            amount: item.1.amount,
                            owner_hex: item.1.owner.to_hex(),
                            created_height: item.1.created_height,
                            is_coinbase: item.1.is_coinbase,
                        }],
                        u128::from(item.1.amount),
                        f_no,
                        0u64,
                        b_no,
                    ));
                    break;
                }
            }
            single_ok
        };
        if let Some(s) = single_hit {
            s
        } else {
            // 2. Smallest-first deterministic selection, falling back to largest-first if 128-slot cap hit!
            sort_utxos_asc(&mut spendable);
            match try_select_from_sorted(&spendable, target_u128, parsed_outs.len(), None, policy_num, policy_den) {
                Ok(ok) => ok,
                Err(TransferError::TooManyInputs) | Err(TransferError::InsufficientFunds { .. }) => {
                    sort_utxos_desc(&mut spendable);
                    try_select_from_sorted(&spendable, target_u128, parsed_outs.len(), None, policy_num, policy_den)?
                }
                Err(e) => return Err(e),
            }
        }
    };

    let total_debit = target_u128
        .checked_add(u128::from(fee))
        .ok_or(TransferError::AmountOverflow)?;
    if total_debit > u128::from(MAX_AMOUNT) {
        return Err(TransferError::AmountOverflow);
    }

    let (leg_addr, leg_owner, leg_amt) = if parsed_outs.len() == 1 {
        (
            parsed_outs[0].address.clone(),
            parsed_outs[0].owner_hex.clone(),
            parsed_outs[0].amount,
        )
    } else {
        (String::new(), String::new(), 0)
    };

    Ok(UnsignedTransferPlan {
        schema_version: PLAN_SCHEMA_VERSION_V2,
        intent,
        network: network.hrp_str().into(),
        chain_id_hex: chain_id.to_hex(),
        spend_height,
        inputs: chosen,
        outputs: parsed_outs,
        recipient_address: leg_addr,
        recipient_owner_hex: leg_owner,
        send_amount: leg_amt,
        fee,
        burn: burn_amount,
        change_amount: change,
        change_owner_hex: sender_owner.to_hex(),
        estimated_frame_bytes: frame_bytes,
        fee_source: if policy_num > 0 {
            "node_mempool_policy".into()
        } else {
            "protocol_minimum".into()
        },
    })
}

/// Computes the maximum feasible single-transaction send or burn net of its own exact fee.
pub fn compute_max_plan(
    tip_height: u64,
    available_utxos: &[(OutPoint, UtxoRecord)],
    sender_owner: Hash384,
    intent: PlanIntent,
    selected_outpoints: Option<&[OutPoint]>,
    policy_num: u64,
    policy_den: u64,
) -> Result<MaxTransferEstimate, TransferError> {
    let spend_height = tip_height.saturating_add(1);
    let mut seen = HashSet::new();
    let mut spendable: Vec<&(OutPoint, UtxoRecord)> = available_utxos
        .iter()
        .filter(|(op, r)| {
            r.owner == sender_owner && is_utxo_mature(r, spend_height) && seen.insert(*op)
        })
        .collect();
    let spendable_total: u128 = spendable.iter().map(|(_, r)| u128::from(r.amount)).sum();

    if let Some(manual) = selected_outpoints {
        let mset: HashSet<OutPoint> = manual.iter().copied().collect();
        spendable.retain(|(op, _)| mset.contains(op));
    }
    sort_utxos_desc(&mut spendable);
    let take_n = spendable.len().min(MAX_TX_ITEMS);
    let out_count = if intent == PlanIntent::Burn { 0 } else { 1 };
    let mut chosen_count = 0usize;
    let mut sum_in: u128 = 0;
    let mut capped = false;
    for (_, r) in spendable.iter().take(take_n) {
        let next_bytes = framed_v1_tx_len(chosen_count + 1, out_count);
        if next_bytes > MAX_TX_FRAME_BYTES {
            capped = true;
            break;
        }
        chosen_count += 1;
        sum_in = sum_in.saturating_add(u128::from(r.amount));
    }
    if spendable.len() > chosen_count {
        capped = true;
    }
    if chosen_count == 0 {
        return Err(TransferError::InsufficientFunds {
            available: 0,
            required: 1,
        });
    }
    let frame_bytes = framed_v1_tx_len(chosen_count, out_count);
    let fee = effective_min_fee(frame_bytes, policy_num, policy_den);
    let usable_in = sum_in.min(u128::from(MAX_AMOUNT));
    if sum_in > u128::from(MAX_AMOUNT) {
        capped = true;
    }
    if usable_in <= u128::from(fee) {
        return Err(TransferError::InsufficientFunds {
            available: usable_in as u64,
            required: fee.saturating_add(1),
        });
    }
    let max_amt = (usable_in - u128::from(fee)) as u64;
    Ok(MaxTransferEstimate {
        intent,
        max_amount_atomic: max_amt,
        fee_atomic: fee,
        estimated_frame_bytes: frame_bytes,
        selected_input_count: chosen_count,
        spendable_total_atomic: spendable_total.min(u128::from(u64::MAX)) as u64,
        consolidation_helpful: selected_outpoints.is_none() && spendable.len() > chosen_count,
        capped_by_tx_limit: capped,
    })
}

/// Zero-broadcast local transaction simulation using pinned `spend_height` and UTXOs.
pub fn simulate_plan(
    plan: &UnsignedTransferPlan,
    available_utxos: &[(OutPoint, UtxoRecord)],
    policy_num: u64,
    policy_den: u64,
) -> SimulationReport {
    let ctx = SimulationContext::offline(plan);
    simulate_plan_with_context(plan, available_utxos, policy_num, policy_den, &ctx)
}

/// Zero-broadcast transaction simulation with full O14 1-to-1 input revalidation and O15
/// net-vs-gross self-send balance accounting.
pub fn simulate_plan_with_context(
    plan: &UnsignedTransferPlan,
    available_utxos: &[(OutPoint, UtxoRecord)],
    policy_num: u64,
    policy_den: u64,
    ctx: &SimulationContext,
) -> SimulationReport {
    let mut warnings = Vec::new();
    let mut blockers = Vec::new();

    if let Some(ref exp_net) = ctx.expected_network {
        if &plan.network != exp_net {
            blockers.push(format!(
                "Network mismatch: plan targets '{}', context expects '{}'.",
                plan.network, exp_net
            ));
        }
    }
    if let Some(ref exp_cid) = ctx.expected_chain_id_hex {
        if !plan.chain_id_hex.eq_ignore_ascii_case(exp_cid) {
            blockers.push(format!(
                "Chain ID mismatch: plan targets '{}', context expects '{}'.",
                plan.chain_id_hex, exp_cid
            ));
        }
    }

    let utxo_map: HashMap<(String, u32), &UtxoRecord> = available_utxos
        .iter()
        .map(|(op, rec)| ((op.txid.to_hex().to_ascii_lowercase(), op.output_index), rec))
        .collect();
    let reserved_set: HashSet<(String, u32)> = ctx
        .reserved_outpoints
        .iter()
        .map(|(t, i)| (t.to_ascii_lowercase(), *i))
        .collect();

    let balance_before: u64 = available_utxos
        .iter()
        .filter(|(_, r)| is_utxo_mature(r, plan.spend_height))
        .fold(0u64, |a, (_, r)| a.saturating_add(r.amount));

    // O14: exact 1-to-1 validation of every planned input against available UTXOs & reservations.
    let mut seen_inputs: HashSet<(String, u32)> = HashSet::new();
    let mut selected_in_sum: u128 = 0;
    for inp in &plan.inputs {
        let key = (inp.txid_hex.to_ascii_lowercase(), inp.output_index);
        if !seen_inputs.insert(key.clone()) {
            blockers.push(format!("Duplicate input outpoint {}:{}.", key.0, key.1));
            continue;
        }
        if reserved_set.contains(&key) {
            blockers.push(format!(
                "Input outpoint {}:{} is already reserved by an active transaction.",
                key.0, key.1
            ));
        }
        match utxo_map.get(&key) {
            None => {
                blockers.push(format!(
                    "Input outpoint {}:{} is missing, spent, or replaced at the current tip.",
                    key.0, key.1
                ));
            }
            Some(rec) => {
                let rec_owner_hex = rec.owner.to_hex();
                if !inp.owner_hex.eq_ignore_ascii_case(&rec_owner_hex) {
                    blockers.push(format!(
                        "Input outpoint {}:{} owner mismatch (plan={}, chain={}).",
                        key.0, key.1, inp.owner_hex, rec_owner_hex
                    ));
                }
                if inp.amount != rec.amount {
                    blockers.push(format!(
                        "Input outpoint {}:{} amount mismatch (plan={}, chain={}).",
                        key.0, key.1, inp.amount, rec.amount
                    ));
                }
                if inp.created_height != rec.created_height || inp.is_coinbase != rec.is_coinbase {
                    blockers.push(format!(
                        "Input outpoint {}:{} metadata mismatch vs live UTXO set.",
                        key.0, key.1
                    ));
                }
                if !is_utxo_mature(rec, plan.spend_height) {
                    blockers.push(format!(
                        "Coinbase input {}:{} is immature at spend height {}.",
                        key.0, key.1, plan.spend_height
                    ));
                }
            }
        }
        selected_in_sum = selected_in_sum.saturating_add(u128::from(inp.amount));
    }

    let recs = match plan.effective_recipients() {
        Ok(r) => r,
        Err(e) => {
            blockers.push(e.to_string());
            Vec::new()
        }
    };
    let out_count = recs.len() + usize::from(plan.change_amount > 0);
    if out_count > MAX_TX_ITEMS {
        blockers.push(format!("Output count {out_count} exceeds limit {MAX_TX_ITEMS}."));
    }
    if plan.inputs.is_empty() || plan.inputs.len() > MAX_TX_ITEMS {
        blockers.push(format!("Input count {} outside 1..={MAX_TX_ITEMS}.", plan.inputs.len()));
    }
    let frame_bytes = framed_v1_tx_len(plan.inputs.len(), out_count);
    if frame_bytes > MAX_TX_FRAME_BYTES {
        blockers.push(format!("Frame size {frame_bytes} B exceeds {MAX_TX_FRAME_BYTES} B."));
    }
    let min_fee = effective_min_fee(frame_bytes, policy_num, policy_den);
    if plan.fee < min_fee {
        blockers.push(format!("Fee {} uni is below required minimum {} uni.", plan.fee, min_fee));
    }
    let sum_in: u128 = plan.inputs.iter().map(|i| u128::from(i.amount)).sum();
    let sum_rec: u128 = recs.iter().map(|o| u128::from(o.amount)).sum();
    let sum_out = sum_rec
        .saturating_add(u128::from(plan.change_amount))
        .saturating_add(u128::from(plan.fee))
        .saturating_add(u128::from(plan.burn));
    if sum_in != sum_out {
        blockers.push(format!("Balance equation mismatch: inputs={sum_in} != outputs+fee+burn={sum_out}."));
    }
    if sum_in > u128::from(MAX_AMOUNT) {
        blockers.push(format!("Total input amount exceeds MAX_AMOUNT ({MAX_AMOUNT})."));
    }

    // O15: distinguish external payments vs self-return (self-sent recipient outputs + change).
    let self_owner = plan.change_owner_hex.to_ascii_lowercase();
    let mut external_payments: u128 = 0;
    let mut self_return: u128 = u128::from(plan.change_amount);
    for o in &recs {
        if !self_owner.is_empty() && o.owner_hex.eq_ignore_ascii_case(&self_owner) {
            self_return = self_return.saturating_add(u128::from(o.amount));
        } else {
            external_payments = external_payments.saturating_add(u128::from(o.amount));
        }
    }
    let gross_outputs = sum_rec.saturating_add(u128::from(plan.change_amount));
    let net_debit = external_payments
        .saturating_add(u128::from(plan.fee))
        .saturating_add(u128::from(plan.burn));
    let total_debit = sum_rec
        .saturating_add(u128::from(plan.fee))
        .saturating_add(u128::from(plan.burn));

    if plan.intent == PlanIntent::Burn {
        warnings.push("Protocol burn is irreversible once confirmed on chain.".into());
    }
    if plan.inputs.len() > 20 {
        warnings.push(format!("Uses {} inputs; higher fee due to larger transaction size.", plan.inputs.len()));
    }
    if !ctx.live_evidence {
        warnings.push("Offline simulation: live tip UTXOs and fee policy were not queried.".into());
    }
    let balance_after = balance_before.saturating_sub(net_debit.min(u128::from(u64::MAX)) as u64);
    let immediate_available_after =
        balance_before.saturating_sub(selected_in_sum.min(u128::from(u64::MAX)) as u64);

    SimulationReport {
        eligible: blockers.is_empty(),
        intent: plan.intent,
        spend_height: plan.spend_height,
        estimated_frame_bytes: frame_bytes,
        min_fee_atomic: min_fee,
        fee_atomic: plan.fee,
        burn_atomic: plan.burn,
        total_recipients_atomic: sum_rec.min(u128::from(u64::MAX)) as u64,
        change_atomic: plan.change_amount,
        total_debit_atomic: total_debit.min(u128::from(u64::MAX)) as u64,
        gross_outputs_atomic: gross_outputs.min(u128::from(u64::MAX)) as u64,
        external_payments_atomic: external_payments.min(u128::from(u64::MAX)) as u64,
        self_return_atomic: self_return.min(u128::from(u64::MAX)) as u64,
        immediate_available_after_atomic: immediate_available_after,
        balance_before_atomic: balance_before,
        balance_after_atomic: balance_after,
        network: plan.network.clone(),
        chain_id_hex: plan.chain_id_hex.clone(),
        tip_id_hex: ctx.tip_id_hex.clone(),
        tip_height: ctx.tip_height,
        state_version: ctx.state_version,
        live_evidence: ctx.live_evidence,
        outputs_count: out_count,
        inputs_count: plan.inputs.len(),
        warnings,
        blockers,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedTransferPacket {
    pub txid_hex: String,
    pub witness_id_hex: String,
    pub raw_tx_hex: String,
    pub fee: u64,
    pub burn: u64,
    #[serde(default)]
    pub frame_bytes: usize,
}

/// Offline signing using the canonical consensus `auth_msg` builder + immediate local verify.
/// Supports legacy v1 single-recipient plans AND v2 `Send` / `MultiSend` / output-free `Burn`.
pub fn sign_transfer_plan(
    keypair: &MlDsa44KeyPair,
    plan: &UnsignedTransferPlan,
) -> Result<SignedTransferPacket, TransferError> {
    let my_owner = keypair.owner();
    let chain_id_b: [u8; 32] = hex::decode(&plan.chain_id_hex)
        .map_err(|_| TransferError::SignFailed("bad chain_id".into()))?
        .try_into()
        .map_err(|_| TransferError::SignFailed("bad chain_id len".into()))?;
    let change_b: [u8; 48] = hex::decode(&plan.change_owner_hex)
        .map_err(|_| TransferError::SignFailed("bad change owner".into()))?
        .try_into()
        .map_err(|_| TransferError::SignFailed("bad change owner len".into()))?;

    let recs = plan.effective_recipients()?;
    let mut outputs = Vec::with_capacity(recs.len() + usize::from(plan.change_amount > 0));
    let mut sum_rec_u128: u128 = 0;
    for r in &recs {
        if r.amount == 0 {
            return Err(TransferError::ZeroAmount);
        }
        let owner_b: [u8; 48] = hex::decode(&r.owner_hex)
            .map_err(|_| TransferError::SignFailed("bad recipient owner".into()))?
            .try_into()
            .map_err(|_| TransferError::SignFailed("bad recipient len".into()))?;
        if upow_primitives::PUBLIC_TESTNET
            && decode_owner_address(AddressNetwork::active(), &r.address)?.0 != owner_b
        {
            return Err(TransferError::SignFailed("recipient address/owner mismatch".into()));
        }
        sum_rec_u128 = sum_rec_u128
            .checked_add(u128::from(r.amount))
            .ok_or(TransferError::AmountOverflow)?;
        outputs.push(TxOutput {
            amount: r.amount,
            owner: Hash384(owner_b),
        });
    }
    if plan.change_amount > 0 {
        outputs.push(TxOutput {
            amount: plan.change_amount,
            owner: Hash384(change_b),
        });
    }
    if outputs.len() > MAX_TX_ITEMS {
        return Err(TransferError::TooManyOutputs { count: outputs.len() });
    }
    if plan.intent == PlanIntent::Burn && plan.burn == 0 {
        return Err(TransferError::ZeroAmount);
    }

    if upow_primitives::PUBLIC_TESTNET {
        if chain_id_b != upow_primitives::TESTNET_CHAIN_ID_BYTES
            || plan.network != AddressNetwork::active().hrp_str()
            || change_b != my_owner.0
            || plan.inputs.is_empty()
            || plan.inputs.len() > MAX_TX_ITEMS
        {
            return Err(TransferError::SignFailed("inconsistent public testnet plan".into()));
        }
        let debit = sum_rec_u128
            .checked_add(u128::from(plan.change_amount))
            .and_then(|v| v.checked_add(u128::from(plan.fee)))
            .and_then(|v| v.checked_add(u128::from(plan.burn)))
            .ok_or(TransferError::AmountOverflow)?;
        let input_sum: u128 = plan.inputs.iter().map(|i| u128::from(i.amount)).sum();
        if debit != input_sum || debit > i64::MAX as u128 {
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

    let refs: Vec<(OutPoint, &MlDsa44KeyPair, &UtxoRecord)> =
        inputs.iter().map(|(op, rec)| (*op, keypair, rec)).collect();
    let tx = build_signed_tx(Hash256(chain_id_b), refs, outputs.clone(), plan.fee, plan.burn);
    let raw = tx
        .encode_framed()
        .map_err(|e| TransferError::SignFailed(e.to_string()))?;
    let frame_bytes = raw.len();
    let minimum = upow_primitives::minimum_fee(frame_bytes);
    if plan.fee < minimum {
        return Err(TransferError::FeeTooLow(minimum));
    }

    // Local decode + ML-DSA-44 signature + exact output order self-check.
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
        if nb.fee != plan.fee || nb.burn != plan.burn || nb.outputs != outputs {
            return Err(TransferError::SignFailed("encoded output/fee/burn mismatch".into()));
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
        frame_bytes,
    })
}

/// Neutralizes CSV formula-injection prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`).
pub fn csv_safe_cell(s: &str) -> String {
    let needs_prefix = s
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'));
    let val = if needs_prefix {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if val.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryCsvRow {
    pub txid: String,
    pub height: u64,
    pub kind: String,
    pub amount_atomic: u64,
    pub fee_atomic: u64,
    pub burn_atomic: u64,
    pub status: String,
    pub note: Option<String>,
}

/// Exports transaction history with exact 8-decimal amounts and safe spreadsheet escaping.
/// Private notes are excluded unless `include_notes` is explicitly `true`.
pub fn export_history_csv(rows: &[HistoryCsvRow], include_notes: bool) -> String {
    let mut out = if include_notes {
        String::from("txid,height,kind,amount_upow,fee_upow,burn_upow,status,note\n")
    } else {
        String::from("txid,height,kind,amount_upow,fee_upow,burn_upow,status\n")
    };
    for r in rows {
        let base = format!(
            "{},{},{},{},{},{},{}",
            csv_safe_cell(&r.txid),
            r.height,
            csv_safe_cell(&r.kind),
            format_upow_atomic(r.amount_atomic),
            format_upow_atomic(r.fee_atomic),
            format_upow_atomic(r.burn_atomic),
            csv_safe_cell(&r.status),
        );
        if include_notes {
            let note = r.note.as_deref().unwrap_or("");
            out.push_str(&format!("{base},{}\n", csv_safe_cell(note)));
        } else {
            out.push_str(&format!("{base}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_consensus::{validate_normal_tx_against_view, ChainManifest, ChainReadView, ConsensusError, DaaClockState, TipInfo};
    use upow_primitives::{ACTIVE_CHAIN_ID_BYTES, U512};

    struct MemView {
        manifest: ChainManifest,
        tip: TipInfo,
        utxos: HashMap<OutPoint, UtxoRecord>,
    }
    impl MemView {
        fn new(cid: Hash256, utxos: HashMap<OutPoint, UtxoRecord>, height: u64) -> Self {
            let mut manifest = ChainManifest::active_network();
            manifest.chain_id = cid;
            Self {
                manifest,
                tip: TipInfo {
                    block_id: Hash384::ZERO,
                    height,
                    timestamp: 1_800_000_000,
                    work: U512::ZERO,
                    daa_clock: DaaClockState::GENESIS,
                },
                utxos,
            }
        }
    }
    impl ChainReadView for MemView {
        fn manifest(&self) -> &ChainManifest { &self.manifest }
        fn tip(&self) -> &TipInfo { &self.tip }
        fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> { Ok(vec![1_800_000_000]) }
        fn total_minted(&self) -> u128 { 0 }
        fn total_burned(&self) -> u128 { 0 }
        fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
            Ok(self.utxos.get(op).cloned())
        }
    }

    fn kp(_seed: u8) -> MlDsa44KeyPair {
        MlDsa44KeyPair::generate().unwrap()
    }

    fn utxo(id: u64, amount: u64, owner: Hash384, height: u64, cb: bool) -> (OutPoint, UtxoRecord) {
        let mut h = [0u8; 48];
        h[40..48].copy_from_slice(&id.to_be_bytes());
        (
            OutPoint {
                txid: Hash384(h),
                output_index: 0,
            },
            UtxoRecord {
                amount,
                owner,
                created_height: height,
                is_coinbase: cb,
            },
        )
    }

    fn net_and_cid() -> (AddressNetwork, Hash256) {
        (AddressNetwork::active(), Hash256(ACTIVE_CHAIN_ID_BYTES))
    }

    #[test]
    fn locale_amount_parser_en_and_tr() {
        assert_eq!(parse_upow_atomic_locale("1000.00000001", AmountLocale::En).unwrap(), 1000 * COIN + 1);
        assert_eq!(parse_upow_atomic_locale("1000,00000001", AmountLocale::Tr).unwrap(), 1000 * COIN + 1);
        assert!(parse_upow_atomic_locale("1,000.50", AmountLocale::En).is_err());
        assert!(parse_upow_atomic_locale("1.000,50", AmountLocale::Tr).is_err());
        assert!(parse_upow_atomic_locale("-1", AmountLocale::En).is_err());
        assert!(parse_upow_atomic_locale("1e5", AmountLocale::En).is_err());
        assert!(parse_upow_atomic_locale("1.000000001", AmountLocale::En).is_err());
    }

    #[test]
    fn section_4_2_all_payment_fixtures_and_consensus_verify() {
        let (net, cid) = net_and_cid();
        let alice = kp(1);
        let bob = kp(2);
        let bob_addr = encode_owner_address(net, &bob.owner()).unwrap();

        // 1. 1 x 1000 UPOW Max = 999.99999999 + 1 uni fee
        let u1 = vec![utxo(1, 1000 * COIN, alice.owner(), 1, false)];
        let mx = compute_max_plan(200, &u1, alice.owner(), PlanIntent::Send, None, 1, 4096).unwrap();
        assert_eq!(mx.max_amount_atomic, 999 * COIN + 99_999_999);
        assert_eq!(mx.fee_atomic, 1);
        assert!(prepare_plan_v2(net, cid, 200, &u1, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), 1000 * COIN)], 0, None, 1, 4096).is_err());

        // 2. 2 x 1000 UPOW Send 1500 = 4021 B, 1 uni fee, 499.99999999 change
        let u2 = vec![
            utxo(1, 1000 * COIN, alice.owner(), 1, false),
            utxo(2, 1000 * COIN, alice.owner(), 1, false),
        ];
        let p2 = prepare_plan_v2(net, cid, 200, &u2, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), 1500 * COIN)], 0, None, 1, 4096).unwrap();
        assert_eq!(p2.estimated_frame_bytes, 4021);
        assert_eq!(p2.fee, 1);
        assert_eq!(p2.change_amount, 500 * COIN - 1);
        let s2 = sign_transfer_plan(&alice, &p2).unwrap();
        assert_eq!(s2.frame_bytes, 4021);
        let mut mv = MemView::new(cid, u2.iter().cloned().collect(), 200);
        let decoded = Transaction::decode_from_reader(&mut ByteReader::new(&hex::decode(&s2.raw_tx_hex).unwrap())).unwrap();
        assert!(validate_normal_tx_against_view(&mv, &decoded, 201).is_ok());

        // 3. 4 x 300 UPOW Send 1001 = 4129 B, 2 uni fee, 198.99999998 change
        let u4: Vec<_> = (1..=4).map(|i| utxo(i, 300 * COIN, alice.owner(), 1, false)).collect();
        let p4 = prepare_plan_v2(net, cid, 200, &u4, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), 1001 * COIN)], 0, None, 1, 4096).unwrap();
        assert_eq!(p4.estimated_frame_bytes, 4129);
        assert_eq!(p4.fee, 2);
        assert_eq!(p4.change_amount, 199 * COIN - 2);

        // 4. 128 x 1 uni + 1 x 2000 UPOW Send 1500 succeeds via large-input fallback!
        let mut frag: Vec<_> = (1..=128).map(|i| utxo(i, 1, alice.owner(), 1, false)).collect();
        frag.push(utxo(200, 2000 * COIN, alice.owner(), 1, false));
        let pf = prepare_plan_v2(net, cid, 200, &frag, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), 1500 * COIN)], 0, None, 1, 4096).unwrap();
        assert_eq!(pf.inputs.len(), 1);
        assert_eq!(pf.inputs[0].amount, 2000 * COIN);

        // 5. Coinbase h=50 maturity at tips 148, 149, 150
        let cb = vec![utxo(9, 1000 * COIN, alice.owner(), 50, true)];
        assert!(prepare_plan_v2(net, cid, 148, &cb, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), COIN)], 0, None, 1, 4096).is_err());
        assert!(prepare_plan_v2(net, cid, 149, &cb, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), COIN)], 0, None, 1, 4096).is_ok());
        assert!(prepare_plan_v2(net, cid, 150, &cb, alice.owner(), PlanIntent::Send, &[(bob_addr.clone(), COIN)], 0, None, 1, 4096).is_ok());

        // 6. Full burn 1 UPOW -> 99,999,999 uni burned, 1 uni fee, 0 outputs!
        let ub = vec![utxo(7, COIN, alice.owner(), 1, false)];
        let pb = prepare_plan_v2(net, cid, 200, &ub, alice.owner(), PlanIntent::Burn, &[], COIN - 1, None, 1, 4096).unwrap();
        assert_eq!(pb.outputs.len(), 0);
        assert_eq!(pb.change_amount, 0);
        assert_eq!(pb.burn, COIN - 1);
        assert_eq!(pb.fee, 1);
        let sb = sign_transfer_plan(&alice, &pb).unwrap();
        let db = Transaction::decode_from_reader(&mut ByteReader::new(&hex::decode(&sb.raw_tx_hex).unwrap())).unwrap();
        mv.utxos.insert(ub[0].0, ub[0].1.clone());
        assert!(validate_normal_tx_against_view(&mv, &db, 201).is_ok());

        // 7. Output slot cap: 127 + change OK, 128 exact OK, 128 + change rejected, 129 rejected
        let big = vec![utxo(8, 10 * COIN, alice.owner(), 1, false)];
        let recs_127: Vec<_> = (0..127).map(|_| (bob_addr.clone(), 1u64)).collect();
        assert!(prepare_plan_v2(net, cid, 200, &big, alice.owner(), PlanIntent::MultiSend, &recs_127, 0, None, 1, 4096).is_ok());
        let recs_128: Vec<_> = (0..128).map(|_| (bob_addr.clone(), 1u64)).collect();
        assert!(matches!(
            prepare_plan_v2(net, cid, 200, &big, alice.owner(), PlanIntent::MultiSend, &recs_128, 0, None, 1, 4096),
            Err(TransferError::TooManyOutputs { count: 129 })
        ));
        let exact_128_fee = effective_min_fee(framed_v1_tx_len(1, 128), 1, 4096);
        let exact_u = vec![utxo(8, 128 + exact_128_fee, alice.owner(), 1, false)];
        assert!(prepare_plan_v2(net, cid, 200, &exact_u, alice.owner(), PlanIntent::MultiSend, &recs_128, 0, None, 1, 4096).is_ok());
        let recs_129: Vec<_> = (0..129).map(|_| (bob_addr.clone(), 1u64)).collect();
        assert!(matches!(
            prepare_plan_v2(net, cid, 200, &big, alice.owner(), PlanIntent::MultiSend, &recs_129, 0, None, 1, 4096),
            Err(TransferError::TooManyOutputs { count: 129 })
        ));

        // 8. Safe CSV escaping & notes excluded by default
        let csv_no_note = export_history_csv(&[HistoryCsvRow {
            txid: "abc".into(),
            height: 10,
            kind: "send".into(),
            amount_atomic: COIN,
            fee_atomic: 1,
            burn_atomic: 0,
            status: "confirmed".into(),
            note: Some("=CMD()".into()),
        }], false);
        assert!(!csv_no_note.contains("CMD"));
        let csv_note = export_history_csv(&[HistoryCsvRow {
            txid: "abc".into(),
            height: 10,
            kind: "send".into(),
            amount_atomic: COIN,
            fee_atomic: 1,
            burn_atomic: 0,
            status: "confirmed".into(),
            note: Some("=CMD()".into()),
        }], true);
        assert!(csv_note.contains("'=CMD()"));
    }

    #[test]
    fn coinbase_multi_input_auto_fee_and_consolidation() {
        let net = AddressNetwork::active();
        let cid = Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES);
        let alice = MlDsa44KeyPair::generate().unwrap();
        let bob = MlDsa44KeyPair::generate().unwrap();
        let alice_addr = encode_owner_address(net, &alice.owner()).unwrap();
        let bob_addr = encode_owner_address(net, &bob.owner()).unwrap();

        // 130 mature 1,000-UPOW coinbase UTXOs (created at height 1, tip height 200).
        let coinbase_utxos: Vec<_> = (1..=130u64)
            .map(|i| utxo(i, 1_000 * COIN, alice.owner(), 1, true))
            .collect();

        // 5-input send (5,000 UPOW) crosses the 4,096 B quantum -> exact fee is 2 uni.
        let p5 = prepare_plan_v2(
            net,
            cid,
            200,
            &coinbase_utxos,
            alice.owner(),
            PlanIntent::Send,
            &[(bob_addr.clone(), 5_000 * COIN)],
            0,
            None,
            1,
            FEE_QUANTUM_BYTES as u64,
        )
        .unwrap();
        assert_eq!(p5.inputs.len(), 6);
        assert_eq!(p5.fee, 2);
        assert_eq!(p5.change_amount, 1_000 * COIN - 2);

        // 50-input send (50,000 UPOW) -> exact fee is 2 uni.
        let p50 = prepare_plan_v2(
            net,
            cid,
            200,
            &coinbase_utxos,
            alice.owner(),
            PlanIntent::Send,
            &[(bob_addr, 50_000 * COIN)],
            0,
            None,
            1,
            FEE_QUANTUM_BYTES as u64,
        )
        .unwrap();
        assert_eq!(p50.inputs.len(), 51);
        assert_eq!(p50.fee, 2);
        assert_eq!(p50.change_amount, 1_000 * COIN - 2);

        // Max estimate flags consolidation_helpful and caps at 128 inputs (128,000 UPOW - 3 uni).
        let max_est = compute_max_plan(
            200,
            &coinbase_utxos,
            alice.owner(),
            PlanIntent::Send,
            None,
            1,
            FEE_QUANTUM_BYTES as u64,
        )
        .unwrap();
        assert_eq!(max_est.selected_input_count, 128);
        assert_eq!(max_est.fee_atomic, 3);
        assert_eq!(max_est.max_amount_atomic, 128_000 * COIN - 3);
        assert!(max_est.consolidation_helpful);
        assert!(max_est.capped_by_tx_limit);

        // 128-input self-send consolidation succeeds with 0 change and 3 uni fee.
        let p128 = prepare_plan_v2(
            net,
            cid,
            200,
            &coinbase_utxos,
            alice.owner(),
            PlanIntent::Send,
            &[(alice_addr, max_est.max_amount_atomic)],
            0,
            None,
            1,
            FEE_QUANTUM_BYTES as u64,
        )
        .unwrap();
        assert_eq!(p128.inputs.len(), 128);
        assert_eq!(p128.fee, 3);
        assert_eq!(p128.change_amount, 0);
        let sim = simulate_plan(&p128, &coinbase_utxos, 1, FEE_QUANTUM_BYTES as u64);
        assert!(sim.eligible, "blockers: {:?}", sim.blockers);
    }

    #[test]
    fn o14_and_o15_input_revalidation_and_self_send_net_balance() {
        let (net, cid) = net_and_cid();
        let alice = kp(11);
        let alice_addr = encode_owner_address(net, &alice.owner()).unwrap();
        let bob = kp(12);
        let u10 = vec![utxo(42, 10 * COIN, alice.owner(), 1, false)];

        // O15: 10 UPOW wallet sending 4 UPOW to self with 1 uni fee -> net balance after is 9.99999999 UPOW.
        let self_plan = prepare_plan_v2(
            net,
            cid,
            200,
            &u10,
            alice.owner(),
            PlanIntent::Send,
            &[(alice_addr, 4 * COIN)],
            0,
            None,
            1,
            FEE_QUANTUM_BYTES as u64,
        )
        .unwrap();
        let ctx_live = SimulationContext {
            expected_network: Some(net.hrp_str().to_string()),
            expected_chain_id_hex: Some(cid.to_hex()),
            tip_id_hex: Some("aa".repeat(48)),
            tip_height: Some(199),
            state_version: Some(77),
            live_evidence: true,
            reserved_outpoints: Vec::new(),
        };
        let sim_self = simulate_plan_with_context(&self_plan, &u10, 1, FEE_QUANTUM_BYTES as u64, &ctx_live);
        assert!(sim_self.eligible, "blockers: {:?}", sim_self.blockers);
        assert_eq!(sim_self.balance_before_atomic, 10 * COIN);
        assert_eq!(sim_self.external_payments_atomic, 0);
        assert_eq!(sim_self.self_return_atomic, 10 * COIN - 1);
        assert_eq!(sim_self.gross_outputs_atomic, 10 * COIN - 1);
        assert_eq!(sim_self.balance_after_atomic, 10 * COIN - 1);
        assert_eq!(sim_self.immediate_available_after_atomic, 0);
        assert_eq!(sim_self.state_version, Some(77));
        assert!(sim_self.live_evidence);

        // O14: missing input (empty UTXO set) MUST block simulation.
        let sim_missing = simulate_plan_with_context(&self_plan, &[], 1, FEE_QUANTUM_BYTES as u64, &ctx_live);
        assert!(!sim_missing.eligible);
        assert!(sim_missing.blockers.iter().any(|b| b.contains("missing")));

        // O14: reserved input MUST block simulation.
        let mut ctx_res = ctx_live.clone();
        ctx_res.reserved_outpoints.push((self_plan.inputs[0].txid_hex.clone(), self_plan.inputs[0].output_index));
        let sim_reserved = simulate_plan_with_context(&self_plan, &u10, 1, FEE_QUANTUM_BYTES as u64, &ctx_res);
        assert!(!sim_reserved.eligible);
        assert!(sim_reserved.blockers.iter().any(|b| b.contains("reserved")));

        // O14: replaced owner MUST block simulation.
        let u_other_owner = vec![utxo(42, 10 * COIN, bob.owner(), 1, false)];
        let sim_owner = simulate_plan_with_context(&self_plan, &u_other_owner, 1, FEE_QUANTUM_BYTES as u64, &ctx_live);
        assert!(!sim_owner.eligible);
        assert!(sim_owner.blockers.iter().any(|b| b.contains("owner mismatch")));

        // O14: immature coinbase at spend_height MUST block simulation.
        let u_immature = vec![utxo(42, 10 * COIN, alice.owner(), 180, true)];
        let sim_imm = simulate_plan_with_context(&self_plan, &u_immature, 1, FEE_QUANTUM_BYTES as u64, &ctx_live);
        assert!(!sim_imm.eligible);
        assert!(sim_imm.blockers.iter().any(|b| b.contains("immature")));
    }
}
