#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapter;
#[path = "../../../pool_session.rs"]
mod pool_session;
static MINER_SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
mod draft_store;
mod history_store;
mod launcher;
mod secure_store;
mod updater_policy;
mod wallet_manager;

use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;
use tokio::sync::{Mutex, RwLock};

struct AppState {
    conn: Arc<RwLock<Option<adapter::ConnectionConfig>>>,
    last_plan: Arc<RwLock<Option<upow_wallet::UnsignedTransferPlan>>>,
    draft_store: Arc<Mutex<draft_store::DraftStore>>,
    session_lock: Arc<Mutex<draft_store::SessionLockState>>,
    verified_update: Arc<Mutex<Option<updater_policy::VerifiedUpdateSession>>>,
    update_session_seq: Arc<std::sync::atomic::AtomicU64>,
    data_dir: Arc<RwLock<Option<PathBuf>>>,
    submit_guard: Arc<Mutex<wallet_manager::SubmitIdempotencyGuard>>,
    restart_guard: Arc<Mutex<launcher::RestartGuard>>,
    bootstrap_guard: Arc<Mutex<()>>,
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
    let _serial = state.bootstrap_guard.lock().await;
    let data_dir = resolve_state_data_dir(&state).await?;
    // Re-attach cleanly if a compatible managed node is already running; never spawn duplicates.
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before exporting a backup.".into());
    }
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before importing a wallet.".into());
    }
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
async fn fetch_explorer_tx_status(
    state: tauri::State<'_, AppState>,
    txid: String,
) -> Result<serde_json::Value, String> {
    let cfg = current_cfg(&state).await?;
    adapter::fetch_tx_status_detail(&cfg, &txid).await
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before creating an account.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::create_wallet_account(&data_dir, &label, passphrase)
}

#[tauri::command]
async fn set_active_wallet_account(
    state: tauri::State<'_, AppState>,
    account_id: String,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    state.draft_store.lock().await.clear_all();
    *state.last_plan.write().await = None;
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before backing up an account.".into());
    }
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before signing.".into());
    }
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
async fn prepare_draft_plan(
    state: tauri::State<'_, AppState>,
    account_id: Option<String>,
    sender_address: String,
    intent: String,
    recipient_address: Option<String>,
    amount: Option<String>,
    recipients: Option<Vec<(String, String)>>,
    burn_amount: Option<String>,
    fee_tier: Option<String>,
    locale: Option<String>,
) -> Result<draft_store::DraftSummaryDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before preparing a draft.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let sender = upow_wallet::decode_owner_address(
        upow_wallet::AddressNetwork::active(),
        sender_address.trim(),
    )
    .map_err(|e| e.to_string())?;
    let loc = if locale.as_deref() == Some("tr") {
        upow_wallet::AmountLocale::Tr
    } else {
        upow_wallet::AmountLocale::En
    };
    let (tip_id, tip_h, sv, raw_utxos) =
        adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender).await?;
    let cid_hex = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex();
    let utxos = wallet_manager::filter_unreserved_utxos(&data_dir, &cid_hex, &acct_id, raw_utxos)?;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;

    let plan_intent = match intent.trim() {
        "multi_send" | "multi" => upow_wallet::PlanIntent::MultiSend,
        "burn" => upow_wallet::PlanIntent::Burn,
        _ => upow_wallet::PlanIntent::Send,
    };

    let mut plan = match plan_intent {
        upow_wallet::PlanIntent::Send => {
            let to = recipient_address.unwrap_or_default();
            let amt_s = amount.unwrap_or_default();
            let amt = upow_wallet::parse_upow_atomic_locale(&amt_s, loc).map_err(|e| e.to_string())?;
            upow_wallet::prepare_plan_v2(
                upow_wallet::AddressNetwork::active(),
                upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
                tip_h,
                &utxos,
                sender,
                upow_wallet::PlanIntent::Send,
                &[(to.trim().to_string(), amt)],
                0,
                None,
                policy_num,
                policy_den,
            )
            .map_err(|e| e.to_string())?
        }
        upow_wallet::PlanIntent::MultiSend => {
            let raw_rows = recipients.unwrap_or_default();
            let checked_rows = draft_store::validate_multisend_rows(&raw_rows)?;
            let mut parsed = Vec::with_capacity(checked_rows.len());
            for (idx, (addr, amt_s)) in checked_rows.into_iter().enumerate() {
                let amt = upow_wallet::parse_upow_atomic_locale(&amt_s, loc)
                    .map_err(|e| format!("Row {} amount error: {e}", idx + 1))?;
                parsed.push((addr, amt));
            }
            upow_wallet::prepare_plan_v2(
                upow_wallet::AddressNetwork::active(),
                upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
                tip_h,
                &utxos,
                sender,
                upow_wallet::PlanIntent::MultiSend,
                &parsed,
                0,
                None,
                policy_num,
                policy_den,
            )
            .map_err(|e| e.to_string())?
        }
        upow_wallet::PlanIntent::Burn => {
            let burn_s = burn_amount.unwrap_or_default();
            let burn_u =
                upow_wallet::parse_upow_atomic_locale(&burn_s, loc).map_err(|e| e.to_string())?;
            upow_wallet::prepare_plan_v2(
                upow_wallet::AddressNetwork::active(),
                upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
                tip_h,
                &utxos,
                sender,
                upow_wallet::PlanIntent::Burn,
                &[],
                burn_u,
                None,
                policy_num,
                policy_den,
            )
            .map_err(|e| e.to_string())?
        }
    };

    // O02: iterative exact framed-size fee tier quoting when user chose normal/priority.
    if let Some(tier) = fee_tier.as_deref() {
        if matches!(tier, "normal" | "priority") && plan_intent == upow_wallet::PlanIntent::Send {
            let tiers = adapter::fetch_mempool_fee_tiers(cfg.api_addr, plan.estimated_frame_bytes).await;
            let desired = if tier == "priority" {
                tiers.priority_uni
            } else {
                tiers.normal_uni
            };
            if desired > plan.fee {
                let extra = desired - plan.fee;
                if plan.change_amount >= extra {
                    plan.fee = desired;
                    plan.change_amount -= extra;
                    let out_cnt = plan.effective_recipients().map(|r| r.len()).unwrap_or(0)
                        + usize::from(plan.change_amount > 0);
                    plan.estimated_frame_bytes =
                        upow_wallet::framed_v1_tx_len(plan.inputs.len(), out_cnt);
                    plan.fee_source = format!("mempool_tier_{tier}");
                } else {
                    return Err("Insufficient change for the selected fee. Reduce the amount or select a lower fee tier.".into());
                }
            }
        }
    }

    let sim = wallet_manager::revalidate_plan_live(&data_dir, &cfg, &acct_id, &plan, None).await?;
    let stored = state.draft_store.lock().await.insert_draft(
        acct_id,
        plan,
        tip_id.to_hex(),
        tip_h,
        sv,
    );
    Ok(draft_store::build_draft_summary(&stored, sim))
}

#[tauri::command]
async fn simulate_draft_plan(
    state: tauri::State<'_, AppState>,
    draft_id: String,
    account_id: Option<String>,
) -> Result<draft_store::SimulationReportDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let stored = state.draft_store.lock().await.get_draft(&draft_id, &acct_id)?;
    let sim = wallet_manager::revalidate_plan_live(&data_dir, &cfg, &acct_id, &stored.plan, None).await?;
    Ok(draft_store::SimulationReportDto::from(sim))
}

