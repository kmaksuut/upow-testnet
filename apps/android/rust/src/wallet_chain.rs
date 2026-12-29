//! Strict remote UTXO parsing, K14 reserved-outpoint exclusion, iterative exact fee calculation,
//! and local ML-DSA-44 signing for Android (U-PoW 1.0.2).

use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Value};
use upow_consensus::{ChainManifest, UtxoRecord};
use upow_primitives::{Hash384, OutPoint, COINBASE_MATURITY};
use upow_wallet::{
    compute_max_plan, decode_owner_address, encode_owner_address, format_upow_atomic,
    parse_upow_atomic, prepare_plan_v2, prepare_transfer_plan, sign_transfer_plan,
    AddressNetwork, PlanIntent, TransferError, UnsignedTransferPlan, WalletKeystore,
};

use crate::{load_wallet_registry, AndroidWalletAccountMeta};

fn account(dir: &Path, account_id: &str) -> Result<AndroidWalletAccountMeta, String> {
    load_wallet_registry(dir)?
        .accounts
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or_else(|| "Account not found.".into())
}

fn parse_reserved_outpoints(raw_json: &str) -> Result<HashSet<(Hash384, u32)>, String> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return Ok(HashSet::new());
    }
    let arr: Vec<String> = serde_json::from_str(trimmed)
        .map_err(|e| format!("Invalid reserved_outpoints_json: {e}"))?;
    let mut set = HashSet::with_capacity(arr.len());
    for entry in arr {
        let Some((tx_hex, vout_s)) = entry.split_once(':') else {
            return Err("Invalid reserved outpoint format (expected txid:vout).".into());
        };
        let txid = Hash384::from_hex(tx_hex).map_err(|e| format!("Invalid reserved txid: {e}"))?;
        let vout = vout_s
            .parse::<u32>()
            .map_err(|_| "Invalid reserved outpoint vout.".to_string())?;
        set.insert((txid, vout));
    }
    Ok(set)
}

fn parse_strict_u64(val: &Value, field: &str) -> Result<u64, String> {
    match val {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| format!("Remote UTXO missing or invalid numeric field '{field}'.")),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s
            .parse::<u64>()
            .map_err(|_| format!("Remote UTXO field '{field}' out of u64 range.")),
        _ => Err(format!("Remote UTXO missing or malformed field '{field}'.")),
    }
}

pub fn prepare_remote(
    dir: &str,
    account_id: &str,
    remote_utxos_json: &str,
    recipient: &str,
    amount: &str,
) -> Result<String, String> {
    prepare_remote_with_reserved(dir, account_id, remote_utxos_json, recipient, amount, "[]")
}

