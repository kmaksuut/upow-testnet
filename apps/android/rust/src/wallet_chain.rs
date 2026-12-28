use std::path::Path;
#[cfg(test)]
use std::time::Duration;

use serde_json::{json, Value};
#[cfg(test)]
use tokio::runtime::Handle;
use upow_consensus::{ChainManifest, UtxoRecord};
#[cfg(test)]
use upow_crypto::{owner_commitment, tx_id};
#[cfg(test)]
use upow_node::{HeaderLookup, NodeHandle, NodeStatusView};
#[cfg(test)]
use upow_primitives::{Block, TxBody};
use upow_primitives::{Hash384, OutPoint};
#[cfg(test)]
use upow_wallet::compute_balance;
use upow_wallet::{
    format_upow_atomic, parse_upow_atomic, prepare_transfer_plan,
    sign_transfer_plan, AddressNetwork, UnsignedTransferPlan, WalletKeystore,
};

#[cfg(test)]
use crate::controller;
use crate::{ load_wallet_registry, AndroidWalletAccountMeta};

#[cfg(test)]
const HISTORY_BLOCKS: u64 = 128;
const DEFAULT_FEE_ATOMIC: u64 = 100_000;
#[cfg(test)]
const MAX_WALLET_ROWS: usize = 16_384;
#[cfg(test)]
const MAX_SEND_TIP_LAG: u64 = 4;
#[cfg(test)]
const UTXO_SNAPSHOT_RETRIES: usize = 3;

#[cfg(test)]
fn active_node() -> Result<(Handle, NodeHandle), String> {
    let guard = controller().lock().map_err(|e| e.to_string())?;
    let stack = guard.as_ref().ok_or("Node is not running.")?;
    Ok((stack.rt.handle().clone(), stack.node.handle.clone()))
}

fn account(dir: &Path, account_id: &str) -> Result<AndroidWalletAccountMeta, String> {
    load_wallet_registry(dir)?
        .accounts
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or_else(|| "Account not found.".into())
}

#[cfg(test)]
async fn wallet_utxos(
    node: &NodeHandle,
    owner: Hash384,
    status: &NodeStatusView,
) -> Result<Vec<(OutPoint, UtxoRecord)>, String> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = node
            .list_owner_utxos(owner, 256, cursor)
            .await
            .map_err(|e| e.to_string())?;
        if page.tip_id != status.active_tip.id || page.state_version != status.state_version {
            return Err("Chain view changed. Refresh the balance.".into());
        }
        for item in page.items {
            items.push((
                OutPoint {
                    txid: Hash384::from_hex(&item.txid).map_err(|e| e.to_string())?,
                    output_index: item.vout,
                },
                UtxoRecord {
                    amount: item
                        .amount_atomic
                        .parse::<u64>()
                        .map_err(|e| e.to_string())?,
                    owner,
                    created_height: item.created_height,
                    is_coinbase: item.is_coinbase,
                },
            ));
        }
        if items.len() > MAX_WALLET_ROWS {
            return Err("Local wallet UTXO read limit exceeded.".into());
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(items);
        }
    }
}