#[tauri::command]
async fn sign_and_submit_draft(
    state: tauri::State<'_, AppState>,
    draft_id: String,
    passphrase: Option<String>,
    account_id: Option<String>,
) -> Result<adapter::SignedSubmitResultDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before signing.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let stored = state.draft_store.lock().await.get_draft(&draft_id, &acct_id)?;
    let digest = wallet_manager::SubmitIdempotencyGuard::account_plan_digest_hex(&acct_id, &stored.plan)?;
    {
        let mut guard = state.submit_guard.lock().await;
        match guard.try_begin(&digest) {
            Ok(()) => {}
            Err(Some(cached)) => return Ok(cached),
            Err(None) => return Err("transfer already in progress. Wait for the result".into()),
        }
    }
    let res = wallet_manager::sign_and_submit_bound_plan_for_account(
        &data_dir,
        &cfg,
        &acct_id,
        &stored.plan,
        passphrase,
    )
    .await;
    {
        let mut guard = state.submit_guard.lock().await;
        match &res {
            Ok(dto) => {
                guard.finish(&digest, dto.clone());
                state.draft_store.lock().await.remove_draft(&draft_id);
            }
            Err(_) => guard.abort(&digest),
        }
    }
    res
}

#[tauri::command]
async fn discard_draft(state: tauri::State<'_, AppState>, draft_id: Option<String>) -> Result<(), String> {
    let mut store = state.draft_store.lock().await;
    match draft_id.filter(|s| !s.trim().is_empty()) {
        Some(id) => store.remove_draft(&id),
        None => store.clear_all(),
    }
    Ok(())
}

#[tauri::command]
async fn preview_rbf_speed_up(
    state: tauri::State<'_, AppState>,
    account_id: Option<String>,
    txid: String,
    bump_pct: Option<u64>,
) -> Result<draft_store::RbfPreviewDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before preparing RBF speed-up.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let (new_plan, old_fee, new_fee, old_bytes, new_bytes, old_chg, new_chg, pct, added_utxo) =
        wallet_manager::build_rbf_speed_up_plan(&data_dir, &cfg, &acct_id, txid.trim(), bump_pct)
            .await?;
    let stored = state.draft_store.lock().await.insert_rbf_draft(draft_store::StoredRbfDraft {
        rbf_draft_id: String::new(),
        account_id: acct_id.clone(),
        original_txid: txid.trim().to_string(),
        new_plan: new_plan.clone(),
        old_fee_atomic: old_fee,
        new_fee_atomic: new_fee,
        old_bytes,
        new_bytes,
        old_change_atomic: old_chg,
        new_change_atomic: new_chg,
        bump_pct: pct,
        created_at_unix: 0,
    });
    Ok(draft_store::RbfPreviewDto {
        rbf_draft_id: stored.rbf_draft_id,
        account_id: acct_id,
        original_txid: txid.trim().to_string(),
        old_fee_atomic: old_fee.to_string(),
        new_fee_atomic: new_fee.to_string(),
        fee_delta_atomic: new_fee.saturating_sub(old_fee).to_string(),
        old_change_atomic: old_chg.to_string(),
        new_change_atomic: new_chg.to_string(),
        old_bytes,
        new_bytes,
        input_count: new_plan.inputs.len(),
        bump_pct: pct,
        added_spare_utxo: added_utxo,
    })
}

#[tauri::command]
async fn commit_rbf_speed_up(
    state: tauri::State<'_, AppState>,
    rbf_draft_id: String,
    account_id: Option<String>,
    passphrase: Option<String>,
) -> Result<adapter::SignedSubmitResultDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before signing RBF speed-up.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let stored = state.draft_store.lock().await.get_rbf_draft(&rbf_draft_id, &acct_id)?;
    let digest = wallet_manager::SubmitIdempotencyGuard::account_plan_digest_hex(&acct_id, &stored.new_plan)?;
    {
        let mut guard = state.submit_guard.lock().await;
        match guard.try_begin(&digest) {
            Ok(()) => {}
            Err(Some(cached)) => return Ok(cached),
            Err(None) => return Err("RBF replacement already in progress. Wait for the result".into()),
        }
    }
    let res = wallet_manager::commit_rbf_replacement_plan(
        &data_dir,
        &cfg,
        &acct_id,
        &stored.original_txid,
        &stored.new_plan,
        passphrase,
    )
    .await;
    {
        let mut guard = state.submit_guard.lock().await;
        match &res {
            Ok(dto) => {
                guard.finish(&digest, dto.clone());
                state.draft_store.lock().await.remove_rbf_draft(&rbf_draft_id);
            }
            Err(_) => guard.abort(&digest),
        }
    }
    res
}

#[tauri::command]
async fn get_session_lock_status(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let locked = state.session_lock.lock().await.locked;
    let cap = wallet_manager::get_account_signing_capability(&data_dir, None).ok();
    let requires_passphrase = cap.map(|c| c.requires_passphrase).unwrap_or(false);
    Ok(serde_json::json!({
        "locked": locked,
        "requires_passphrase_to_unlock": requires_passphrase,
    }))
}

#[tauri::command]
async fn lock_session(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    state.session_lock.lock().await.locked = true;
    state.draft_store.lock().await.clear_all();
    *state.last_plan.write().await = None;
    Ok(true)
}

#[tauri::command]
async fn unlock_session(
    state: tauri::State<'_, AppState>,
    passphrase: Option<String>,
) -> Result<bool, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    if let Ok(cap) = wallet_manager::get_account_signing_capability(&data_dir, None) {
        if cap.exists && cap.requires_passphrase {
            let pass = passphrase
                .filter(|p| !p.is_empty())
                .ok_or_else(|| "Enter your wallet password to unlock the session.".to_string())?;
            let reg = wallet_manager::list_wallet_accounts(&data_dir)?;
            let acct = reg
                .accounts
                .iter()
                .find(|a| a.id == reg.active_account_id)
                .ok_or_else(|| "Active wallet account not found.".to_string())?;
            let ks_path = wallet_manager::wallets_dir(&data_dir).join(
                if acct.is_legacy_default {
                    "default.wallet.json".to_string()
                } else {
                    format!("acct_{}.wallet.json", acct.id)
                },
            );
            upow_wallet::WalletKeystore::load_encrypted(&ks_path, pass.as_bytes())
                .map_err(|_| "Incorrect wallet password.".to_string())?;
        }
    }
    state.session_lock.lock().await.locked = false;
    Ok(true)
}

#[tauri::command]
async fn fetch_mempool_fee_tiers(
    state: tauri::State<'_, AppState>,
    framed_bytes: Option<usize>,
) -> Result<adapter::FeeTierEstimateDto, String> {
    let cfg = current_cfg(&state).await?;
    Ok(adapter::fetch_mempool_fee_tiers(cfg.api_addr, framed_bytes.unwrap_or(4096)).await)
}

