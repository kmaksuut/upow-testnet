#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapter;
mod launcher;
mod secure_store;
mod updater_policy;
mod wallet_manager;

use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock};

struct AppState {
    conn: Arc<RwLock<Option<adapter::ConnectionConfig>>>,
    last_plan: Arc<RwLock<Option<upow_wallet::UnsignedTransferPlan>>>,
    data_dir: Arc<RwLock<Option<PathBuf>>>,
    submit_guard: Arc<Mutex<wallet_manager::SubmitIdempotencyGuard>>,
    restart_guard: Arc<Mutex<launcher::RestartGuard>>,
}

async fn resolve_state_data_dir(state: &tauri::State<'_, AppState>) -> Result<PathBuf, String> {
    if let Some(d) = state.data_dir.read().await.clone() {
        return Ok(d);
    }
    let d = launcher::resolve_data_dir()?;
    *state.data_dir.write().await = Some(d.clone());
    Ok(d)
}

#[tauri::command]
async fn bootstrap_local_stack(
    state: tauri::State<'_, AppState>,
) -> Result<launcher::BootstrapResultDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    // Gracefully stop the previous managed node before launching the replacement.
    let _ = launcher::stop_managed_node(&data_dir);
    let (conn, dto) = launcher::bootstrap_local_stack(&data_dir).await?;
    *state.conn.write().await = conn;
    Ok(dto)
}

#[tauri::command]
async fn set_desktop_role(
    state: tauri::State<'_, AppState>,
    app_mode: String,
    miner_enabled_pref: Option<bool>,
    serve_peers: Option<bool>,
    sidebar_collapsed: Option<bool>,
    confirm_prune: Option<bool>,
) -> Result<launcher::DesktopProfileConfig, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    launcher::set_desktop_role(
        &data_dir,
        &app_mode,
        miner_enabled_pref,
        serve_peers,
        sidebar_collapsed,
        confirm_prune.unwrap_or(false),
    )
}

#[tauri::command]
async fn stop_managed_node(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let msg = launcher::stop_managed_node(&data_dir)?;
    *state.conn.write().await = None;
    Ok(msg)
}

#[tauri::command]
async fn export_portable_wallet_backup(
    state: tauri::State<'_, AppState>,
    account_id: String,
    current_passphrase: Option<String>,
    backup_passphrase: String,
) -> Result<wallet_manager::PortableRecoveryExportDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::export_portable_wallet_backup(
        &data_dir,
        &account_id,
        current_passphrase,
        &backup_passphrase,
    )
}

#[tauri::command]
async fn import_portable_wallet_recovery(
    state: tauri::State<'_, AppState>,
    code_or_json: String,
    recovery_passphrase: String,
    label: String,
    local_passphrase: Option<String>,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::import_portable_wallet_recovery(
        &data_dir,
        &code_or_json,
        &recovery_passphrase,
        &label,
        local_passphrase,
    )
}

#[tauri::command]
async fn fetch_chain_blocks(
    state: tauri::State<'_, AppState>,
    from_height: Option<u64>,
    limit: Option<usize>,
) -> Result<adapter::RecentBlocksPageDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_chain_blocks(&cfg, from_height, limit.unwrap_or(20)).await
}

#[tauri::command]
async fn fetch_chain_block_detail(
    state: tauri::State<'_, AppState>,
    block_id: String,
) -> Result<adapter::BlockDetailDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_chain_block_detail(&cfg, &block_id).await
}

#[tauri::command]
async fn fetch_mempool_txs(
    state: tauri::State<'_, AppState>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<adapter::MempoolTxsPageDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_mempool_txs(&cfg, offset.unwrap_or(0), limit.unwrap_or(25)).await
}

#[tauri::command]
async fn trigger_node_prune(
    state: tauri::State<'_, AppState>,
    keep_blocks: u64,
) -> Result<serde_json::Value, String> {
    let cfg = current_cfg(&state).await?;
    adapter::trigger_node_prune(&cfg, keep_blocks).await
}