#[cfg(test)]
async fn wallet_utxos_consistent(
    node: &NodeHandle,
    owner: Hash384,
) -> Result<(NodeStatusView, Vec<(OutPoint, UtxoRecord)>), String> {
    let mut last_err = String::from("Chain view changed. Refresh the balance.");
    for _ in 0..UTXO_SNAPSHOT_RETRIES {
        let status = node.status().await.map_err(|e| e.to_string())?;
        match wallet_utxos(node, owner, &status).await {
            Ok(items) => return Ok((status, items)),
            Err(e) if e.contains("Chain view changed") => {
                last_err = e;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err)
}

#[cfg(test)]
async fn retained_history(
    node: &NodeHandle,
    status: &NodeStatusView,
    owner: Hash384,
) -> Result<(u64, Vec<Value>), String> {
    let tip = status.active_tip.height;
    let from = status
        .pruned_below_height
        .saturating_add(1)
        .max(tip.saturating_sub(HISTORY_BLOCKS - 1));
    let mut history = Vec::new();
    let mut id = Hash384::from_hex(&status.active_tip.id).map_err(|e| e.to_string())?;
    for height in (from..=tip).rev() {
        let header = node
            .get_header(HeaderLookup::BlockId(id))
            .await
            .map_err(|e| e.to_string())?
            .filter(|header| header.height == height)
            .ok_or("Could not read a verified header for wallet history.")?;
        let block_id = id;
        id = Hash384::from_hex(&header.parent_id).map_err(|e| e.to_string())?;
        let raw = match node.get_block_raw(block_id).await {
            Ok(raw) => raw,
            Err(upow_node::NodeError::Pruned) => continue,
            Err(e) => return Err(e.to_string()),
        };
        let block = Block::decode(&raw).map_err(|e| e.to_string())?;
        for tx in block.transactions {
            let (received, outgoing, fee, burn, kind) = match &tx.body {
                TxBody::Coinbase(body) => (
                    body.outputs
                        .iter()
                        .filter(|o| o.owner == owner)
                        .map(|o| o.amount)
                        .sum::<u64>(),
                    None,
                    0,
                    0,
                    "reward",
                ),
                TxBody::Normal(body) => {
                    let received = body
                        .outputs
                        .iter()
                        .filter(|o| o.owner == owner)
                        .map(|o| o.amount)
                        .sum::<u64>();
                    let authorized = tx
                        .witness
                        .groups
                        .iter()
                        .any(|g| owner_commitment(&g.public_key) == owner);
                    let outgoing = authorized.then(|| {
                        body.outputs
                            .iter()
                            .filter(|o| o.owner != owner)
                            .map(|o| o.amount)
                            .sum::<u64>()
                    });
                    (
                        received,
                        outgoing,
                        body.fee,
                        body.burn,
                        if authorized { "outgoing" } else { "incoming" },
                    )
                }
            };
            if received == 0 && outgoing.is_none() {
                continue;
            }
            let body = tx.body.encode().map_err(|e| e.to_string())?;
            history.push(json!({
                "txid": tx_id(&body).to_hex(), "height": height, "block_id": block_id.to_hex(),
                "confirmations": tip - height + 1,
                "kind": kind, "received": format_upow_atomic(received),
                "outgoing": outgoing.map(format_upow_atomic),
                "fee": format_upow_atomic(fee), "burn": format_upow_atomic(burn),
            }));
            if history.len() == 100 {
                return Ok((height, history));
            }
        }
    }
    Ok((from, history))
}

#[cfg(test)]
fn send_candidate_in_range(status: &NodeStatusView) -> bool {
    status.ready
        && !status.poisoned
        && status.peer_count > 0
        && match status.candidate_header_tip.as_ref() {
            None => true,
            Some(tip) => {
                tip.id == status.active_tip.id
                    || (tip.height > status.active_tip.height
                        && tip.height - status.active_tip.height <= MAX_SEND_TIP_LAG)
            }
        }
}

#[cfg(test)]
async fn ready_to_send(node: &NodeHandle, status: &NodeStatusView) -> bool {
    if !send_candidate_in_range(status) {
        return false;
    }
    let Some(candidate) = status.candidate_header_tip.as_ref() else { return true };
    let mut id = candidate.id.clone();
    for height in (status.active_tip.height.saturating_add(1)..=candidate.height).rev() {
        let Ok(hash) = Hash384::from_hex(&id) else { return false };
        match node.get_header(HeaderLookup::BlockId(hash)).await {
            Ok(Some(header)) if header.height == height => id = header.parent_id,
            _ => return false,
        }
    }
    id == status.active_tip.id
}

#[cfg(test)]
pub fn snapshot(dir: &str, account_id: &str, pending: &str) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let owner = Hash384::from_hex(&account.owner_hex).map_err(|e| e.to_string())?;
    let (rt, node) = active_node()?;
    rt.block_on(async {
        let (status, items) = wallet_utxos_consistent(&node, owner).await?;
        let tip_id = Hash384::from_hex(&status.active_tip.id).map_err(|e| e.to_string())?;
        let balance = compute_balance(tip_id, status.active_tip.height, &items);
        let (history_from, history) = retained_history(&node, &status, owner).await?;
        let mut pending_status = Vec::new();
        let pending_ids: Vec<String> = serde_json::from_str(pending).map_err(|e| e.to_string())?;
        for id in pending_ids.into_iter().take(8) {
            let txid = Hash384::from_hex(&id).map_err(|e| e.to_string())?;
            if let Ok(Ok(found)) = tokio::time::timeout(
                Duration::from_secs(2),
                node.get_tx_status(txid, None, None, Some(history_from)),
            )
            .await
            {
                pending_status.push(found);
            }
        }
        let end = node.status().await.map_err(|e| e.to_string())?;
        if end.active_tip.id != status.active_tip.id
            && !node.get_header(HeaderLookup::Height(status.active_tip.height)).await
                .map_err(|e| e.to_string())?
                .is_some_and(|header| header.block_id == status.active_tip.id)
        {
            return Err("Active branch changed. Syncing wallet again.".into());
        }
        let measured_ms = crate::unix_now_ms();
        Ok(json!({
            "ok": true, "account_id": account_id, "height": balance.tip_height,
            "total": format_upow_atomic(balance.total_confirmed_atomic),
            "spendable": format_upow_atomic(balance.mature_spendable_atomic),
            "immature": format_upow_atomic(balance.immature_coinbase_atomic),
            "can_send": ready_to_send(&node, &end).await, "tip_id": status.active_tip.id,
            "sync_stage": status.sync_stage, "peer_count": status.peer_count,
            "configured_peer_count": status.configured_peer_count,
            "pruned_below_height": status.pruned_below_height,
            "measured_at_unix_ms": measured_ms,
            "history_from": history_from, "history": history,
            "pending": pending_status,
        })
        .to_string())
    })
}

#[cfg(test)]
pub fn prepare(
    dir: &str,
    account_id: &str,
    recipient: &str,
    amount: &str,
) -> Result<String, String> {
    let account = account(Path::new(dir), account_id)?;
    let owner = Hash384::from_hex(&account.owner_hex).map_err(|e| e.to_string())?;
    let amount = parse_upow_atomic(amount.trim()).map_err(|e| e.to_string())?;
    let (rt, node) = active_node()?;
    rt.block_on(async {
        let (status, items) = wallet_utxos_consistent(&node, owner).await?;
        if !ready_to_send(&node, &status).await {
            return Err("Waiting for sync or a peer connection.".into());
        }
        let plan = prepare_transfer_plan(
            AddressNetwork::Devnet,
            ChainManifest::devnet_08_a().chain_id,
            status.active_tip.height,
            &items,
            owner,
            recipient.trim(),
            amount,
            DEFAULT_FEE_ATOMIC,
            0,
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({
            "ok": true, "account_id": account_id, "tip_id": status.active_tip.id,
            "tip_height": status.active_tip.height, "plan": plan,
            "amount": format_upow_atomic(plan.send_amount), "fee": format_upow_atomic(plan.fee),
            "change": format_upow_atomic(plan.change_amount), "recipient": plan.recipient_address,
        })
        .to_string())
    })
}

#[cfg(test)]
pub fn send(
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
    let (rt, node) = active_node()?;
    rt.block_on(async {
        let status = node.status().await.map_err(|e| e.to_string())?;
        let base_height = prepared["tip_height"]
            .as_u64()
            .ok_or("Missing draft block height.")?;
        let base = node
            .get_header(HeaderLookup::Height(base_height))
            .await
            .map_err(|e| e.to_string())?;
        if !ready_to_send(&node, &status).await
            || !base
                .is_some_and(|header| prepared["tip_id"].as_str() == Some(header.block_id.as_str()))
        {
            return Err("Chain tip changed. Prepare the transfer again.".into());
        }
        let raw = hex::decode(packet.raw_tx_hex).map_err(|e| e.to_string())?;
        match tokio::time::timeout(Duration::from_secs(8), node.submit_raw_tx(raw, None)).await {
            Ok(Ok(admitted)) => {
                Ok(json!({"ok": true, "status": "pending", "txid": admitted.txid}).to_string())
            }
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => {
                Ok(json!({"ok": true, "status": "unknown", "txid": packet.txid_hex}).to_string())
            }
        }
    })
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
    let manifest = ChainManifest::devnet_08_a();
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
        AddressNetwork::Devnet,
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

#[cfg(test)]
mod tests {
    use super::*;
    use upow_node::TipSummaryJson;

    fn tip(height: u64, id: &str) -> TipSummaryJson {
        TipSummaryJson {
            id: id.into(),
            height,
            timestamp: 0,
            work_hex: "0".into(),
        }
    }

    fn base_status(active_h: u64, cand: Option<TipSummaryJson>, peers: usize, ready: bool) -> NodeStatusView {
        NodeStatusView {
            network: "UPOW-DEVNET-0.8-A".into(),
            chain_id: "0".into(),
            genesis_id: "0".into(),
            protocol_version: 1,
            node_version: "0.8.0".into(),
            resource_profile: "low-mem-1gib".into(),
            active_tip: tip(active_h, "tip_a"),
            candidate_header_tip: cand,
            validation_origin: "genesis_replay".into(),
            ready,
            archive_enabled: false,
            pruned_below_height: 0,
            owner_index_enabled: true,
            peer_count: peers,
            configured_peer_count: peers,
            orphan_count: 0,
            deferred_future_count: 0,
            spool_used_bytes: 0,
            spool_max_bytes: 0,
            state_version: active_h,
            storage_revision: 0,
            poisoned: false,
            last_error: None,
            last_prune_error: None,
            prune_error_count: 0,
            boot_id: "test".into(),
            sync_stage: "synced".into(),
        }
    }

    #[test]
    fn ready_to_send_allows_small_live_lag_and_blocks_real_lag_or_offline() {
        assert!(send_candidate_in_range(&base_status(100, Some(tip(100, "tip_a")), 1, true)));
        assert!(send_candidate_in_range(&base_status(100, None, 1, true)));
        assert!(send_candidate_in_range(&base_status(100, Some(tip(101, "tip_b")), 1, true)));
        assert!(send_candidate_in_range(&base_status(100, Some(tip(104, "tip_c")), 1, true)));
        assert!(!send_candidate_in_range(&base_status(100, Some(tip(100, "other_branch")), 1, true)));
        assert!(!send_candidate_in_range(&base_status(100, Some(tip(105, "tip_d")), 1, true)));
        assert!(!send_candidate_in_range(&base_status(100, Some(tip(100, "tip_a")), 0, true)));
        assert!(!send_candidate_in_range(&base_status(100, Some(tip(100, "tip_a")), 1, false)));
    }
}