#[tauri::command]
async fn speed_up_pending_transfer(
    state: tauri::State<'_, AppState>,
    account_id: Option<String>,
    txid: String,
    passphrase: Option<String>,
    bump_pct: Option<u64>,
) -> Result<adapter::SignedSubmitResultDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before speeding up a transaction.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = match account_id.filter(|s| !s.trim().is_empty()) {
        Some(id) => id,
        None => wallet_manager::list_wallet_accounts(&data_dir)?.active_account_id,
    };
    wallet_manager::speed_up_pending_transfer(
        &data_dir,
        &cfg,
        &acct_id,
        txid.trim(),
        passphrase,
        bump_pct,
    )
    .await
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
async fn pool_control(
    state: tauri::State<'_, AppState>,
    action: String,
    server: Option<String>,
    pin: Option<String>,
    profile: Option<String>,
    review: Option<String>,
    payout: Option<String>,
    threads: Option<usize>,
    duty: Option<u8>,
) -> Result<serde_json::Value, String> {
    let _switch = MINER_SWITCH.lock().await;
    match action.as_str() {
        "status" => Ok(pool_session::status(false)),
        "stop" => Ok(pool_session::status(true)),
        "approve" => pool_session::approve(review.as_deref().unwrap_or("")),
        "start" => {
            let cfg = current_cfg(&state).await?;
            let solo = adapter::fetch_miner_status(&cfg).await?;
            if !matches!(solo.state.to_ascii_lowercase().as_str(), "idle" | "stopped" | "ready") {
                return Err("Stop solo mining before joining a pool".into());
            }
            pool_session::start(server.as_deref().unwrap_or(""), pin.as_deref().unwrap_or(""),
                payout.as_deref().unwrap_or(""), threads.unwrap_or(1), duty.unwrap_or(25), profile.as_deref().unwrap_or("standard"))
        }
        _ => Err("Unknown pool action".into()),
    }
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
    let _switch = MINER_SWITCH.lock().await;
    if matches!(action.as_str(), "start" | "resume") && pool_session::active() {
        return Err("Stop pool mining before starting solo mining".into());
    }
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
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before submitting a transaction.".into());
    }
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let j = upow_wallet::TxJournal::load_strict(&data_dir.join("tx_journal.json"), now)
        .map_err(|e| format!("transaction journal error (corrupt file preserved): {e}"))?;
    Ok(j.entries)
}

#[tauri::command]
async fn abandon_draft_tx(state: tauri::State<'_, AppState>, approval_key: String) -> Result<(), String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let path = data_dir.join("tx_journal.json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut j = upow_wallet::TxJournal::load_strict(&path, now)
        .map_err(|e| format!("transaction journal error (corrupt file preserved): {e}"))?;
    j.abandon_draft(&approval_key, now).map_err(|e| e.to_string())?;
    j.save_atomic(&path).map_err(|e| e.to_string())
}

#[tauri::command]
async fn retry_journal_tx(
    state: tauri::State<'_, AppState>,
    approval_key: String,
) -> Result<adapter::SignedSubmitResultDto, String> {
    if state.session_lock.lock().await.locked {
        return Err("Session is locked. Unlock your wallet before retrying a transaction.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    wallet_manager::retry_journal_tx(&data_dir, &cfg, approval_key.trim()).await
}

#[tauri::command]
async fn compute_max_transfer(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    intent: String,
) -> Result<upow_wallet::MaxTransferEstimate, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = wallet_manager::active_account_id(&data_dir);
    let cid_hex = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex();
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let (_tip_id, tip_h, _sv, raw_utxos) = adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender).await?;
    let utxos = wallet_manager::filter_unreserved_utxos(&data_dir, &cid_hex, &acct_id, raw_utxos)?;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;
    let plan_intent = if intent == "burn" { upow_wallet::PlanIntent::Burn } else { upow_wallet::PlanIntent::Send };
    upow_wallet::compute_max_plan(tip_h, &utxos, sender, plan_intent, None, policy_num, policy_den).map_err(|e| e.to_string())
}

#[tauri::command]
async fn prepare_multi_send_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    recipients: Vec<(String, String)>,
    locale: Option<String>,
) -> Result<upow_wallet::UnsignedTransferPlan, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = wallet_manager::active_account_id(&data_dir);
    let cid_hex = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex();
    let checked = draft_store::validate_multisend_rows(&recipients)?;
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let loc = if locale.as_deref() == Some("tr") { upow_wallet::AmountLocale::Tr } else { upow_wallet::AmountLocale::En };
    let mut parsed = Vec::with_capacity(checked.len());
    for (idx, (addr, amt_s)) in checked.into_iter().enumerate() {
        let amt = upow_wallet::parse_upow_atomic_locale(&amt_s, loc)
            .map_err(|e| format!("Row {} amount error: {e}", idx + 1))?;
        parsed.push((addr, amt));
    }
    let (_tip_id, tip_h, _sv, raw_utxos) = adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender).await?;
    let utxos = wallet_manager::filter_unreserved_utxos(&data_dir, &cid_hex, &acct_id, raw_utxos)?;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;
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
        policy_num,
        policy_den,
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
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let acct_id = wallet_manager::active_account_id(&data_dir);
    let cid_hex = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex();
    let sender = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim()).map_err(|e| e.to_string())?;
    let loc = if locale.as_deref() == Some("tr") { upow_wallet::AmountLocale::Tr } else { upow_wallet::AmountLocale::En };
    let burn_u = upow_wallet::parse_upow_atomic_locale(&burn_amount, loc).map_err(|e| e.to_string())?;
    let (_tip_id, tip_h, _sv, raw_utxos) = adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender).await?;
    let utxos = wallet_manager::filter_unreserved_utxos(&data_dir, &cid_hex, &acct_id, raw_utxos)?;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;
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
        policy_num,
        policy_den,
    ).map_err(|e| e.to_string())?;
    *state.last_plan.write().await = Some(plan.clone());
    Ok(plan)
}

#[tauri::command]
async fn simulate_transfer_plan(
    state: tauri::State<'_, AppState>,
    sender_address: String,
    plan_json: String,
) -> Result<draft_store::SimulationReportDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let cfg = current_cfg(&state).await?;
    let _ = upow_wallet::decode_owner_address(upow_wallet::AddressNetwork::active(), sender_address.trim())
        .map_err(|e| e.to_string())?;
    let acct_id = wallet_manager::active_account_id(&data_dir);
    let plan: upow_wallet::UnsignedTransferPlan = serde_json::from_str(&plan_json).map_err(|e| e.to_string())?;
    let sim = wallet_manager::revalidate_plan_live(&data_dir, &cfg, &acct_id, &plan, None).await?;
    Ok(draft_store::SimulationReportDto::from(sim))
}

#[tauri::command]
fn export_history_csv_cmd(rows: Vec<upow_wallet::HistoryCsvRow>, include_notes: bool) -> String {
    upow_wallet::export_history_csv(&rows, include_notes)
}

#[tauri::command]
async fn get_account_signing_capability(
    state: tauri::State<'_, AppState>,
    account_id: Option<String>,
) -> Result<wallet_manager::AccountSigningCapabilityDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::get_account_signing_capability(&data_dir, account_id.as_deref())
}

#[tauri::command]
async fn reorder_wallet_accounts(
    state: tauri::State<'_, AppState>,
    ordered_ids: Vec<String>,
) -> Result<wallet_manager::WalletAccountsViewDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    wallet_manager::reorder_wallet_accounts(&data_dir, &ordered_ids)
}