pub fn prepare_remote_with_reserved(
    dir: &str,
    account_id: &str,
    remote_utxos_json: &str,
    recipient: &str,
    amount: &str,
    reserved_outpoints_json: &str,
) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let owner = Hash384::from_hex(&account.owner_hex).map_err(|e| e.to_string())?;
    let amount = parse_upow_atomic(amount.trim()).map_err(|e| e.to_string())?;
    let reserved = parse_reserved_outpoints(reserved_outpoints_json)?;

    let payload: Value = serde_json::from_str(remote_utxos_json)
        .map_err(|e| format!("Invalid remote UTXO JSON: {e}"))?;
    let manifest = ChainManifest::active_network();
    if payload["chain_id"].as_str().map(|s| s.to_ascii_lowercase())
        != Some(manifest.chain_id.to_hex())
        || payload["genesis_id"]
            .as_str()
            .map(|s| s.to_ascii_lowercase())
            != Some(manifest.genesis_id.to_hex())
    {
        return Err("Remote network or genesis mismatch (expected UPOW-TESTNET-2).".into());
    }
    if payload["owner_hex"]
        .as_str()
        .map(|s| s.to_ascii_lowercase())
        != Some(account.owner_hex.to_ascii_lowercase())
    {
        return Err("Remote outputs do not belong to the selected account.".into());
    }
    let tip_height = payload["tip_height"]
        .as_u64()
        .ok_or("Remote response missing tip_height.")?;
    let tip_id = payload["tip_id"]
        .as_str()
        .filter(|s| s.len() == 96)
        .ok_or("Remote response missing tip_id.")?;
    let arr = payload["utxos"]
        .as_array()
        .ok_or("Remote UTXO list missing.")?;

    let mut items = Vec::with_capacity(arr.len());
    let mut mature_unreserved: u128 = 0;
    let mut immature_total: u128 = 0;
    let mut reserved_total: u128 = 0;
    let spend_height = tip_height.saturating_add(1);

    for item in arr {
        let txid_hex = item["txid"]
            .as_str()
            .ok_or("Remote UTXO missing required field 'txid'.")?;
        let txid = Hash384::from_hex(txid_hex).map_err(|e| format!("Invalid UTXO txid: {e}"))?;
        let vout_u64 = parse_strict_u64(&item["vout"], "vout")?;
        let vout = u32::try_from(vout_u64)
            .map_err(|_| "Remote UTXO field 'vout' exceeds u32.".to_string())?;
        let amt = parse_strict_u64(&item["amount_atomic"], "amount_atomic")?;
        if amt == 0 {
            return Err("Remote UTXO contains zero amount_atomic.".into());
        }
        let created_height = parse_strict_u64(&item["created_height"], "created_height")?;
        let is_coinbase = item["is_coinbase"]
            .as_bool()
            .ok_or("Remote UTXO missing or invalid boolean field 'is_coinbase'.")?;

        let is_mature = !is_coinbase || spend_height.saturating_sub(created_height) >= COINBASE_MATURITY;
        if reserved.contains(&(txid, vout)) {
            reserved_total = reserved_total.saturating_add(u128::from(amt));
            continue;
        }
        if is_mature {
            mature_unreserved = mature_unreserved.saturating_add(u128::from(amt));
        } else {
            immature_total = immature_total.saturating_add(u128::from(amt));
        }

        items.push((
            OutPoint {
                txid,
                output_index: vout,
            },
            UtxoRecord {
                amount: amt,
                owner,
                created_height,
                is_coinbase,
            },
        ));
    }

    let fee_num = payload["min_fee_per_byte_num"].as_u64().unwrap_or(0);
    let fee_den = payload["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1);
    let base_fee_for_size = |sz: usize| -> u64 {
        let proto = upow_primitives::minimum_fee(sz);
        if fee_num > 0 {
            let mp = ((sz as u128) * u128::from(fee_num) + u128::from(fee_den) - 1)
                / u128::from(fee_den);
            mp.max(u128::from(proto)).min(u128::from(u64::MAX)) as u64
        } else {
            proto
        }
    };

    // Iteratively converge on the exact size-based fee after coin selection.
    let mut fee = base_fee_for_size(
        8 + 59 + 54 + 56 * 2 + 2 + upow_primitives::MLDSA44_PUBLIC_KEY_LEN + upow_primitives::MLDSA44_SIGNATURE_LEN,
    );
    let mut chosen_plan: Option<UnsignedTransferPlan> = None;
    for _ in 0..8 {
        match prepare_transfer_plan(
            AddressNetwork::active(),
            manifest.chain_id,
            tip_height,
            &items,
            owner,
            recipient.trim(),
            amount,
            fee,
            0,
        ) {
            Ok(p) => {
                let actual_sz = 8
                    + 59
                    + 54 * p.inputs.len()
                    + 56 * (1 + usize::from(p.change_amount > 0))
                    + 2
                    + upow_primitives::MLDSA44_PUBLIC_KEY_LEN
                    + upow_primitives::MLDSA44_SIGNATURE_LEN;
                let exact_fee = base_fee_for_size(actual_sz);
                if exact_fee > fee {
                    fee = exact_fee;
                    continue;
                }
                chosen_plan = Some(p);
                break;
            }
            Err(TransferError::FeeTooLow(min_f)) => {
                fee = min_f;
            }
            Err(TransferError::InsufficientFunds { required, .. }) => {
                let mut msg = format!(
                    "Insufficient available balance: need {} UPOW (incl. fee).",
                    format_upow_atomic(required)
                );
                if immature_total > 0 {
                    msg.push_str(&format!(
                        " {} UPOW is immature coinbase.",
                        format_upow_atomic(immature_total.min(u128::from(u64::MAX)) as u64)
                    ));
                }
                if reserved_total > 0 {
                    msg.push_str(&format!(
                        " {} UPOW is locked by pending outgoing transfers.",
                        format_upow_atomic(reserved_total.min(u128::from(u64::MAX)) as u64)
                    ));
                }
                return Err(msg);
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let plan = chosen_plan.ok_or("Could not converge on exact fee for selected inputs.")?;
    let total_debited = plan
        .send_amount
        .checked_add(plan.fee)
        .and_then(|v| v.checked_add(plan.burn))
        .ok_or("Total debit overflow.")?;

    Ok(json!({
        "ok": true,
        "account_id": account_id,
        "source_node_id": payload["source_node_id"].as_str().unwrap_or("remote"),
        "source_kind": "trusted_remote_gateway",
        "tip_id": tip_id,
        "tip_height": tip_height,
        "state_version": payload["state_version"],
        "plan": plan,
        "amount": format_upow_atomic(plan.send_amount),
        "amount_atomic": plan.send_amount.to_string(),
        "fee": format_upow_atomic(plan.fee),
        "fee_atomic": plan.fee.to_string(),
        "burn": format_upow_atomic(plan.burn),
        "burn_atomic": plan.burn.to_string(),
        "total_debited": format_upow_atomic(total_debited),
        "total_debited_atomic": total_debited.to_string(),
        "change": format_upow_atomic(plan.change_amount),
        "recipient": plan.recipient_address,
        "input_count": plan.inputs.len(),
    })
    .to_string())
}

struct ParsedRemoteUtxos {
    items: Vec<(OutPoint, UtxoRecord)>,
    owner: Hash384,
    tip_height: u64,
    tip_id: String,
    source_node_id: String,
    state_version: Value,
    fee_num: u64,
    fee_den: u64,
    immature_total: u128,
    reserved_total: u128,
}

fn parse_remote_utxo_bundle(
    account: &AndroidWalletAccountMeta,
    remote_utxos_json: &str,
    reserved_outpoints_json: &str,
) -> Result<ParsedRemoteUtxos, String> {
    let owner = Hash384::from_hex(&account.owner_hex).map_err(|e| e.to_string())?;
    let reserved = parse_reserved_outpoints(reserved_outpoints_json)?;

    let payload: Value = serde_json::from_str(remote_utxos_json)
        .map_err(|e| format!("Invalid remote UTXO JSON: {e}"))?;
    let manifest = ChainManifest::active_network();
    if payload["chain_id"].as_str().map(|s| s.to_ascii_lowercase())
        != Some(manifest.chain_id.to_hex())
        || payload["genesis_id"]
            .as_str()
            .map(|s| s.to_ascii_lowercase())
            != Some(manifest.genesis_id.to_hex())
    {
        return Err("Remote network or genesis mismatch (expected UPOW-TESTNET-2).".into());
    }
    if payload["owner_hex"]
        .as_str()
        .map(|s| s.to_ascii_lowercase())
        != Some(account.owner_hex.to_ascii_lowercase())
    {
        return Err("Remote outputs do not belong to the selected account.".into());
    }
    let tip_height = payload["tip_height"]
        .as_u64()
        .ok_or("Remote response missing tip_height.")?;
    let tip_id = payload["tip_id"]
        .as_str()
        .filter(|s| s.len() == 96)
        .ok_or("Remote response missing tip_id.")?
        .to_string();
    let arr = payload["utxos"]
        .as_array()
        .ok_or("Remote UTXO list missing.")?;

    let mut items = Vec::with_capacity(arr.len());
    let mut immature_total: u128 = 0;
    let mut reserved_total: u128 = 0;
    let spend_height = tip_height.saturating_add(1);

    for item in arr {
        let txid_hex = item["txid"]
            .as_str()
            .ok_or("Remote UTXO missing required field 'txid'.")?;
        let txid = Hash384::from_hex(txid_hex).map_err(|e| format!("Invalid UTXO txid: {e}"))?;
        let vout_u64 = parse_strict_u64(&item["vout"], "vout")?;
        let vout = u32::try_from(vout_u64)
            .map_err(|_| "Remote UTXO field 'vout' exceeds u32.".to_string())?;
        let amt = parse_strict_u64(&item["amount_atomic"], "amount_atomic")?;
        if amt == 0 {
            return Err("Remote UTXO contains zero amount_atomic.".into());
        }
        let created_height = parse_strict_u64(&item["created_height"], "created_height")?;
        let is_coinbase = item["is_coinbase"]
            .as_bool()
            .ok_or("Remote UTXO missing or invalid boolean field 'is_coinbase'.")?;

        let is_mature =
            !is_coinbase || spend_height.saturating_sub(created_height) >= COINBASE_MATURITY;
        if reserved.contains(&(txid, vout)) {
            reserved_total = reserved_total.saturating_add(u128::from(amt));
            continue;
        }
        if !is_mature {
            immature_total = immature_total.saturating_add(u128::from(amt));
        }
        items.push((
            OutPoint {
                txid,
                output_index: vout,
            },
            UtxoRecord {
                amount: amt,
                owner,
                created_height,
                is_coinbase,
            },
        ));
    }

    Ok(ParsedRemoteUtxos {
        items,
        owner,
        tip_height,
        tip_id,
        source_node_id: payload["source_node_id"]
            .as_str()
            .unwrap_or("remote")
            .to_string(),
        state_version: payload["state_version"].clone(),
        fee_num: payload["min_fee_per_byte_num"].as_u64().unwrap_or(0),
        fee_den: payload["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1),
        immature_total,
        reserved_total,
    })
}

fn parse_intent(intent_str: &str) -> Result<PlanIntent, String> {
    match intent_str.trim().to_ascii_lowercase().as_str() {
        "send" => Ok(PlanIntent::Send),
        "multi_send" | "multisend" => Ok(PlanIntent::MultiSend),
        "burn" => Ok(PlanIntent::Burn),
        other => Err(format!("Unsupported transfer intent '{other}'.")),
    }
}

pub fn validate_address_owner(address: &str) -> Result<String, String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Address is required.".into());
    }
    let net = AddressNetwork::active();
    let owner = decode_owner_address(net, trimmed).map_err(|e| e.to_string())?;
    let canonical = encode_owner_address(net, &owner).map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "address": canonical,
        "owner_hex": owner.to_hex(),
    })
    .to_string())
}