#[tauri::command]
async fn restart_managed_node(
    state: tauri::State<'_, AppState>,
) -> Result<launcher::BootstrapResultDto, String> {
    let allowed = state
        .restart_guard
        .lock()
        .await
        .try_consume_restart(std::time::Instant::now());
    if !allowed {
        return Err(
            "Restart limit reached (3 attempts in 5 minutes)".into(),
        );
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    // Gracefully stop the previous managed node before launching the replacement.
    let _ = launcher::stop_managed_node(&data_dir);
    let (conn, dto) = launcher::bootstrap_local_stack(&data_dir).await?;
    *state.conn.write().await = conn;
    Ok(dto)
}

#[tauri::command]
async fn get_connection_profile(
    state: tauri::State<'_, AppState>,
) -> Result<launcher::DesktopProfileConfig, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    launcher::load_or_create_profile(&data_dir)
}

#[tauri::command]
async fn import_connection_profile(
    state: tauri::State<'_, AppState>,
    raw_json: String,
    expected_sha3: Option<String>,
) -> Result<launcher::DesktopProfileConfig, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    launcher::import_pilot_profile(&data_dir, &raw_json, expected_sha3.as_deref())
}

#[tauri::command]
async fn list_wallet_accounts(
    state: tauri::State<'_, AppState>,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::list_wallet_accounts(&data_dir)
}

#[tauri::command]
async fn create_wallet_account(
    state: tauri::State<'_, AppState>,
    label: String,
    passphrase: Option<String>,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::create_wallet_account(&data_dir, &label, passphrase)
}

#[tauri::command]
async fn set_active_wallet_account(
    state: tauri::State<'_, AppState>,
    account_id: String,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::set_active_wallet_account(&data_dir, &account_id)
}

#[tauri::command]
async fn rename_wallet_account(
    state: tauri::State<'_, AppState>,
    account_id: String,
    new_label: String,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::rename_wallet_account(&data_dir, &account_id, &new_label)
}

#[tauri::command]
async fn backup_wallet_account(
    state: tauri::State<'_, AppState>,
    account_id: String,
    out_path: String,
) -> Result<String, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::backup_wallet_account(&data_dir, &account_id, &out_path)
}

#[tauri::command]
async fn import_wallet_account(
    state: tauri::State<'_, AppState>,
    src_path: String,
    passphrase: String,
    label: String,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::import_wallet_account(&data_dir, &src_path, &passphrase, &label)
}

#[tauri::command]
async fn init_or_load_local_wallet(
    state: tauri::State<'_, AppState>,
) -> Result<wallet_manager::LocalWalletInfoDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::init_or_load_local_wallet(&data_dir)
}

#[tauri::command]
async fn create_wallet_with_passphrase(
    state: tauri::State<'_, AppState>,
    passphrase: String,
) -> Result<wallet_manager::LocalWalletInfoDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::create_wallet_with_passphrase(&data_dir, &passphrase)
}

#[tauri::command]
async fn import_wallet_keystore(
    state: tauri::State<'_, AppState>,
    src_path: String,
    passphrase: String,
) -> Result<wallet_manager::LocalWalletInfoDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::import_wallet_keystore(&data_dir, &src_path, &passphrase)
}

#[tauri::command]
async fn backup_local_wallet(
    state: tauri::State<'_, AppState>,
    out_path: String,
) -> Result<String, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::backup_local_wallet(&data_dir, &out_path)
}

#[tauri::command]
async fn estimate_transfer_fee(
    state: tauri::State<'_, AppState>,
    has_change: bool,
) -> Result<wallet_manager::FeeEstimateDto, String> {
    let cfg = current_cfg(&state).await?;
    wallet_manager::estimate_transfer_fee(&cfg, has_change).await
}

#[tauri::command]
async fn sign_and_submit_bound_plan(
    state: tauri::State<'_, AppState>,
    expected_plan_json: String,
    passphrase: Option<String>,
    account_id: Option<String>,
) -> Result<adapter::SignedSubmitResultDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let plan: upow_wallet::UnsignedTransferPlan = serde_json::from_str(&expected_plan_json)
        .map_err(|_| "could not parse transfer plan JSON".to_string())?;
    let acct = account_id.unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let digest = wallet_manager::SubmitIdempotencyGuard::account_plan_digest_hex(&acct, &plan)?;
    {
        let mut guard = state.submit_guard.lock().await;
        match guard.try_begin(&digest) {
            Ok(()) => {}
            Err(Some(cached)) => return Ok(cached),
            Err(None) => {
                return Err("transfer already in progress. Wait for the result".into());
            }
        }
    }
    let res = wallet_manager::sign_and_submit_bound_plan_for_account(
        &data_dir,
        &cfg,
        &acct,
        &plan,
        passphrase,
    )
    .await;
    {
        let mut guard = state.submit_guard.lock().await;
        match &res {
            Ok(dto) => guard.finish(&digest, dto.clone()),
            Err(_) => guard.abort(&digest),
        }
    }
    res
}