#[tauri::command]
async fn read_cached_balance_history(
    state: tauri::State<'_, AppState>,
    address: String,
    account_id: Option<String>,
    range: Option<String>,
    filter: Option<String>,
    page_offset: Option<u64>,
    page_limit: Option<u64>,
) -> Result<history_store::BalanceHistoryDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let wallet_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let rng = range.unwrap_or_else(|| "1M".into());
    let (known_confirmed_txids, _) = history_store::load_cached_confirmed_index(
        &data_dir,
        "default",
        "upow-testnet-2",
        &wallet_id,
        &address,
    )
    .unwrap_or_default();
    let mut pending_total: u128 = 0;
    let mut reserved_total: u128 = 0;
    let mut seen_pending_txids = std::collections::HashSet::new();
    let mut pending_events: Vec<history_store::BalanceHistoryEvent> = Vec::new();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if let Ok(journal) = upow_wallet::TxJournal::load_strict(&data_dir.join("tx_journal.json"), now_unix) {
        for e in journal.entries {
            if e.account_id != wallet_id {
                continue;
            }
            let locking = matches!(
                e.state,
                upow_wallet::JournalTxState::Draft
                    | upow_wallet::JournalTxState::Signed
                    | upow_wallet::JournalTxState::UncertainBroadcast
                    | upow_wallet::JournalTxState::Accepted
            );
            if locking {
                let debit = e.amount_atomic.parse::<u128>().unwrap_or(0)
                    + e.fee_atomic.parse::<u128>().unwrap_or(0)
                    + e.burn_atomic.parse::<u128>().unwrap_or(0);
                pending_total = pending_total.saturating_add(debit);
                reserved_total = reserved_total.saturating_add(debit);
                if let Some(ref tid) = e.txid_hex {
                    if !tid.is_empty() {
                        seen_pending_txids.insert(tid.clone());
                    }
                }
            }
        }
    }
    for rec in wallet_manager::list_tracked_transfers_for_account(&data_dir, &wallet_id) {
        if rec.status != "pending" {
            continue;
        }
        if known_confirmed_txids.contains(&rec.txid) || seen_pending_txids.contains(&rec.txid) {
            continue;
        }
        seen_pending_txids.insert(rec.txid.clone());
        let amt = rec.amount_atomic.parse::<u128>().unwrap_or(0);
        let fee = rec.fee_atomic.parse::<u128>().unwrap_or(0);
        let burn = rec.burn_atomic.parse::<u128>().unwrap_or(0);
        let is_self = rec
            .sender_address
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(&rec.recipient))
            .unwrap_or(false);
        let debit = if is_self {
            fee.saturating_add(burn)
        } else {
            amt.saturating_add(fee).saturating_add(burn)
        };
        pending_total = pending_total.saturating_add(debit);
        reserved_total = reserved_total.saturating_add(debit);
        pending_events.push(history_store::BalanceHistoryEvent {
            txid: rec.txid,
            block_height: 0,
            block_id: None,
            timestamp_unix: rec.submitted_at_unix,
            kind: if is_self { "internal".into() } else if burn > 0 && amt == 0 { "burn".into() } else { "outgoing".into() },
            received_atomic: "0".into(),
            sent_atomic: if is_self { "0".into() } else { amt.to_string() },
            mining_reward_atomic: "0".into(),
            fee_atomic: fee.to_string(),
            burn_atomic: burn.to_string(),
            delta_atomic: (-(debit as i128)).to_string(),
            is_internal_transfer: is_self,
            is_change_only: false,
            confirmed: false,
        });
    }
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut dto = history_store::query_balance_history(
        &data_dir,
        "default",
        "upow-testnet-2",
        &wallet_id,
        &address,
        &rng,
        "0",
        "0",
        &pending_total.to_string(),
        "0",
        &reserved_total.to_string(),
        now_unix,
    )?;
    if !pending_events.is_empty() {
        let confirmed_ids: std::collections::HashSet<String> = dto
            .events
            .iter()
            .filter(|e| e.confirmed)
            .map(|e| e.txid.clone())
            .collect();
        let mut merged: Vec<history_store::BalanceHistoryEvent> = pending_events
            .into_iter()
            .filter(|e| !confirmed_ids.contains(&e.txid))
            .collect();
        merged.extend(dto.events);
        dto.events = merged;
    }
    if let (Some(off), Some(lim)) = (page_offset, page_limit) {
        let flt = filter.as_deref().unwrap_or("all");
        if let Ok((page_evs, total, has_more, oldest_h)) = history_store::query_balance_history_page(
            &data_dir,
            "default",
            "upow-testnet-2",
            &wallet_id,
            &address,
            &rng,
            flt,
            off,
            lim,
            now_unix,
        ) {
            dto.events = page_evs;
            dto.total_events = total;
            dto.page_offset = off;
            dto.page_limit = lim.clamp(1, 100);
            dto.has_more = has_more;
            dto.oldest_cached_height = oldest_h;
        }
    }
    Ok(dto)
}