pub fn prepare_remote_plan_v2(
    dir: &str,
    account_id: &str,
    remote_utxos_json: &str,
    intent_str: &str,
    recipients_json: &str,
    burn_amount_str: &str,
    reserved_outpoints_json: &str,
) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let intent = parse_intent(intent_str)?;
    let bundle = parse_remote_utxo_bundle(&account, remote_utxos_json, reserved_outpoints_json)?;
    let manifest = ChainManifest::active_network();

    let (recipients, burn_amount) = match intent {
        PlanIntent::Burn => {
            let amt = parse_upow_atomic(burn_amount_str.trim()).map_err(|e| e.to_string())?;
            (Vec::new(), amt)
        }
        PlanIntent::Send | PlanIntent::MultiSend => {
            let raw_list: Vec<Value> = serde_json::from_str(recipients_json)
                .map_err(|e| format!("Invalid recipients JSON: {e}"))?;
            let mut out = Vec::with_capacity(raw_list.len());
            for row in raw_list {
                let addr = row["address"]
                    .as_str()
                    .ok_or("Recipient row missing 'address'.")?
                    .trim()
                    .to_string();
                let amt_s = row["amount"]
                    .as_str()
                    .ok_or("Recipient row missing 'amount'.")?;
                let amt = parse_upow_atomic(amt_s.trim()).map_err(|e| e.to_string())?;
                out.push((addr, amt));
            }
            (out, 0u64)
        }
    };

    let plan = prepare_plan_v2(
        AddressNetwork::active(),
        manifest.chain_id,
        bundle.tip_height,
        &bundle.items,
        bundle.owner,
        intent,
        &recipients,
        burn_amount,
        None,
        bundle.fee_num,
        bundle.fee_den,
    )
    .map_err(|err| match err {
        TransferError::InsufficientFunds { required, .. } => {
            let mut msg = format!(
                "Insufficient available balance: need {} UPOW (incl. fee).",
                format_upow_atomic(required)
            );
            if bundle.immature_total > 0 {
                msg.push_str(&format!(
                    " {} UPOW is immature coinbase.",
                    format_upow_atomic(bundle.immature_total.min(u128::from(u64::MAX)) as u64)
                ));
            }
            if bundle.reserved_total > 0 {
                msg.push_str(&format!(
                    " {} UPOW is locked by pending outgoing transfers.",
                    format_upow_atomic(bundle.reserved_total.min(u128::from(u64::MAX)) as u64)
                ));
            }
            msg
        }
        other => other.to_string(),
    })?;

    let eff_outs = plan.effective_recipients().map_err(|e| e.to_string())?;
    let total_recipients: u64 = eff_outs.iter().try_fold(0u64, |acc, o| {
        acc.checked_add(o.amount).ok_or("Total recipients overflow.")
    })?;
    let total_debited = total_recipients
        .checked_add(plan.fee)
        .and_then(|v| v.checked_add(plan.burn))
        .ok_or("Total debit overflow.")?;
    let outs_json: Vec<Value> = eff_outs
        .iter()
        .map(|o| {
            json!({
                "address": o.address,
                "amount": format_upow_atomic(o.amount),
                "amount_atomic": o.amount.to_string(),
            })
        })
        .collect();
    let display_recipient = match intent {
        PlanIntent::Burn => "Protocol Burn".to_string(),
        PlanIntent::MultiSend if eff_outs.len() > 1 => {
            format!("{} recipients", eff_outs.len())
        }
        _ => eff_outs
            .first()
            .map(|o| o.address.clone())
            .unwrap_or_default(),
    };
    let intent_label = match intent {
        PlanIntent::Send => "send",
        PlanIntent::MultiSend => "multi_send",
        PlanIntent::Burn => "burn",
    };

    Ok(json!({
        "ok": true,
        "account_id": account_id,
        "intent": intent_label,
        "source_node_id": bundle.source_node_id,
        "source_kind": "trusted_remote_gateway",
        "tip_id": bundle.tip_id,
        "tip_height": bundle.tip_height,
        "state_version": bundle.state_version,
        "plan": plan,
        "outputs": outs_json,
        "amount": format_upow_atomic(total_recipients),
        "amount_atomic": total_recipients.to_string(),
        "fee": format_upow_atomic(plan.fee),
        "fee_atomic": plan.fee.to_string(),
        "burn": format_upow_atomic(plan.burn),
        "burn_atomic": plan.burn.to_string(),
        "total_debited": format_upow_atomic(total_debited),
        "total_debited_atomic": total_debited.to_string(),
        "change": format_upow_atomic(plan.change_amount),
        "recipient": display_recipient,
        "input_count": plan.inputs.len(),
    })
    .to_string())
}