#[tauri::command]
async fn list_tracked_transfers(
    state: tauri::State<'_, AppState>,
    account_id: Option<String>,
) -> Result<Vec<wallet_manager::TrackedTxRecord>, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    if let Some(cfg) = state.conn.read().await.clone() {
        let _ = wallet_manager::reconcile_tracked_transfers(&data_dir, &cfg).await;
    }
    Ok(match account_id.as_deref() {
        Some(a) if !a.trim().is_empty() => {
            wallet_manager::list_tracked_transfers_for_account(&data_dir, a.trim())
        }
        _ => wallet_manager::load_tracked_txs(&data_dir),
    })
}

#[tauri::command]
async fn check_tx_lifecycle(
    state: tauri::State<'_, AppState>,
    txid: String,
) -> Result<wallet_manager::TxLifecycleDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    wallet_manager::check_tx_lifecycle(&data_dir, &cfg, &txid).await
}

#[tauri::command]
async fn configure_connection(
    state: tauri::State<'_, AppState>,
    api_addr: String,
    bearer_token_file: Option<String>,
    miner_ctrl_endpoint: Option<String>,
    miner_ctrl_token_file: Option<String>,
) -> Result<(), String> {
    let cfg = adapter::load_connection_config(
        &api_addr,
        bearer_token_file,
        miner_ctrl_endpoint,
        miner_ctrl_token_file,
    )?;
    *state.conn.write().await = Some(cfg);
    Ok(())
}

async fn current_cfg(state: &tauri::State<'_, AppState>) -> Result<adapter::ConnectionConfig, String> {
    state
        .conn
        .read()
        .await
        .clone()
        .ok_or_else(|| "disconnected: configure loopback endpoint first".to_string())
}

#[tauri::command]
async fn add_node_peer(state: tauri::State<'_, AppState>, address: String) -> Result<(), String> {
    adapter::add_peer(&current_cfg(&state).await?, &address).await
}

#[tauri::command]
async fn fetch_node_status(state: tauri::State<'_, AppState>) -> Result<adapter::NodeStatusDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_node_status(&cfg).await
}

#[tauri::command]
async fn fetch_storage_status(
    state: tauri::State<'_, AppState>,
) -> Result<adapter::StorageStatusDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_storage_status(&cfg).await
}

#[tauri::command]
async fn fetch_header(
    state: tauri::State<'_, AppState>,
    height_or_id: String,
) -> Result<adapter::HeaderDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_header(&cfg, &height_or_id).await
}

#[tauri::command]
async fn fetch_block_meta(
    state: tauri::State<'_, AppState>,
    block_id: String,
) -> Result<adapter::BlockMetaDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_block_meta(&cfg, &block_id).await
}

#[tauri::command]
async fn fetch_miner_status(
    state: tauri::State<'_, AppState>,
) -> Result<adapter::MinerTelemetryDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_miner_status(&cfg).await
}

#[tauri::command]
async fn control_miner(
    state: tauri::State<'_, AppState>,
    action: String,
    payout_address: Option<String>,
    mode: Option<String>,
    cpu_duty_pct: Option<u8>,
    threads: Option<u16>,
) -> Result<adapter::MinerTelemetryDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::control_miner(&cfg, &action, payout_address, mode, cpu_duty_pct, threads).await
}

#[tauri::command]
async fn fetch_wallet_balance(
    state: tauri::State<'_, AppState>,
    address: String,
) -> Result<adapter::WalletBalanceDto, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_wallet_balance(&cfg, &address).await
}

#[tauri::command]
async fn fetch_wallet_activity(
    state: tauri::State<'_, AppState>,
    address: String,
    direction: String,
    offset: u32,
) -> Result<serde_json::Value, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_wallet_activity(&cfg, &address, &direction, offset).await
}