#[tauri::command]
async fn fetch_wallet_balance_history(
    state: tauri::State<'_, AppState>,
    address: String,
    account_id: Option<String>,
    range: Option<String>,
    filter: Option<String>,
    page_offset: Option<u64>,
    page_limit: Option<u64>,
) -> Result<history_store::BalanceHistoryDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let wallet_id = account_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wallet_manager::active_account_id(&data_dir));
    let rng = range.unwrap_or_else(|| "1M".into());
    let mut confirmed = "0".to_string();
    let mut available = "0".to_string();
    let mut immature = "0".to_string();
    let (mut known_confirmed_txids, mut header_ts_cache) =
        history_store::load_cached_confirmed_index(
            &data_dir,
            "default",
            "upow-testnet-2",
            &wallet_id,
            &address,
        )
        .unwrap_or_default();

    if let Some(cfg) = state.conn.read().await.clone() {
        if let Ok(bal) = adapter::fetch_wallet_balance(&cfg, &address).await {
            confirmed = bal.total_confirmed_atomic;
            available = bal.mature_spendable_atomic;
            immature = bal.immature_coinbase_atomic;
            if let Ok(tip_h) = bal.tip_height.parse::<u64>() {
                let _ = history_store::rollback_above_height(
                    &data_dir,
                    "default",
                    "upow-testnet-2",
                    &wallet_id,
                    &address,
                    tip_h,
                );
            }
        }
        // Paginate newest-first; keep backfill_incomplete honest if page limit hits before end.
        let mut raw_items: Vec<serde_json::Value> = Vec::new();
        let mut offset: u32 = 0;
        let mut _backfill_incomplete = false;
        let now_fallback = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        for page_idx in 0..100 {
            let Ok(act) = adapter::fetch_wallet_activity(&cfg, &address, "all", offset).await else {
                _backfill_incomplete = true;
                break;
            };
            let Some(arr) = act["activity"].as_array() else {
                break;
            };
            if arr.is_empty() {
                break;
            }
            let mut page_has_new = false;
            for item in arr {
                let txid = item["txid"].as_str().unwrap_or("");
                if txid.is_empty() {
                    continue;
                }
                if !known_confirmed_txids.contains(txid) {
                    page_has_new = true;
                    raw_items.push(item.clone());
                }
            }
            if !page_has_new {
                break;
            }
            match act["next_offset"].as_u64() {
                Some(next) if next > u64::from(offset) && next <= u64::from(u32::MAX) => {
                    offset = next as u32;
                    if page_idx == 99 {
                        _backfill_incomplete = true;
                    }
                }
                _ => break,
            }
        }

        // Batch-fetch missing block header timestamps concurrently (16 in flight) when node lacks `timestamp`.
        if !raw_items.is_empty() {
            let mut missing_heights_set = std::collections::HashSet::new();
            for item in &raw_items {
                if item["timestamp"].as_u64().filter(|&t| t > 0).is_some() {
                    continue;
                }
                let h = item["height"].as_u64().unwrap_or(0);
                if h > 0 && !header_ts_cache.contains_key(&h) {
                    missing_heights_set.insert(h);
                }
            }
            let missing_heights: Vec<u64> = missing_heights_set.into_iter().collect();
            for chunk in missing_heights.chunks(16) {
                let mut set = tokio::task::JoinSet::new();
                for &h in chunk {
                    let cfg_c = cfg.clone();
                    set.spawn(async move {
                        let ts = adapter::fetch_header(&cfg_c, &h.to_string())
                            .await
                            .ok()
                            .and_then(|hdr| hdr.timestamp.parse::<u64>().ok())
                            .filter(|&t| t > 0);
                        (h, ts)
                    });
                }
                while let Some(res) = set.join_next().await {
                    if let Ok((h, Some(ts))) = res {
                        header_ts_cache.insert(h, ts);
                    }
                }
            }

            let mut all_evs: Vec<history_store::BalanceHistoryEvent> =
                Vec::with_capacity(raw_items.len());
            for item in raw_items {
                let txid = item["txid"].as_str().unwrap_or("").to_string();
                if txid.is_empty() {
                    continue;
                }
                let h = item["height"].as_u64().unwrap_or(0);
                let raw_kind = item["kind"].as_str().unwrap_or("incoming").to_string();
                let net_i = item["net_atomic"].as_str().unwrap_or("0").parse::<i128>().unwrap_or(0);
                let rec_u = item["received_atomic"].as_str().unwrap_or("0").parse::<i128>().unwrap_or(0);
                let fee_u = item["fee_atomic"].as_str().unwrap_or("0").parse::<i128>().unwrap_or(0).max(0);
                let burn_u = item["burn_atomic"].as_str().unwrap_or("0").parse::<i128>().unwrap_or(0).max(0);

                let mut is_internal_transfer = false;
                let mut kind = raw_kind.clone();
                let (received_atomic, sent_atomic, mining_reward_atomic) = match raw_kind.as_str() {
                    "reward" => ("0".to_string(), "0".to_string(), rec_u.max(net_i).max(0).to_string()),
                    "outgoing" => {
                        let out_abs = (-net_i).max(0);
                        if burn_u > 0 && out_abs <= fee_u + burn_u {
                            kind = "burn".to_string();
                            ("0".to_string(), "0".to_string(), "0".to_string())
                        } else if burn_u == 0 && out_abs == fee_u {
                            kind = "internal".to_string();
                            is_internal_transfer = true;
                            ("0".to_string(), "0".to_string(), "0".to_string())
                        } else {
                            let gross_out = (out_abs - fee_u - burn_u).max(0);
                            ("0".to_string(), gross_out.to_string(), "0".to_string())
                        }
                    }
                    _ => (rec_u.max(net_i).max(0).to_string(), "0".to_string(), "0".to_string()),
                };

                let ts = item["timestamp"]
                    .as_u64()
                    .filter(|&t| t > 0)
                    .or_else(|| header_ts_cache.get(&h).copied())
                    .unwrap_or(now_fallback);
                let is_confirmed = item["confirmations"].as_u64().unwrap_or(0) > 0;
                if is_confirmed {
                    known_confirmed_txids.insert(txid.clone());
                }
                all_evs.push(history_store::BalanceHistoryEvent {
                    txid,
                    block_height: h,
                    block_id: item["block_id"].as_str().map(str::to_string),
                    timestamp_unix: ts,
                    kind,
                    received_atomic,
                    sent_atomic,
                    mining_reward_atomic,
                    fee_atomic: fee_u.to_string(),
                    burn_atomic: burn_u.to_string(),
                    delta_atomic: net_i.to_string(),
                    is_internal_transfer,
                    is_change_only: false,
                    confirmed: is_confirmed,
                });
            }
            if !all_evs.is_empty() {
                let _ = history_store::record_balance_events(
                    &data_dir,
                    "default",
                    "upow-testnet-2",
                    &wallet_id,
                    &address,
                    &all_evs,
                );
            }
        }

        // Reconcile pending/unverified tracked transfers against active chain.
        let _ = wallet_manager::reconcile_tracked_transfers(&data_dir, &cfg).await;
    }

    let mut pending_total: u128 = 0;
    let mut reserved_total: u128 = 0;
    let mut seen_pending_txids = std::collections::HashSet::new();
    let mut pending_events: Vec<history_store::BalanceHistoryEvent> = Vec::new();

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if let Ok(journal) = upow_wallet::TxJournal::load_strict(&data_dir.join("tx_journal.json"), now_unix) {
        for e in journal.entries {
            if e.account_id != wallet_id {
                continue;
            }
            let locking = matches!(
                e.state,
                upow_wallet::JournalTxState::Draft
                    | upow_wallet::JournalTxState::Signed
                    | upow_wallet::JournalTxState::UncertainBroadcast
                    | upow_wallet::JournalTxState::Accepted
            );
            if locking {
                let debit = e.amount_atomic.parse::<u128>().unwrap_or(0)
                    + e.fee_atomic.parse::<u128>().unwrap_or(0)
                    + e.burn_atomic.parse::<u128>().unwrap_or(0);
                pending_total = pending_total.saturating_add(debit);
                reserved_total = reserved_total.saturating_add(debit);
                if let Some(ref tid) = e.txid_hex {
                    if !tid.is_empty() {
                        seen_pending_txids.insert(tid.clone());
                    }
                }
            }
        }
    }

    for rec in wallet_manager::list_tracked_transfers_for_account(&data_dir, &wallet_id) {
        if rec.status != "pending" {
            continue;
        }
        if known_confirmed_txids.contains(&rec.txid) || seen_pending_txids.contains(&rec.txid) {
            continue;
        }
        seen_pending_txids.insert(rec.txid.clone());
        let amt = rec.amount_atomic.parse::<u128>().unwrap_or(0);
        let fee = rec.fee_atomic.parse::<u128>().unwrap_or(0);
        let burn = rec.burn_atomic.parse::<u128>().unwrap_or(0);
        let is_self = rec
            .sender_address
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(&rec.recipient))
            .unwrap_or(false);
        let debit = if is_self {
            fee.saturating_add(burn)
        } else {
            amt.saturating_add(fee).saturating_add(burn)
        };
        pending_total = pending_total.saturating_add(debit);
        reserved_total = reserved_total.saturating_add(debit);
        let kind = if is_self {
            "internal".to_string()
        } else if burn > 0 && amt == 0 {
            "burn".to_string()
        } else {
            "outgoing".to_string()
        };
        let delta_signed = -(debit as i128);
        pending_events.push(history_store::BalanceHistoryEvent {
            txid: rec.txid,
            block_height: 0,
            block_id: None,
            timestamp_unix: rec.submitted_at_unix,
            kind,
            received_atomic: "0".to_string(),
            sent_atomic: if is_self { "0".to_string() } else { amt.to_string() },
            mining_reward_atomic: "0".to_string(),
            fee_atomic: fee.to_string(),
            burn_atomic: burn.to_string(),
            delta_atomic: delta_signed.to_string(),
            is_internal_transfer: is_self,
            is_change_only: false,
            confirmed: false,
        });
    }

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut dto = history_store::query_balance_history(
        &data_dir,
        "default",
        "upow-testnet-2",
        &wallet_id,
        &address,
        &rng,
        &confirmed,
        &available,
        &pending_total.to_string(),
        &immature,
        &reserved_total.to_string(),
        now_unix,
    )?;

    if !pending_events.is_empty() {
        let confirmed_ids: std::collections::HashSet<String> = dto
            .events
            .iter()
            .filter(|e| e.confirmed)
            .map(|e| e.txid.clone())
            .collect();
        let mut merged: Vec<history_store::BalanceHistoryEvent> = pending_events
            .into_iter()
            .filter(|e| !confirmed_ids.contains(&e.txid))
            .collect();
        merged.extend(dto.events);
        dto.events = merged;
    }
    if let (Some(off), Some(lim)) = (page_offset, page_limit) {
        let flt = filter.as_deref().unwrap_or("all");
        if let Ok((page_evs, total, has_more, oldest_h)) = history_store::query_balance_history_page(
            &data_dir,
            "default",
            "upow-testnet-2",
            &wallet_id,
            &address,
            &rng,
            flt,
            off,
            lim,
            now_unix,
        ) {
            dto.events = page_evs;
            dto.total_events = total;
            dto.page_offset = off;
            dto.page_limit = lim.clamp(1, 100);
            dto.has_more = has_more;
            dto.oldest_cached_height = oldest_h;
        }
    }

    Ok(dto)
}