pub fn compute_remote_max(
    dir: &str,
    account_id: &str,
    remote_utxos_json: &str,
    intent_str: &str,
    _recipient_count: usize,
    reserved_outpoints_json: &str,
) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let intent = parse_intent(intent_str)?;
    let bundle = parse_remote_utxo_bundle(&account, remote_utxos_json, reserved_outpoints_json)?;
    let est = compute_max_plan(
        bundle.tip_height,
        &bundle.items,
        bundle.owner,
        intent,
        None,
        bundle.fee_num,
        bundle.fee_den,
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "max_amount": format_upow_atomic(est.max_amount_atomic),
        "max_amount_atomic": est.max_amount_atomic.to_string(),
        "fee": format_upow_atomic(est.fee_atomic),
        "fee_atomic": est.fee_atomic.to_string(),
        "selected_input_count": est.selected_input_count,
        "spendable_total_atomic": est.spendable_total_atomic.to_string(),
        "capped_by_tx_limit": est.capped_by_tx_limit,
    })
    .to_string())
}

/// Signs a verified transfer preview strictly on-device without requiring any local chain DB.
pub fn sign_prepared(
    dir: &str,
    account_id: &str,
    preview: &str,
    passphrase: &str,
) -> Result<String, String> {
    if preview.len() > 256 * 1024 {
        return Err("Transfer draft too large.".into());
    }
    let home = Path::new(dir);
    let account = account(home, account_id)?;
    let prepared: Value = serde_json::from_str(preview).map_err(|e| e.to_string())?;
    let plan: UnsignedTransferPlan =
        serde_json::from_value(prepared["plan"].clone()).map_err(|e| e.to_string())?;
    if prepared["account_id"].as_str() != Some(account_id)
        || plan.change_owner_hex != account.owner_hex
        || plan
            .inputs
            .iter()
            .any(|input| input.owner_hex != account.owner_hex)
    {
        return Err("Transfer draft belongs to another account.".into());
    }
    let name = Path::new(&account.keystore_file);
    if name.file_name() != Some(name.as_os_str()) {
        return Err("Invalid wallet filename.".into());
    }
    let keystore = WalletKeystore::load_encrypted(&home.join(name), passphrase.as_bytes())
        .map_err(|e| e.to_string())?;
    if keystore.owner.to_hex() != account.owner_hex {
        return Err("Wallet key does not match selected account.".into());
    }
    let packet = sign_transfer_plan(keystore.keypair(), &plan).map_err(|e| e.to_string())?;
    Ok(json!({
        "ok": true,
        "txid": packet.txid_hex,
        "witness_id": packet.witness_id_hex,
        "raw_tx_hex": packet.raw_tx_hex,
        "fee_atomic": packet.fee.to_string(),
        "burn_atomic": packet.burn.to_string(),
        "tip_id": prepared["tip_id"],
        "tip_height": prepared["tip_height"],
        "source_node_id": prepared["source_node_id"],
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_wallet_account;

    #[test]
    fn rejects_malformed_utxo_fields_and_respects_reserved_outpoints() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let acct: Value = serde_json::from_str(&create_wallet_account(dir, "A", "pass12345").unwrap()).unwrap();
        let id = acct["created"]["id"].as_str().unwrap();
        let addr = acct["created"]["address"].as_str().unwrap();
        let owner_hex = acct["created"]["owner_hex"].as_str().unwrap();
        let manifest = ChainManifest::active_network();
        let txid = "11".repeat(48);

        // Missing is_coinbase must fail strictly (no silent default false)
        let bad = json!({
            "chain_id": manifest.chain_id.to_hex(),
            "genesis_id": manifest.genesis_id.to_hex(),
            "owner_hex": owner_hex,
            "tip_id": manifest.genesis_id.to_hex(),
            "tip_height": 200,
            "utxos": [{ "txid": txid, "vout": 0, "amount_atomic": "100000000", "created_height": 1 }],
        });
        assert!(prepare_remote(dir, id, &bad.to_string(), addr, "0.5").is_err());

        // Valid UTXO excluded by K14 reserved_outpoints_json reports locked balance clearly
        let good = json!({
            "chain_id": manifest.chain_id.to_hex(),
            "genesis_id": manifest.genesis_id.to_hex(),
            "owner_hex": owner_hex,
            "tip_id": manifest.genesis_id.to_hex(),
            "tip_height": 200,
            "utxos": [{ "txid": txid, "vout": 0, "amount_atomic": "100000000", "created_height": 1, "is_coinbase": true }],
        });
        let ok = prepare_remote_with_reserved(dir, id, &good.to_string(), addr, "0.5", "[]").unwrap();
        let ok_v: Value = serde_json::from_str(&ok).unwrap();
        assert_eq!(ok_v["ok"], true);
        let res_err = prepare_remote_with_reserved(
            dir,
            id,
            &good.to_string(),
            addr,
            "0.5",
            &json!([format!("{txid}:0")]).to_string(),
        )
        .unwrap_err();
        assert!(res_err.contains("locked by pending outgoing"));
    }

    #[test]
    fn v2_plan_supports_send_multisend_burn_max_and_address_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let acct: Value =
            serde_json::from_str(&create_wallet_account(dir, "A", "pass12345").unwrap()).unwrap();
        let acct2: Value =
            serde_json::from_str(&create_wallet_account(dir, "B", "pass12345").unwrap()).unwrap();
        let id = acct["created"]["id"].as_str().unwrap();
        let addr1 = acct["created"]["address"].as_str().unwrap();
        let addr2 = acct2["created"]["address"].as_str().unwrap();
        let owner_hex = acct["created"]["owner_hex"].as_str().unwrap();
        let manifest = ChainManifest::active_network();
        let txid = "22".repeat(48);
        let bundle = json!({
            "chain_id": manifest.chain_id.to_hex(),
            "genesis_id": manifest.genesis_id.to_hex(),
            "owner_hex": owner_hex,
            "tip_id": manifest.genesis_id.to_hex(),
            "tip_height": 300,
            "utxos": [{ "txid": txid, "vout": 0, "amount_atomic": "500000000", "created_height": 1, "is_coinbase": true }],
        })
        .to_string();

        // Address validation
        let v_ok: Value = serde_json::from_str(&validate_address_owner(addr2).unwrap()).unwrap();
        assert_eq!(v_ok["ok"], true);
        assert_eq!(v_ok["address"].as_str().unwrap(), addr2);
        assert!(validate_address_owner("utn1invalid").is_err());

        // Multi-send
        let recips = json!([
            { "address": addr1, "amount": "1.0" },
            { "address": addr2, "amount": "1.5" },
        ])
        .to_string();
        let ms: Value = serde_json::from_str(
            &prepare_remote_plan_v2(dir, id, &bundle, "multi_send", &recips, "0", "[]").unwrap(),
        )
        .unwrap();
        assert_eq!(ms["ok"], true);
        assert_eq!(ms["intent"], "multi_send");
        assert_eq!(ms["outputs"].as_array().unwrap().len(), 2);
        assert_eq!(ms["amount_atomic"], "250000000");

        // Burn
        let bn: Value = serde_json::from_str(
            &prepare_remote_plan_v2(dir, id, &bundle, "burn", "[]", "0.25", "[]").unwrap(),
        )
        .unwrap();
        assert_eq!(bn["ok"], true);
        assert_eq!(bn["intent"], "burn");
        assert_eq!(bn["burn_atomic"], "25000000");
        assert_eq!(bn["recipient"], "Protocol Burn");

        // Max estimate
        let mx: Value =
            serde_json::from_str(&compute_remote_max(dir, id, &bundle, "send", 1, "[]").unwrap())
                .unwrap();
        assert_eq!(mx["ok"], true);
        assert!(mx["max_amount_atomic"].as_str().unwrap().parse::<u64>().unwrap() > 499_000_000);
    }
}