#[tauri::command]
async fn prepare_unsigned_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    recipient_address: String,
    amount: String,
    fee: String,
    burn: String,
    out_plan_path: Option<String>,
) -> Result<adapter::TransferPreviewDto, String> {
    let cfg = current_cfg(&state).await?;
    let preview = adapter::prepare_unsigned_plan(
        &cfg,
        &sender_address,
        &recipient_address,
        &amount,
        &fee,
        &burn,
        out_plan_path,
    )
    .await?;
    let parsed: upow_wallet::UnsignedTransferPlan =
        serde_json::from_str(&preview.plan_json).map_err(|e| e.to_string())?;
    *state.last_plan.write().await = Some(parsed);
    Ok(preview)
}

#[tauri::command]
async fn verify_and_submit_signed_tx(
    state: tauri::State<'_, AppState>,
    signed_file_path: String,
    expected_plan_json: Option<String>,
) -> Result<adapter::SignedSubmitResultDto, String> {
    let cfg = current_cfg(&state).await?;
    let plan: upow_wallet::UnsignedTransferPlan = match expected_plan_json
        .filter(|s| !s.trim().is_empty())
    {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|_| "could not parse transfer plan JSON".to_string())?,
        None => state
            .last_plan
            .read()
            .await
            .clone()
            .ok_or_else(|| "prepare an unsigned plan before submission".to_string())?,
    };
    let digest = wallet_manager::SubmitIdempotencyGuard::plan_digest_hex(&plan)?;
    {
        let mut guard = state.submit_guard.lock().await;
        match guard.try_begin(&digest) {
            Ok(()) => {}
            Err(Some(cached)) => return Ok(cached),
            Err(None) => {
                return Err("transfer already in progress. Wait for the result".into());
            }
        }
    }
    let res = adapter::verify_and_submit_signed_tx(&cfg, &signed_file_path, &plan).await;
    if let Ok(ref dto) = res {
        if let Ok(data_dir) = resolve_state_data_dir(&state).await {
            let _ = wallet_manager::record_submitted_transfer(&data_dir, &plan, dto);
        }
    }
    {
        let mut guard = state.submit_guard.lock().await;
        match &res {
            Ok(dto) => guard.finish(&digest, dto.clone()),
            Err(_) => guard.abort(&digest),
        }
    }
    res
}

#[tauri::command]
async fn fetch_network_hashrate(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let cfg = state
        .conn
        .read()
        .await
        .clone()
        .ok_or_else(|| "not connected to a node".to_string())?;
    let (code, body) = adapter::http_loopback_raw(
        cfg.api_addr,
        "GET",
        "/v1/network/hashrate",
        None,
        None,
        b"",
        std::time::Duration::from_secs(5),
    )
    .await?;
    if code != 200 {
        return Err(format!("hashrate HTTP {code}"));
    }
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

#[tauri::command]
fn create_multisig_descriptor(threshold: u8, members: Vec<String>) -> Result<upow_wallet::MultisigDescriptor, String> {
    let chain_id = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES);
    upow_wallet::MultisigDescriptor::create(upow_wallet::AddressNetwork::active(), chain_id, threshold, &members)
}

#[tauri::command]
fn create_timelock_descriptor(mode: String, lock_blocks: u64, recipient: String) -> Result<upow_wallet::TimelockDescriptor, String> {
    let chain_id = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES);
    if mode == "relative_blocks" {
        upow_wallet::TimelockDescriptor::create_relative(upow_wallet::AddressNetwork::active(), chain_id, lock_blocks, &recipient)
    } else {
        upow_wallet::TimelockDescriptor::create_absolute(upow_wallet::AddressNetwork::active(), chain_id, lock_blocks, &recipient)
    }
}

#[tauri::command]
fn check_timelock_eligibility(
    descriptor: upow_wallet::TimelockDescriptor,
    created_height: u64,
    current_tip_height: u64,
    current_tip_unix: u64,
) -> Result<upow_wallet::TimelockEligibility, String> {
    descriptor.eligibility(created_height, current_tip_height, current_tip_unix)
}