#[tauri::command]
async fn get_update_prefs(
    state: tauri::State<'_, AppState>,
) -> Result<updater_policy::DesktopUpdatePrefs, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    Ok(updater_policy::load_update_prefs(&data_dir))
}

#[tauri::command]
async fn save_update_prefs(
    state: tauri::State<'_, AppState>,
    prefs: updater_policy::DesktopUpdatePrefs,
) -> Result<updater_policy::DesktopUpdatePrefs, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let prev = updater_policy::load_update_prefs(&data_dir);
    if prev.channel != prefs.channel {
        *state.verified_update.lock().await = None;
        state.update_session_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    updater_policy::save_update_prefs(&data_dir, &prefs)?;
    Ok(prefs)
}

#[tauri::command]
async fn apply_desktop_update_decision(
    state: tauri::State<'_, AppState>,
    candidate_version: String,
    action: updater_policy::UpdateDecisionAction,
) -> Result<updater_policy::DesktopUpdatePrefs, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let mut prefs = updater_policy::load_update_prefs(&data_dir);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    updater_policy::apply_update_decision(&mut prefs, &candidate_version, action, now);
    updater_policy::save_update_prefs(&data_dir, &prefs)?;
    Ok(prefs)
}

#[tauri::command]
async fn get_desktop_about_info(
    state: tauri::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let node_version = match state.conn.read().await.clone() {
        Some(cfg) => adapter::fetch_node_status(&cfg)
            .await
            .ok()
            .map(|s| s.node_version),
        None => None,
    };
    Ok(serde_json::json!({
        "desktop_version": env!("CARGO_PKG_VERSION"),
        "node_version": node_version,
        "network": "UPOW-TESTNET-2",
        "chain_id": upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex(),
        "release_tag_prefix": "desktop-v",
    }))
}

