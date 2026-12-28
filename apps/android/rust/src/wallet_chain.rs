use std::path::Path;


use serde_json::{json, Value};

use upow_consensus::{ChainManifest, UtxoRecord};



use upow_primitives::{Hash384, OutPoint};

use upow_wallet::{
    format_upow_atomic, parse_upow_atomic, prepare_transfer_plan,
    sign_transfer_plan, AddressNetwork, UnsignedTransferPlan, WalletKeystore,
};


use crate::{ load_wallet_registry, AndroidWalletAccountMeta};


const DEFAULT_FEE_ATOMIC: u64 = 100_000;






fn account(dir: &Path, account_id: &str) -> Result<AndroidWalletAccountMeta, String> {
    load_wallet_registry(dir)?
        .accounts
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or_else(|| "Account not found.".into())
}

















pub fn prepare_remote(
    dir: &str,
    account_id: &str,
    remote_utxos_json: &str,
    recipient: &str,
    amount: &str,
) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let owner = Hash384::from_hex(&account.owner_hex).map_err(|e| e.to_string())?;
    let amount = parse_upow_atomic(amount.trim()).map_err(|e| e.to_string())?;
    let payload: Value =
        serde_json::from_str(remote_utxos_json).map_err(|e| format!("Invalid remote UTXO JSON: {e}"))?;
    let manifest = ChainManifest::active_network();
    if payload["chain_id"].as_str().map(|s| s.to_ascii_lowercase())
        != Some(manifest.chain_id.to_hex())
        || payload["genesis_id"].as_str().map(|s| s.to_ascii_lowercase())
            != Some(manifest.genesis_id.to_hex())
    {
        return Err("Remote network or genesis mismatch.".into());
    }
    if payload["owner_hex"].as_str().map(|s| s.to_ascii_lowercase())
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
    let mut items = Vec::new();
    let arr = payload["utxos"]
        .as_array()
        .ok_or("Remote UTXO list missing.")?;
    for item in arr {
        items.push((
            OutPoint {
                txid: Hash384::from_hex(item["txid"].as_str().unwrap_or(""))
                    .map_err(|e| e.to_string())?,
                output_index: item["vout"].as_u64().unwrap_or(0) as u32,
            },
            UtxoRecord {
                amount: item["amount_atomic"]
                    .as_str()
                    .unwrap_or("0")
                    .parse::<u64>()
                    .map_err(|e| e.to_string())?,
                owner,
                created_height: item["created_height"].as_u64().unwrap_or(0),
                is_coinbase: item["is_coinbase"].as_bool().unwrap_or(false),
            },
        ));
    }
    let fee_num = payload["min_fee_per_byte_num"].as_u64().unwrap_or(0);
    let fee_den = payload["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1);
    let fee = if fee_num > 0 {
        ((3967u128 * u128::from(fee_num) + u128::from(fee_den) - 1) / u128::from(fee_den))
            .max(u128::from(DEFAULT_FEE_ATOMIC)) as u64
    } else {
        DEFAULT_FEE_ATOMIC
    };
    let plan = prepare_transfer_plan(
        AddressNetwork::active(),
        manifest.chain_id,
        tip_height,
        &items,
        owner,
        recipient.trim(),
        amount,
        fee,
        0,
    )
    .map_err(|e| e.to_string())?;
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
        "fee": format_upow_atomic(plan.fee),
        "burn": format_upow_atomic(plan.burn),
        "change": format_upow_atomic(plan.change_amount),
        "recipient": plan.recipient_address,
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
        || plan.burn != 0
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
        "tip_id": prepared["tip_id"],
        "tip_height": prepared["tip_height"],
        "source_node_id": prepared["source_node_id"],
    })
    .to_string())
}