#[tauri::command]
async fn list_contacts(state: tauri::State<'_, AppState>) -> Result<Vec<upow_wallet::ContactEntry>, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let book = upow_wallet::AddressBook::load_or_empty(&data_dir.join("contacts.json")).map_err(|e| e.to_string())?;
    Ok(book.contacts)
}

#[tauri::command]
async fn save_contact(
    state: tauri::State<'_, AppState>,
    id: Option<String>,
    label: String,
    address: String,
    note: Option<String>,
) -> Result<upow_wallet::ContactEntry, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let path = data_dir.join("contacts.json");
    let mut book = upow_wallet::AddressBook::load_or_empty(&path).map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let entry = book.upsert(upow_wallet::AddressNetwork::active(), id, &label, &address, note, now).map_err(|e| e.to_string())?;
    book.save_atomic(&path).map_err(|e| e.to_string())?;
    Ok(entry)
}

#[tauri::command]
async fn delete_contact(state: tauri::State<'_, AppState>, id: String) -> Result<bool, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let path = data_dir.join("contacts.json");
    let mut book = upow_wallet::AddressBook::load_or_empty(&path).map_err(|e| e.to_string())?;
    let removed = book.remove(&id);
    book.save_atomic(&path).map_err(|e| e.to_string())?;
    Ok(removed)
}

#[tauri::command]
async fn list_tx_journal(state: tauri::State<'_, AppState>) -> Result<Vec<upow_wallet::JournalEntry>, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let j = upow_wallet::TxJournal::load_or_empty(&data_dir.join("tx_journal.json")).map_err(|e| e.to_string())?;
    Ok(j.entries)
}

#[tauri::command]
async fn abandon_draft_tx(state: tauri::State<'_, AppState>, approval_key: String) -> Result<(), String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let path = data_dir.join("tx_journal.json");
    let mut j = upow_wallet::TxJournal::load_or_empty(&path).map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    j.abandon_draft(&approval_key, now).map_err(|e| e.to_string())?;
    j.save_atomic(&path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn compute_max_transfer(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    intent: String,
) -> Result<upow_wallet::MaxTransferEstimate, String> {
    let cfg = current_cfg(&state).await?;
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let (_tip_id, tip_h, _sv, utxos) = adapter::fetch_all_owner_utxos(cfg.api_addr, sender).await?;
    let plan_intent = if intent == "burn" { upow_wallet::PlanIntent::Burn } else { upow_wallet::PlanIntent::Send };
    upow_wallet::compute_max_plan(tip_h, &utxos, sender, plan_intent, None, 1, upow_primitives::FEE_QUANTUM_BYTES as u64).map_err(|e| e.to_string())
}

#[tauri::command]
async fn prepare_multi_send_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    recipients: Vec<(String, String)>,
    locale: Option<String>,
) -> Result<upow_wallet::UnsignedTransferPlan, String> {
    let cfg = current_cfg(&state).await?;
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let loc = if locale.as_deref() == Some("tr") { upow_wallet::AmountLocale::Tr } else { upow_wallet::AmountLocale::En };
    let mut parsed = Vec::with_capacity(recipients.len());
    for (addr, amt_s) in recipients {
        let amt = upow_wallet::parse_upow_atomic_locale(&amt_s, loc).map_err(|e| e.to_string())?;
        parsed.push((addr, amt));
    }
    let (_tip_id, tip_h, _sv, utxos) = adapter::fetch_all_owner_utxos(cfg.api_addr, sender).await?;
    let plan = upow_wallet::prepare_plan_v2(
        upow_wallet::AddressNetwork::active(),
        upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
        tip_h,
        &utxos,
        sender,
        upow_wallet::PlanIntent::MultiSend,
        &parsed,
        0,
        None,
        1,
        upow_primitives::FEE_QUANTUM_BYTES as u64,
    ).map_err(|e| e.to_string())?;
    *state.last_plan.write().await = Some(plan.clone());
    Ok(plan)
}

#[tauri::command]
async fn prepare_burn_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    burn_amount: String,
    locale: Option<String>,
) -> Result<upow_wallet::UnsignedTransferPlan, String> {
    let cfg = current_cfg(&state).await?;
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let loc = if locale.as_deref() == Some("tr") { upow_wallet::AmountLocale::Tr } else { upow_wallet::AmountLocale::En };
    let burn_u = upow_wallet::parse_upow_atomic_locale(&burn_amount, loc).map_err(|e| e.to_string())?;
    let (_tip_id, tip_h, _sv, utxos) = adapter::fetch_all_owner_utxos(cfg.api_addr, sender).await?;
    let plan = upow_wallet::prepare_plan_v2(
        upow_wallet::AddressNetwork::active(),
        upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
        tip_h,
        &utxos,
        sender,
        upow_wallet::PlanIntent::Burn,
        &[],
        burn_u,
        None,
        1,
        upow_primitives::FEE_QUANTUM_BYTES as u64,
    ).map_err(|e| e.to_string())?;
    *state.last_plan.write().await = Some(plan.clone());
    Ok(plan)
}