fn curl_https_get_text(url: &str, timeout_secs: u64) -> Result<String, String> {
    let cur_ver = env!("CARGO_PKG_VERSION");
    let ua = format!("U-PoW-Desktop/{cur_ver}");
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args([
        "--proto", "=https",
        "--tlsv1.2",
        "-fsSL",
        "--max-time", &timeout_secs.to_string(),
        "-A", &ua,
        "-H", "Accept: application/vnd.github+json",
        url,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run curl.exe: {e}"))?;
    if !output.status.success() {
        return Err(format!("HTTPS fetch failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    String::from_utf8(output.stdout).map_err(|_| "invalid UTF-8 response".to_string())
}

fn curl_https_download_file(url: &str, dest: &std::path::Path, max_bytes: u64, timeout_secs: u64) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("refusing non-HTTPS download URL".into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create download dir: {e}"))?;
    }
    let tmp_path = dest.with_extension("download.tmp");
    let _ = std::fs::remove_file(&tmp_path);
    let cur_ver = env!("CARGO_PKG_VERSION");
    let ua = format!("U-PoW-Desktop/{cur_ver}");
    let max_size_str = max_bytes.to_string();
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args([
        "--proto", "=https",
        "--proto-redir", "=https",
        "--tlsv1.2",
        "-fsSL",
        "--max-filesize", &max_size_str,
        "--max-time", &timeout_secs.to_string(),
        "-A", &ua,
        "-o", &tmp_path.to_string_lossy(),
        url,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run curl.exe: {e}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("download failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    std::fs::rename(&tmp_path, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("commit downloaded file: {e}")
    })?;
    Ok(())
}

async fn is_mining_active_now(state: &tauri::State<'_, AppState>) -> bool {
    let Some(cfg) = state.conn.read().await.clone() else {
        return false;
    };
    let Ok(m) = adapter::fetch_miner_status(&cfg).await else {
        return true;
    };
    matches!(
        m.state.to_ascii_lowercase().as_str(),
        "mining" | "hashing" | "running" | "leasing" | "paused"
    )
}

#[tauri::command]
async fn check_prerelease_update(
    state: tauri::State<'_, AppState>,
) -> Result<updater_policy::PrereleaseUpdateCheckDto, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let mining_active = is_mining_active_now(&state).await;
    Ok(updater_policy::PrereleaseUpdateCheckDto {
        available: false,
        current_version: current,
        latest_version: None,
        release_tag: None,
        asset_name: None,
        download_url: None,
        sha256: None,
        release_notes: None,
        mining_active,
        reason: "use_check_update_manifest_mldsa87".into(),
    })
}

#[tauri::command]
async fn check_update_manifest(
    state: tauri::State<'_, AppState>,
) -> Result<updater_policy::UpdateStepStatusDto, String> {
    let data_dir = resolve_state_data_dir(&state).await?;
    let prefs = updater_policy::load_update_prefs(&data_dir);
    let mining_active = is_mining_active_now(&state).await;
    let channel = prefs.channel;
    let pinned_roots = updater_policy::compiled_pinned_release_roots();
    if pinned_roots.is_empty() {
        return Ok(updater_policy::UpdateStepStatusDto {
            stage: "rejected".into(),
            channel: channel.as_str().into(),
            version: None,
            asset_name: None,
            byte_size: None,
            sha384_hex: None,
            release_sequence: None,
            key_id_hex: None,
            mining_active,
            sfx_v4_ok: false,
            reason: "missing_pinned_release_root_key".into(),
        });
    }
    let ch_name = channel.as_str();
    let current = env!("CARGO_PKG_VERSION").to_string();
    let mut selected_opt: Option<updater_policy::ParsedManifestRelease> = None;
    let mut incomplete_pair: Option<(String, String)> = None;
    let mut hit_page_limit = false;
    for page in 1..=3 {
        let releases_api = format!(
            "https://api.github.com/repos/kmaksuut/upow-testnet/releases?per_page=30&page={page}"
        );
        let releases_json = tokio::task::spawn_blocking(move || curl_https_get_text(&releases_api, 15))
            .await
            .map_err(|e| e.to_string())??;
        let arr_len = serde_json::from_str::<Vec<serde_json::Value>>(&releases_json)
            .map(|v| v.len())
            .unwrap_or(0);
        match updater_policy::discover_manifest_release_from_github_json(
            &releases_json,
            &current,
            channel,
        )? {
            updater_policy::DiscoveryResult::Found(cand) => {
                let replace = match &selected_opt {
                    None => true,
                    Some(prev) => matches!(
                        updater_policy::is_newer_version(&prev.version, &cand.version),
                        Ok(true)
                    ),
                };
                if replace {
                    selected_opt = Some(cand);
                }
            }
            updater_policy::DiscoveryResult::MissingMetadataPair { tag_name, version } => {
                if incomplete_pair.is_none() {
                    incomplete_pair = Some((tag_name, version));
                }
            }
            updater_policy::DiscoveryResult::UpToDate
            | updater_policy::DiscoveryResult::IncompleteSearch => {}
        }
        if arr_len < 30 {
            break;
        }
        if page == 3 {
            hit_page_limit = true;
        }
    }
    let Some(selected) = selected_opt else {
        if let Some((_tag, ver)) = incomplete_pair {
            return Ok(updater_policy::UpdateStepStatusDto {
                stage: "rejected".into(),
                channel: ch_name.into(),
                version: Some(ver),
                asset_name: None,
                byte_size: None,
                sha384_hex: None,
                release_sequence: None,
                key_id_hex: None,
                mining_active,
                sfx_v4_ok: false,
                reason: "release_missing_mldsa87_manifest_pair".into(),
            });
        }
        return Ok(updater_policy::UpdateStepStatusDto {
            stage: if hit_page_limit { "indeterminate" } else { "up_to_date" }.into(),
            channel: ch_name.into(),
            version: Some(current),
            asset_name: None,
            byte_size: None,
            sha384_hex: None,
            release_sequence: None,
            key_id_hex: None,
            mining_active,
            sfx_v4_ok: false,
            reason: if hit_page_limit {
                "discovery_page_limit_reached"
            } else {
                "already_up_to_date"
            }
            .into(),
        });
    };
    let (Some(manifest_url), Some(sig_url)) = (selected.manifest_url, selected.sig_url) else {
        return Ok(updater_policy::UpdateStepStatusDto {
            stage: "rejected".into(),
            channel: ch_name.into(),
            version: Some(selected.version),
            asset_name: None,
            byte_size: None,
            sha384_hex: None,
            release_sequence: None,
            key_id_hex: None,
            mining_active,
            sfx_v4_ok: false,
            reason: "release_missing_mldsa87_manifest_pair".into(),
        });
    };
    let (mf_raw, sig_raw) = tokio::task::spawn_blocking(move || {
        let m = curl_https_get_text(&manifest_url, 15)?;
        let s = curl_https_get_text(&sig_url, 15)?;
        Ok::<(String, String), String>((m, s))
    })
    .await
    .map_err(|e| e.to_string())??;

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let floor_path = updater_policy::update_policy_floor_path(&data_dir);
    let session_id = state
        .update_session_seq
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    let (session, _outcome) = updater_policy::verify_manifest_for_desktop_with_session(
        session_id,
        mf_raw.as_bytes(),
        &sig_raw,
        &pinned_roots,
        &floor_path,
        channel,
        env!("CARGO_PKG_VERSION"),
        now_unix,
        false,
    )?;
    let dto = updater_policy::UpdateStepStatusDto {
        stage: "checked".into(),
        channel: channel.as_str().into(),
        version: Some(session.manifest.version.clone()),
        asset_name: Some(session.artifact.name.clone()),
        byte_size: Some(session.artifact.byte_size.to_string()),
        sha384_hex: Some(session.artifact.sha384_hex.clone()),
        release_sequence: Some(session.manifest.release_sequence.to_string()),
        key_id_hex: Some(session.manifest.key_id.clone()),
        mining_active,
        sfx_v4_ok: false,
        reason: if mining_active {
            "manifest_verified_stop_mining_before_download"
        } else {
            "manifest_verified_mldsa87"
        }
        .into(),
    };
    *state.verified_update.lock().await = Some(session);
    Ok(dto)
}

#[tauri::command]
async fn download_update_artifact(
    state: tauri::State<'_, AppState>,
) -> Result<updater_policy::UpdateStepStatusDto, String> {
    let mining_active = is_mining_active_now(&state).await;
    if mining_active {
        return Err("Stop mining (or ensure miner status is available) before downloading an update.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let session = state
        .verified_update
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Run Check for Updates first (no verified ML-DSA-87 manifest).".to_string())?;
    let expected_session_id = session.session_id;
    let upd_dir = data_dir.join("updates");
    std::fs::create_dir_all(&upd_dir).map_err(|e| format!("create updates dir: {e}"))?;
    let dest = upd_dir.join(&session.artifact.name);
    let url_clone = session.artifact.url.clone();
    let dest_clone = dest.clone();
    let expected_size = session.artifact.byte_size;
    let max_bytes = expected_size.min(updater_policy::MAX_INSTALLER_DOWNLOAD_BYTES);
    tokio::task::spawn_blocking(move || {
        curl_https_download_file(&url_clone, &dest_clone, max_bytes, 180)?;
        let meta = std::fs::metadata(&dest_clone).map_err(|e| e.to_string())?;
        if meta.len() != expected_size {
            let _ = std::fs::remove_file(&dest_clone);
            return Err(format!(
                "downloaded size mismatch ({} != {expected_size}); file removed",
                meta.len()
            ));
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;

    let mut guard = state.verified_update.lock().await;
    let Some(ref mut s) = *guard else {
        let _ = std::fs::remove_file(&dest);
        return Err("update_session_cleared".into());
    };
    if s.session_id != expected_session_id {
        let _ = std::fs::remove_file(&dest);
        return Err("stale_update_session_discarded".into());
    }
    s.staged_path = Some(dest);
    s.verified_sha384_hex = None;
    Ok(updater_policy::UpdateStepStatusDto {
        stage: "downloaded".into(),
        channel: session.manifest.channel,
        version: Some(session.manifest.version),
        asset_name: Some(session.artifact.name),
        byte_size: Some(session.artifact.byte_size.to_string()),
        sha384_hex: Some(session.artifact.sha384_hex),
        release_sequence: Some(session.manifest.release_sequence.to_string()),
        key_id_hex: Some(session.manifest.key_id),
        mining_active,
        sfx_v4_ok: false,
        reason: "artifact_downloaded_pending_verify".into(),
    })
}

#[tauri::command]
async fn verify_staged_update(
    state: tauri::State<'_, AppState>,
) -> Result<updater_policy::UpdateStepStatusDto, String> {
    let mining_active = is_mining_active_now(&state).await;
    let snapshot = state
        .verified_update
        .lock()
        .await
        .clone()
        .ok_or_else(|| "No verified manifest session found. Check and download first.".to_string())?;
    let expected_session_id = snapshot.session_id;
    let path = snapshot
        .staged_path
        .clone()
        .ok_or_else(|| "No downloaded installer staged yet.".to_string())?;

    let mut session_for_work = snapshot.clone();
    let verified_res = tokio::task::spawn_blocking(move || {
        let res = updater_policy::verify_staged_installer_file(&mut session_for_work, &path, true);
        (res, session_for_work, path)
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut guard = state.verified_update.lock().await;
    let Some(ref mut live_session) = *guard else {
        return Err("update_session_cleared".into());
    };
    if live_session.session_id != expected_session_id {
        return Err("stale_update_session_discarded".into());
    }
    match verified_res.0 {
        Ok(()) => {
            live_session.verified_sha384_hex = verified_res.1.verified_sha384_hex.clone();
            Ok(updater_policy::UpdateStepStatusDto {
                stage: "verified".into(),
                channel: live_session.manifest.channel.clone(),
                version: Some(live_session.manifest.version.clone()),
                asset_name: Some(live_session.artifact.name.clone()),
                byte_size: Some(live_session.artifact.byte_size.to_string()),
                sha384_hex: live_session.verified_sha384_hex.clone(),
                release_sequence: Some(live_session.manifest.release_sequence.to_string()),
                key_id_hex: Some(live_session.manifest.key_id.clone()),
                mining_active,
                sfx_v4_ok: true,
                reason: "sha384_and_sfx_v4_marker_verified".into(),
            })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&verified_res.2);
            live_session.staged_path = None;
            live_session.verified_sha384_hex = None;
            Err(format!("verification failed (staged file deleted): {e}"))
        }
    }
}

struct LiveUpdateHooks {
    data_dir: std::path::PathBuf,
}

impl updater_policy::UpdateLifecycleHooks for LiveUpdateHooks {
    fn stop_node(&mut self) -> launcher::NodeStopOutcome {
        launcher::stop_managed_node_typed(&self.data_dir)
    }

    fn record_pending_handoff(
        &mut self,
        rec: &updater_policy::PendingUpdateHandoff,
    ) -> Result<(), String> {
        updater_policy::write_pending_handoff(&self.data_dir, rec)
    }

    fn launch_installer(&mut self, path: &std::path::Path) -> Result<(), String> {
        std::process::Command::new(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to launch verified installer: {e}"))
    }
}

#[tauri::command]
async fn install_verified_update(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    if is_mining_active_now(&state).await {
        return Err("Stop mining (or ensure miner status is available) before installing an update.".into());
    }
    let data_dir = resolve_state_data_dir(&state).await?;
    let floor_path = updater_policy::update_policy_floor_path(&data_dir);
    let session = state
        .verified_update
        .lock()
        .await
        .clone()
        .ok_or_else(|| "No verified update ready to install.".to_string())?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let dd_clone = data_dir.clone();
    tokio::task::spawn_blocking(move || {
        let mut hooks = LiveUpdateHooks { data_dir: dd_clone };
        updater_policy::install_verified_session_with_hooks(
            &session,
            &floor_path,
            now_unix,
            false,
            true,
            &mut hooks,
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    *state.conn.write().await = None;
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn download_and_install_prerelease_update(
    _app: tauri::AppHandle,
    _state: tauri::State<'_, AppState>,
    download_url: String,
    _asset_name: String,
    expected_sha256: String,
) -> Result<(), String> {
    // K04: unconditionally reject ANY UI-supplied URL or digest.
    updater_policy::reject_ui_supplied_override(Some(&download_url), Some(&expected_sha256))?;
    Err("Use check_update_manifest -> download_update_artifact -> verify_staged_update -> install_verified_update.".into())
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

/// Pure work-area geometry clamping helper (DESK-04).
pub fn clamp_window_to_work_area(
    desired_w: u32,
    desired_h: u32,
    work_x: i32,
    work_y: i32,
    work_w: u32,
    work_h: u32,
    min_w: u32,
    min_h: u32,
) -> (i32, i32, u32, u32) {
    let eff_min_w = min_w.min(work_w);
    let eff_min_h = min_h.min(work_h);
    let w = desired_w.clamp(eff_min_w, work_w.max(eff_min_w));
    let h = desired_h.clamp(eff_min_h, work_h.max(eff_min_h));
    let x = work_x + ((work_w.saturating_sub(w)) / 2) as i32;
    let y = work_y + ((work_h.saturating_sub(h)) / 2) as i32;
    (x, y, w, h)
}

fn main() {
    let app_state = AppState {
        conn: Arc::new(RwLock::new(None)),
        last_plan: Arc::new(RwLock::new(None)),
        draft_store: Arc::new(Mutex::new(draft_store::DraftStore::default())),
        session_lock: Arc::new(Mutex::new(draft_store::SessionLockState::default())),
        verified_update: Arc::new(Mutex::new(None)),
        update_session_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        data_dir: Arc::new(RwLock::new(None)),
        submit_guard: Arc::new(Mutex::new(wallet_manager::SubmitIdempotencyGuard::default())),
        restart_guard: Arc::new(Mutex::new(launcher::RestartGuard::default())),
        bootstrap_guard: Arc::new(Mutex::new(())),
    };
    let exit_data_dir_handle = app_state.data_dir.clone();

    let app = tauri::Builder::default()
        .setup(|app| {
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(Some(mon)) = win.current_monitor().or_else(|_| win.primary_monitor()) {
                    let area = mon.work_area();
                    let scale = mon.scale_factor().max(1.0);
                    let work_w = (area.size.width as f64 / scale).floor() as u32;
                    let work_h = (area.size.height as f64 / scale).floor() as u32;
                    let work_x = (area.position.x as f64 / scale).floor() as i32;
                    let work_y = (area.position.y as f64 / scale).floor() as i32;
                    let (x, y, w, h) = clamp_window_to_work_area(
                        1160, 780, work_x, work_y, work_w, work_h, 960, 600,
                    );
                    let _ = win.set_size(tauri::LogicalSize::new(w as f64, h as f64));
                    let _ = win.set_position(tauri::LogicalPosition::new(x as f64, y as f64));
                }
            }
            Ok(())
        })
        .manage(app_state)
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
            retry_journal_tx,
            compute_max_transfer,
            prepare_multi_send_plan,
            prepare_burn_plan,
            simulate_transfer_plan,
            export_history_csv_cmd,
            verify_updater_manifest_policy,
            check_update_manifest,
            download_update_artifact,
            verify_staged_update,
            install_verified_update,
            check_prerelease_update,
            download_and_install_prerelease_update,
            get_update_prefs,
            save_update_prefs,
            apply_desktop_update_decision,
            get_desktop_about_info,
            get_session_lock_status,
            lock_session,
            unlock_session,
            prepare_draft_plan,
            simulate_draft_plan,
            sign_and_submit_draft,
            discard_draft,
            preview_rbf_speed_up,
            commit_rbf_speed_up,
            get_account_signing_capability,
            reorder_wallet_accounts,
            read_cached_balance_history,
            fetch_wallet_balance_history,
            bootstrap_local_stack,
            restart_managed_node,
            set_desktop_role,
            stop_managed_node,
            export_portable_wallet_backup,
            import_portable_wallet_recovery,
            fetch_chain_blocks,
            fetch_chain_block_detail,
            fetch_explorer_tx_status,
            fetch_mempool_txs,
            fetch_mempool_fee_tiers,
            speed_up_pending_transfer,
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
            list_tracked_transfers,
            check_tx_lifecycle,
            configure_connection,
            fetch_node_status,
            fetch_storage_status,
            fetch_header,
            fetch_block_meta,
            fetch_miner_status,
            control_miner,
            pool_control,
            fetch_wallet_balance,
            fetch_wallet_activity,
            prepare_unsigned_plan,
            verify_and_submit_signed_tx
        ])
        .build(tauri::generate_context!())
        .expect("error while building U-PoW desktop client");

    let cleaned = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cleanup_once = move || {
        if cleaned.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let dir = exit_data_dir_handle
            .try_read()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| launcher::resolve_data_dir().ok());
        if let Some(d) = dir {
            launcher::shutdown_managed_on_exit(&d);
        }
    };

    app.run(move |_handle, event| {
        match event {
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
                cleanup_once();
            }
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } if label == "main" => {
                cleanup_once();
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_window_geometry_to_small_work_area() {
        let (x, y, w, h) = clamp_window_to_work_area(1160, 780, 0, 0, 1024, 680, 960, 600);
        assert_eq!((w, h), (1024, 680));
        assert_eq!((x, y), (0, 0));

        let (x2, y2, w2, h2) = clamp_window_to_work_area(1160, 780, 1920, 40, 1920, 1040, 960, 600);
        assert_eq!((w2, h2), (1160, 780));
        assert!(x2 >= 1920 && y2 >= 40);
    }

    #[test]
    fn all_build_rs_commands_allowed_in_default_capability() {
        let build_rs = include_str!("../build.rs");
        let cap_json = include_str!("../capabilities/default.json");
        let cap: serde_json::Value =
            serde_json::from_str(cap_json).expect("valid capabilities/default.json");
        let perms: std::collections::HashSet<&str> = cap["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        let start = build_rs
            .find(".commands(&[")
            .expect("commands list in build.rs");
        let slice = &build_rs[start..];
        let end = slice.find("])").expect("end of commands list in build.rs");
        let list_src = &slice[..end];
        let mut missing = Vec::new();
        let mut count = 0usize;
        let mut rest = list_src;
        while let Some(q1) = rest.find('"') {
            rest = &rest[q1 + 1..];
            let q2 = rest.find('"').expect("closing quote");
            let cmd = &rest[..q2];
            rest = &rest[q2 + 1..];
            count += 1;
            let expected_perm = format!("allow-{}", cmd.replace('_', "-"));
            if !perms.contains(expected_perm.as_str()) && !perms.contains(format!("allow-{cmd}").as_str()) {
                missing.push(cmd.to_string());
            }
        }
        assert!(count >= 60, "expected >= 60 commands, parsed {count}");
        assert!(
            missing.is_empty(),
            "commands missing from capabilities/default.json: {missing:?}"
        );
    }
}