#[tauri::command]
async fn simulate_transfer_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    plan_json: String,
) -> Result<upow_wallet::SimulationReport, String> {
    let cfg = current_cfg(&state).await?;
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let plan: upow_wallet::UnsignedTransferPlan = serde_json::from_str(&plan_json).map_err(|e| e.to_string())?;
    let (_tip_id, _tip_h, _sv, utxos) = adapter::fetch_all_owner_utxos(cfg.api_addr, sender).await?;
    Ok(upow_wallet::simulate_plan(&plan, &utxos, 1, upow_primitives::FEE_QUANTUM_BYTES as u64))
}

#[tauri::command]
fn export_history_csv_cmd(rows: Vec<upow_wallet::HistoryCsvRow>, include_notes: bool) -> String {
    upow_wallet::export_history_csv(&rows, include_notes)
}

#[tauri::command]
fn verify_updater_manifest_policy(
    candidate: updater_policy::UpdateManifestCandidate,
    active_channel: updater_policy::UpdateChannel,
    active_operations_busy: bool,
) -> updater_policy::UpdateCheckOutcome {
    updater_policy::evaluate_update_candidate(
        env!("CARGO_PKG_VERSION"),
        active_channel,
        "UPOW-TESTNET-2",
        "windows-x86_64",
        &candidate,
        active_operations_busy,
    )
}

fn main() {
    tauri::Builder::default()
        .manage(AppState {
            conn: Arc::new(RwLock::new(None)),
            last_plan: Arc::new(RwLock::new(None)),
            data_dir: Arc::new(RwLock::new(None)),
            submit_guard: Arc::new(Mutex::new(wallet_manager::SubmitIdempotencyGuard::default())),
            restart_guard: Arc::new(Mutex::new(launcher::RestartGuard::default())),
        })
        .invoke_handler(tauri::generate_handler![
            fetch_network_hashrate,
            create_multisig_descriptor,
            create_timelock_descriptor,
            check_timelock_eligibility,
            list_contacts,
            save_contact,
            delete_contact,
            list_tx_journal,
            abandon_draft_tx,
            compute_max_transfer,
            prepare_multi_send_plan,
            prepare_burn_plan,
            simulate_transfer_plan,
            export_history_csv_cmd,
            verify_updater_manifest_policy,
            bootstrap_local_stack,
            restart_managed_node,
            set_desktop_role,
            stop_managed_node,
            export_portable_wallet_backup,
            import_portable_wallet_recovery,
            fetch_chain_blocks,
            fetch_chain_block_detail,
            fetch_mempool_txs,
            trigger_node_prune,
            get_connection_profile,
            add_node_peer,
            import_connection_profile,
            list_wallet_accounts,
            create_wallet_account,
            set_active_wallet_account,
            rename_wallet_account,
            backup_wallet_account,
            import_wallet_account,
            init_or_load_local_wallet,
            create_wallet_with_passphrase,
            import_wallet_keystore,
            backup_local_wallet,
            estimate_transfer_fee,
            sign_and_submit_bound_plan,
            list_tracked_transfers,
            check_tx_lifecycle,
            configure_connection,
            fetch_node_status,
            fetch_storage_status,
            fetch_header,
            fetch_block_meta,
            fetch_miner_status,
            control_miner,
            fetch_wallet_balance,
            fetch_wallet_activity,
            prepare_unsigned_plan,
            verify_and_submit_signed_tx
        ])
        .run(tauri::generate_context!())
        .expect("error while running U-PoW desktop client");
}
