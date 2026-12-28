//! Local encrypted wallet manager for Phase 8.7D desktop first-launch experience.
//!
//! Guarantees:
//! - Generates **at most one** local encrypted keystore (`UPOW-WALLET-v1`, CLI-compatible) at
//!   `<data_dir>/wallets/default.wallet.json`.
//! - Never overwrites an existing wallet file (address persists across restarts).
//! - Uses OS-user-scoped secure storage (Windows DPAPI / Linux secret-tool) when available.
//!   When unavailable, reports `needs_passphrase_setup = true` cleanly without blocking node sync.
//! - Passphrases, secret keys, and tokens NEVER leave Rust memory or enter logs/WebView.
//! - Duplicate-click & ambiguous-timeout idempotency guard keyed by SHA3-384(canonical plan JSON).
//! - Fee estimation derives from node `/v1/mempool/status` policy floor or explicitly labeled
//!   devnet default (`100_000` atomic = `0.00100000 UPOW`). Normal default burn is **strictly `0`**.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use upow_crypto::sha3_384;
use upow_primitives::Hash384;
use upow_wallet::{
    backup_keystore_noclobber, encode_owner_address, restore_keystore_noclobber,
    sign_transfer_plan, AddressNetwork, EncryptedKeystoreFile, UnsignedTransferPlan, WalletKeystore,
    KEYSTORE_FORMAT_VERSION, KEYSTORE_MAGIC,
};

use crate::adapter::{self, ConnectionConfig, SignedSubmitResultDto};
use crate::secure_store::{self, SecretBytes};

pub const DEFAULT_DEVNET_FEE_ATOMIC: u64 = 100_000; // 0.00100000 UPOW
pub const TX_BYTES_1IN_1OUT: u64 = 3_911;
pub const TX_BYTES_1IN_2OUT: u64 = 3_967;
pub const MAX_TRACKED_TXS: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalWalletInfoDto {
    pub exists: bool,
    pub address: Option<String>,
    pub owner_hex: Option<String>,
    pub wallet_file: String,
    pub secure_store_backend: String,
    pub auto_unlocked: bool,
    pub needs_passphrase_setup: bool,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeeEstimateDto {
    pub fee_atomic: String,
    pub fee_per_byte_num: String,
    pub fee_per_byte_den: String,
    pub estimated_tx_bytes: u64,
    pub source: String, // "node_mempool_policy" | "devnet_default"
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalletAccountMeta {
    pub id: String,
    pub label: String,
    pub address: String,
    pub owner_hex: String,
    pub keystore_file: String,
    pub created_at_unix: u64,
    #[serde(default)]
    pub is_legacy_default: bool,
    #[serde(default)]
    pub auto_unlocked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalletAccountsRegistry {
    pub schema_version: u32,
    pub active_account_id: String,
    pub accounts: Vec<WalletAccountMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WalletAccountsViewDto {
    pub active_account_id: String,
    pub accounts: Vec<WalletAccountMeta>,
    pub secure_store_backend: String,
    pub needs_passphrase_setup: bool,
}

pub fn accounts_registry_path(data_dir: &Path) -> PathBuf {
    wallets_dir(data_dir).join("accounts.json")
}

fn load_registry_raw(data_dir: &Path) -> Option<WalletAccountsRegistry> {
    let p = accounts_registry_path(data_dir);
    if !p.is_file() {
        return None;
    }
    let raw = adapter::read_regular_file_capped(&p.to_string_lossy(), 512 * 1024).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_registry_atomic(data_dir: &Path, reg: &WalletAccountsRegistry) -> Result<(), String> {
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let json = serde_json::to_vec_pretty(reg).map_err(|e| e.to_string())?;
    let final_path = accounts_registry_path(data_dir);
    let tmp_path = wdir.join("accounts.json.tmp");
    std::fs::write(&tmp_path, &json).map_err(|e| format!("write accounts temp: {e}"))?;
    #[cfg(windows)]
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path).map_err(|e| format!("commit accounts registry: {e}"))?;
    Ok(())
}

/// Idempotent, crash-safe registry loader that migrates legacy `default.wallet.json`
/// purely from public JSON metadata (NEVER decrypts private keys!).
fn ensure_registry_migrated(data_dir: &Path) -> Result<WalletAccountsRegistry, String> {
    let wdir = wallets_dir(data_dir);
    let mut reg = load_registry_raw(data_dir).unwrap_or(WalletAccountsRegistry {
        schema_version: 1,
        active_account_id: "default".into(),
        accounts: Vec::new(),
    });
    let mut changed = false;

    let legacy_path = default_wallet_path(data_dir);
    if legacy_path.is_file()
        && !reg
            .accounts
            .iter()
            .any(|a| a.id == "default" || a.keystore_file == "default.wallet.json")
    {
        if let Ok((addr, owner)) = read_public_wallet_metadata(&legacy_path) {
            if !reg.accounts.iter().any(|a| a.address == addr) {
                reg.accounts.insert(
                    0,
                    WalletAccountMeta {
                        id: "default".into(),
                        label: "Account 1".into(),
                        address: addr,
                        owner_hex: owner,
                        keystore_file: "default.wallet.json".into(),
                        created_at_unix: unix_now_secs(),
                        is_legacy_default: true,
                        auto_unlocked: secure_store::has_sealed_account_passphrase(&wdir, "default"),
                    },
                );
                changed = true;
            }
        }
    }

    for acct in &mut reg.accounts {
        let unlocked = secure_store::has_sealed_account_passphrase(&wdir, &acct.id);
        if acct.auto_unlocked != unlocked {
            acct.auto_unlocked = unlocked;
            changed = true;
        }
    }

    if !reg.accounts.is_empty()
        && !reg.accounts.iter().any(|a| a.id == reg.active_account_id)
    {
        reg.active_account_id = reg.accounts[0].id.clone();
        changed = true;
    }

    if changed || (!reg.accounts.is_empty() && !accounts_registry_path(data_dir).exists()) {
        save_registry_atomic(data_dir, &reg)?;
    }
    Ok(reg)
}

pub fn active_account_id(data_dir: &Path) -> String {
    ensure_registry_migrated(data_dir)
        .map(|r| r.active_account_id)
        .unwrap_or_else(|_| "default".into())
}

pub fn list_wallet_accounts(data_dir: &Path) -> Result<WalletAccountsViewDto, String> {
    let reg = ensure_registry_migrated(data_dir)?;
    let backend = secure_store::available_backend();
    Ok(WalletAccountsViewDto {
        active_account_id: reg.active_account_id,
        needs_passphrase_setup: reg.accounts.is_empty()
            && backend == secure_store::SecureStoreBackend::Unavailable,
        accounts: reg.accounts,
        secure_store_backend: backend.as_str().into(),
    })
}

fn new_account_id() -> String {
    let raw = upow_ipc::generate_ipc_token();
    raw.chars().take(12).collect()
}

pub fn create_wallet_account(
    data_dir: &Path,
    label: &str,
    optional_passphrase: Option<String>,
) -> Result<WalletAccountsViewDto, String> {
    let clean_label = label.trim();
    if clean_label.is_empty() || clean_label.chars().count() > 48 {
        return Err("account label must contain 1–48 characters".into());
    }
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut reg = ensure_registry_migrated(data_dir)?;
    let backend = secure_store::available_backend();

    let (id, ks_name) = if reg.accounts.is_empty() && !default_wallet_path(data_dir).exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let aid = new_account_id();
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };
    let wpath = wdir.join(&ks_name);
    if wpath.exists() {
        return Err("target keystore already exists (no-clobber)".into());
    }

    let (pass, auto_unlock) = match optional_passphrase.filter(|p| !p.is_empty()) {
        Some(p) => {
            if p.len() < 8 {
                return Err("password must contain at least 8 characters".into());
            }
            (SecretBytes::new(p.into_bytes()), backend != secure_store::SecureStoreBackend::Unavailable)
        }
        None => {
            if backend == secure_store::SecureStoreBackend::Unavailable {
                return Err("secure OS storage unavailable. Enter at least 8 password characters".into());
            }
            (generate_random_passphrase(), true)
        }
    };

    let ks = WalletKeystore::generate(AddressNetwork::Devnet).map_err(|e| e.to_string())?;
    ks.save_encrypted_noclobber(&wpath, &pass)
        .map_err(|e| e.to_string())?;
    let sealed_ok = if auto_unlock {
        match secure_store::seal_account_passphrase(&wdir, &id, &pass) {
            Ok(_) => true,
            Err(e) => {
                let _ = std::fs::remove_file(&wpath);
                return Err(format!("could not seal wallet passphrase: {e}"));
            }
        }
    } else {
        false
    };

    reg.accounts.push(WalletAccountMeta {
        id: id.clone(),
        label: clean_label.to_string(),
        address: ks.address,
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
        is_legacy_default: id == "default",
        auto_unlocked: sealed_ok,
    });
    reg.active_account_id = id;
    save_registry_atomic(data_dir, &reg)?;
    list_wallet_accounts(data_dir)
}

pub fn set_active_wallet_account(
    data_dir: &Path,
    account_id: &str,
) -> Result<WalletAccountsViewDto, String> {
    let mut reg = ensure_registry_migrated(data_dir)?;
    if !reg.accounts.iter().any(|a| a.id == account_id) {
        return Err(format!("unknown account ID: {account_id}"));
    }
    reg.active_account_id = account_id.to_string();
    save_registry_atomic(data_dir, &reg)?;
    list_wallet_accounts(data_dir)
}

pub fn rename_wallet_account(
    data_dir: &Path,
    account_id: &str,
    new_label: &str,
) -> Result<WalletAccountsViewDto, String> {
    let clean = new_label.trim();
    if clean.is_empty() || clean.chars().count() > 48 {
        return Err("account label must contain 1–48 characters".into());
    }
    let mut reg = ensure_registry_migrated(data_dir)?;
    let acct = reg
        .accounts
        .iter_mut()
        .find(|a| a.id == account_id)
        .ok_or_else(|| format!("unknown account ID: {account_id}"))?;
    acct.label = clean.to_string();
    save_registry_atomic(data_dir, &reg)?;
    list_wallet_accounts(data_dir)
}

pub fn backup_wallet_account(
    data_dir: &Path,
    account_id: &str,
    out_path: &str,
) -> Result<String, String> {
    let reg = ensure_registry_migrated(data_dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| format!("unknown account ID: {account_id}"))?;
    let wpath = wallets_dir(data_dir).join(&acct.keystore_file);
    if !wpath.is_file() {
        return Err("account keystore file missing".into());
    }
    let dst = PathBuf::from(out_path.trim());
    backup_keystore_noclobber(&wpath, &dst).map_err(|e| e.to_string())?;
    Ok(dst.to_string_lossy().to_string())
}

pub fn import_wallet_account(
    data_dir: &Path,
    src_path: &str,
    passphrase: &str,
    label: &str,
) -> Result<WalletAccountsViewDto, String> {
    let clean_label = label.trim();
    let final_label = if clean_label.is_empty() {
        "Imported account"
    } else {
        clean_label
    };
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut reg = ensure_registry_migrated(data_dir)?;

    let (addr, _owner) = read_public_wallet_metadata(Path::new(src_path.trim()))?;
    if reg.accounts.iter().any(|a| a.address == addr) {
        return Err("wallet address already exists (duplicate import blocked)".into());
    }

    let (id, ks_name) = if reg.accounts.is_empty() && !default_wallet_path(data_dir).exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let aid = new_account_id();
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };
    let wpath = wdir.join(&ks_name);
    let pass = SecretBytes::new(passphrase.as_bytes().to_vec());
    let ks = restore_keystore_noclobber(Path::new(src_path.trim()), &wpath, &pass)
        .map_err(|e| format!("import failed: {e}"))?;
    let backend = secure_store::available_backend();
    let sealed_ok = if backend != secure_store::SecureStoreBackend::Unavailable {
        secure_store::seal_account_passphrase(&wdir, &id, &pass).is_ok()
    } else {
        false
    };
    reg.accounts.push(WalletAccountMeta {
        id: id.clone(),
        label: final_label.to_string(),
        address: ks.address,
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
        is_legacy_default: id == "default",
        auto_unlocked: sealed_ok,
    });
    reg.active_account_id = id;
    save_registry_atomic(data_dir, &reg)?;
    list_wallet_accounts(data_dir)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PortableRecoveryExportDto {
    pub account_id: String,
    pub label: String,
    pub address: String,
    pub recovery_code: String,
    pub keystore_json: String,
}

/// Exports a portable `UPOW-WALLET-v1` encrypted backup and `UPOW-REC-v1:` text recovery code
/// re-encrypted with `backup_passphrase` (independent of OS DPAPI / Android Keystore sealing).
pub fn export_portable_wallet_backup(
    data_dir: &Path,
    account_id: &str,
    current_passphrase: Option<String>,
    backup_passphrase: &str,
) -> Result<PortableRecoveryExportDto, String> {
    if backup_passphrase.len() < 8 {
        return Err("backup password requires at least 8 characters".into());
    }
    let wdir = wallets_dir(data_dir);
    let reg = ensure_registry_migrated(data_dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id.trim())
        .ok_or_else(|| format!("unknown account ID: {account_id}"))?;
    let wpath = wdir.join(&acct.keystore_file);
    if !wpath.is_file() {
        return Err("account keystore file missing".into());
    }
    let unlock_pass = match current_passphrase.filter(|p| !p.is_empty()) {
        Some(p) => SecretBytes::new(p.into_bytes()),
        None => secure_store::unseal_account_passphrase(&wdir, &acct.id)
            .map_err(|_| "account locked. Enter the current wallet password".to_string())?,
    };
    let ks = WalletKeystore::load_encrypted(&wpath, &unlock_pass)
        .map_err(|e| format!("could not open account: {e}"))?;
    if ks.owner.to_hex() != acct.owner_hex {
        return Err("wallet key does not match account record".into());
    }
    let bak_pass = SecretBytes::new(backup_passphrase.as_bytes().to_vec());
    let keystore_json = ks
        .export_encrypted_json(&bak_pass)
        .map_err(|e| format!("could not create backup JSON: {e}"))?;
    let recovery_code = ks
        .export_recovery_code(&bak_pass)
        .map_err(|e| format!("could not generate recovery code: {e}"))?;
    Ok(PortableRecoveryExportDto {
        account_id: acct.id.clone(),
        label: acct.label.clone(),
        address: ks.address,
        recovery_code,
        keystore_json,
    })
}

/// Restores a portable `UPOW-REC-v1:` recovery code or `UPOW-WALLET-v1` encrypted JSON into `data_dir`.
/// Never alters existing accounts or the active account on any validation error or duplicate.
pub fn import_portable_wallet_recovery(
    data_dir: &Path,
    code_or_json: &str,
    recovery_passphrase: &str,
    label: &str,
    local_passphrase: Option<String>,
) -> Result<WalletAccountsViewDto, String> {
    if code_or_json.trim().is_empty() {
        return Err("recovery code or backup JSON cannot be empty".into());
    }
    if recovery_passphrase.is_empty() {
        return Err("backup password required".into());
    }
    let rec_pass = SecretBytes::new(recovery_passphrase.as_bytes().to_vec());
    let ks = WalletKeystore::from_recovery_code(code_or_json.trim(), &rec_pass)
        .map_err(|e| format!("recovery verification failed: {e}"))?;
    if ks.network != AddressNetwork::Devnet {
        return Err("network mismatch: only devnet (udv1) accounts can be imported".into());
    }
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut reg = ensure_registry_migrated(data_dir)?;
    let owner_hex = ks.owner.to_hex();
    if reg
        .accounts
        .iter()
        .any(|a| a.address == ks.address || a.owner_hex == owner_hex)
    {
        return Err("wallet account already exists (duplicate import blocked)".into());
    }
    let clean_label = label.trim();
    let final_label = if clean_label.is_empty() {
        format!("Restored {}", reg.accounts.len() + 1)
    } else if clean_label.chars().count() > 48 {
        return Err("account label must contain 1–48 characters".into());
    } else {
        clean_label.to_string()
    };

    let backend = secure_store::available_backend();
    let (save_pass, want_seal) = match local_passphrase.filter(|p| !p.is_empty()) {
        Some(p) => {
            if p.len() < 8 {
                return Err("local password requires at least 8 characters".into());
            }
            (
                SecretBytes::new(p.into_bytes()),
                backend != secure_store::SecureStoreBackend::Unavailable,
            )
        }
        None => {
            if backend == secure_store::SecureStoreBackend::Unavailable {
                return Err("secure OS storage unavailable. Enter a local password of at least 8 characters".into());
            }
            (generate_random_passphrase(), true)
        }
    };

    let (id, ks_name) = if reg.accounts.is_empty() && !default_wallet_path(data_dir).exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let mut aid = new_account_id();
        while reg.accounts.iter().any(|a| a.id == aid)
            || wdir.join(format!("acct_{aid}.wallet.json")).exists()
        {
            aid = new_account_id();
        }
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };
    let wpath = wdir.join(&ks_name);
    ks.save_encrypted_noclobber(&wpath, &save_pass)
        .map_err(|e| format!("could not save restored account: {e}"))?;
    let sealed_ok = if want_seal {
        match secure_store::seal_account_passphrase(&wdir, &id, &save_pass) {
            Ok(_) => true,
            Err(_) => false,
        }
    } else {
        false
    };
    reg.accounts.push(WalletAccountMeta {
        id: id.clone(),
        label: final_label,
        address: ks.address,
        owner_hex,
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
        is_legacy_default: id == "default",
        auto_unlocked: sealed_ok,
    });
    reg.active_account_id = id;
    if let Err(e) = save_registry_atomic(data_dir, &reg) {
        let _ = std::fs::remove_file(&wpath);
        return Err(e);
    }
    list_wallet_accounts(data_dir)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxReorgEvent {
    pub old_block_id: String,
    pub old_height: u64,
    pub detected_at_tip_id: String,
    pub detected_at_tip_height: u64,
    pub outcome_after_reorg: String, // "reverted" | "returned_to_mempool" | "reconfirmed"
    pub detected_at_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedBranchRecord {
    pub block_id: String,
    pub height: u64,
    #[serde(default)]
    pub tip_id: Option<String>,
    #[serde(default)]
    pub branch_block1_id: Option<String>,
    pub archived_at_unix: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackedTxRecord {
    pub txid: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub sender_address: Option<String>,
    #[serde(default)]
    pub recipient: String,
    #[serde(default)]
    pub amount_atomic: String,
    #[serde(default)]
    pub fee_atomic: String,
    #[serde(default)]
    pub burn_atomic: String,
    #[serde(default)]
    pub submitted_at_height: Option<u64>,
    #[serde(default)]
    pub submitted_at_unix: u64,
    #[serde(default)]
    pub submitted_at_unix_ms: Option<u64>,
    #[serde(default)]
    pub node_accepted_unix_ms: Option<u64>,
    #[serde(default)]
    pub first_confirmed_unix_ms: Option<u64>,
    #[serde(default)]
    pub mempool_last_event: Option<String>,
    #[serde(default)]
    pub mempool_last_reason: Option<String>,
    pub status: String, // "pending" | "confirmed" | "reorg_reverted" | "unknown" | "history_unavailable" | "unavailable" | "stale" | "ambiguous_timeout" | "rejected"
    #[serde(default)]
    pub confirmed_block_id: Option<String>,
    #[serde(default)]
    pub confirmed_height: Option<u64>,
    #[serde(default)]
    pub confirmations: u64,
    #[serde(default)]
    pub last_verified_tip_id: Option<String>,
    #[serde(default)]
    pub last_verified_tip_height: Option<u64>,
    #[serde(default)]
    pub last_verified_state_version: Option<u64>,
    #[serde(default)]
    pub last_verified_at_unix: Option<u64>,
    #[serde(default)]
    pub branch_block1_id: Option<String>,
    #[serde(default)]
    pub archived_other_branch: bool,
    #[serde(default)]
    pub archived_branch_records: Vec<ArchivedBranchRecord>,
    #[serde(default)]
    pub reorg_events: Vec<TxReorgEvent>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TxLifecycleDto {
    pub txid: String,
    pub status: String,
    pub confirmations: u64,
    pub block_id: Option<String>,
    pub block_height: Option<u64>,
    pub tip_id: Option<String>,
    pub tip_height: String,
    pub stale: bool,
    #[serde(default)]
    pub archived_other_branch: bool,
    pub reorg_events: Vec<TxReorgEvent>,
    pub message: String,
    #[serde(default)]
    pub submitted_at_unix_ms: Option<u64>,
    #[serde(default)]
    pub node_accepted_unix_ms: Option<u64>,
    #[serde(default)]
    pub first_confirmed_unix_ms: Option<u64>,
    #[serde(default)]
    pub mempool_last_event: Option<String>,
    #[serde(default)]
    pub mempool_last_reason: Option<String>,
}

pub fn tracked_txs_path(data_dir: &Path) -> PathBuf {
    wallets_dir(data_dir).join("tracked_txs.json")
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn load_tracked_txs(data_dir: &Path) -> Vec<TrackedTxRecord> {
    let path = tracked_txs_path(data_dir);
    if !path.is_file() {
        return Vec::new();
    }
    let Ok(raw) = adapter::read_regular_file_capped(&path.to_string_lossy(), 2 * 1024 * 1024)
    else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<TrackedTxRecord>>(&raw).unwrap_or_default()
}

fn save_tracked_txs(data_dir: &Path, items: &[TrackedTxRecord]) -> Result<(), String> {
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let trimmed: Vec<&TrackedTxRecord> = items.iter().take(MAX_TRACKED_TXS).collect();
    let json = serde_json::to_vec_pretty(&trimmed).map_err(|e| e.to_string())?;
    let final_path = tracked_txs_path(data_dir);
    let tmp_path = wdir.join("tracked_txs.json.tmp");
    std::fs::write(&tmp_path, &json).map_err(|e| format!("write tracked txs temp: {e}"))?;
    #[cfg(windows)]
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path).map_err(|e| format!("commit tracked txs: {e}"))?;
    Ok(())
}

pub fn list_tracked_transfers_for_account(
    data_dir: &Path,
    account_id: &str,
) -> Vec<TrackedTxRecord> {
    let reg = ensure_registry_migrated(data_dir).ok();
    let acct_addr = reg
        .as_ref()
        .and_then(|r| r.accounts.iter().find(|a| a.id == account_id))
        .map(|a| a.address.as_str());
    load_tracked_txs(data_dir)
        .into_iter()
        .filter(|tx| match (&tx.account_id, &tx.sender_address) {
            (Some(aid), _) => aid == account_id,
            (None, Some(sa)) => acct_addr == Some(sa.as_str()),
            (None, None) => account_id == "default",
        })
        .collect()
}

pub fn record_submitted_transfer(
    data_dir: &Path,
    plan: &UnsignedTransferPlan,
    res: &SignedSubmitResultDto,
) -> Result<(), String> {
    record_submitted_transfer_for_account(data_dir, None, plan, res)
}

pub fn record_submitted_transfer_for_account(
    data_dir: &Path,
    account_id: Option<&str>,
    plan: &UnsignedTransferPlan,
    res: &SignedSubmitResultDto,
) -> Result<(), String> {
    let Some(ref txid) = res.txid else {
        return Ok(());
    };
    let network = AddressNetwork::parse_name(&plan.network).map_err(|e| e.to_string())?;
    let owner = Hash384::from_hex(&plan.change_owner_hex).map_err(|e| e.to_string())?;
    let sender_address = encode_owner_address(network, &owner).map_err(|e| e.to_string())?;
    let mut items = load_tracked_txs(data_dir);
    if let Some(existing) = items.iter_mut().find(|r| r.txid == *txid) {
        existing.message = res.message.clone();
        if existing.account_id.is_none() {
            existing.account_id = account_id.map(|s| s.to_string());
        }
        if existing.sender_address.is_none() {
            existing.sender_address = Some(sender_address);
        }
        if res.status == "rejected" {
            existing.status = "rejected".into();
        }
        return save_tracked_txs(data_dir, &items);
    }
    let status = match res.status.as_str() {
        "mempool_accepted" => "pending",
        "ambiguous_timeout" => "ambiguous_timeout",
        _ => "rejected",
    };
    let now_ms = unix_now_ms();
    let rec = TrackedTxRecord {
        txid: txid.clone(),
        account_id: account_id.map(|s| s.to_string()),
        sender_address: Some(sender_address),
        recipient: plan.recipient_address.clone(),
        amount_atomic: plan.send_amount.to_string(),
        fee_atomic: plan.fee.to_string(),
        burn_atomic: plan.burn.to_string(),
        submitted_at_height: Some(plan.spend_height.saturating_sub(1)),
        submitted_at_unix: unix_now_secs(),
        submitted_at_unix_ms: Some(now_ms),
        node_accepted_unix_ms: (status == "pending").then_some(now_ms),
        first_confirmed_unix_ms: None,
        mempool_last_event: Some(if status == "pending" {
            "admitted".into()
        } else {
            "rejected".into()
        }),
        mempool_last_reason: Some(res.message.clone()),
        status: status.into(),
        confirmed_block_id: None,
        confirmed_height: None,
        confirmations: 0,
        last_verified_tip_id: None,
        last_verified_tip_height: None,
        last_verified_state_version: None,
        last_verified_at_unix: None,
        branch_block1_id: None,
        archived_other_branch: false,
        archived_branch_records: Vec::new(),
        reorg_events: Vec::new(),
        message: res.message.clone(),
    };
    items.insert(0, rec);
    items.truncate(MAX_TRACKED_TXS);
    save_tracked_txs(data_dir, &items)
}

#[derive(Default)]
pub struct SubmitIdempotencyGuard {
    in_flight: HashSet<String>,
    completed: HashMap<String, SignedSubmitResultDto>,
}

impl SubmitIdempotencyGuard {
    pub fn plan_digest_hex(plan: &UnsignedTransferPlan) -> Result<String, String> {
        let canon = serde_json::to_vec(plan).map_err(|e| e.to_string())?;
        Ok(sha3_384(&canon).to_hex())
    }

    pub fn account_plan_digest_hex(
        account_id: &str,
        plan: &UnsignedTransferPlan,
    ) -> Result<String, String> {
        let plan_dig = Self::plan_digest_hex(plan)?;
        Ok(sha3_384(format!("{account_id}:{plan_dig}").as_bytes()).to_hex())
    }

    pub fn try_begin(&mut self, digest: &str) -> Result<(), Option<SignedSubmitResultDto>> {
        if let Some(prev) = self.completed.get(digest) {
            return Err(Some(prev.clone()));
        }
        if !self.in_flight.insert(digest.to_string()) {
            return Err(None);
        }
        Ok(())
    }

    pub fn finish(&mut self, digest: &str, result: SignedSubmitResultDto) {
        self.in_flight.remove(digest);
        // Never allow auto-retry of accepted or ambiguous timeout transfers.
        if result.status == "mempool_accepted" || result.status == "ambiguous_timeout" {
            self.completed.insert(digest.to_string(), result);
        }
    }

    pub fn abort(&mut self, digest: &str) {
        self.in_flight.remove(digest);
    }
}

pub fn wallets_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("wallets")
}

pub fn default_wallet_path(data_dir: &Path) -> PathBuf {
    wallets_dir(data_dir).join("default.wallet.json")
}

fn read_public_wallet_metadata(path: &Path) -> Result<(String, String), String> {
    let raw = adapter::read_regular_file_capped(&path.to_string_lossy(), 64 * 1024)?;
    let env: EncryptedKeystoreFile =
        serde_json::from_str(&raw).map_err(|_| "invalid wallet keystore JSON".to_string())?;
    if env.magic != KEYSTORE_MAGIC
        || env.format_version != KEYSTORE_FORMAT_VERSION
        || env.network != AddressNetwork::Devnet.hrp_str()
    {
        return Err("incompatible wallet keystore format or network".into());
    }
    Ok((env.address, env.owner_hex))
}

fn generate_random_passphrase() -> SecretBytes {
    // 2 × 24 = 48 CSPRNG bytes hex-encoded via existing `upow-ipc` helper (zero extra deps).
    let combined = format!("{}{}", upow_ipc::generate_ipc_token(), upow_ipc::generate_ipc_token());
    SecretBytes::new(combined.into_bytes())
}

pub fn init_or_load_local_wallet(data_dir: &Path) -> Result<LocalWalletInfoDto, String> {
    let wdir = wallets_dir(data_dir);
    let wpath = default_wallet_path(data_dir);
    let backend = secure_store::available_backend();

    if wpath.exists() {
        let (addr, owner) = read_public_wallet_metadata(&wpath)?;
        let auto_unlocked = secure_store::has_sealed_passphrase(&wdir);
        return Ok(LocalWalletInfoDto {
            exists: true,
            address: Some(addr),
            owner_hex: Some(owner),
            wallet_file: wpath.to_string_lossy().to_string(),
            secure_store_backend: backend.as_str().into(),
            auto_unlocked,
            needs_passphrase_setup: false,
            message: "Existing local wallet loaded".into(),
        });
    }

    if backend == secure_store::SecureStoreBackend::Unavailable {
        return Ok(LocalWalletInfoDto {
            exists: false,
            address: None,
            owner_hex: None,
            wallet_file: wpath.to_string_lossy().to_string(),
            secure_store_backend: backend.as_str().into(),
            auto_unlocked: false,
            needs_passphrase_setup: true,
            message: "Secure OS storage unavailable. Set a wallet password"
                .into(),
        });
    }

    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let pass = generate_random_passphrase();
    let ks = WalletKeystore::generate(AddressNetwork::Devnet).map_err(|e| e.to_string())?;
    ks.save_encrypted_noclobber(&wpath, &pass)
        .map_err(|e| e.to_string())?;
    if let Err(e) = secure_store::seal_passphrase(&wdir, &pass) {
        // Remove the freshly created keystore if sealing failed so we don't leave an unrecoverable file!
        let _ = std::fs::remove_file(&wpath);
        return Err(format!("could not seal wallet passphrase: {e}"));
    }

    Ok(LocalWalletInfoDto {
        exists: true,
        address: Some(ks.address),
        owner_hex: Some(ks.owner.to_hex()),
        wallet_file: wpath.to_string_lossy().to_string(),
        secure_store_backend: backend.as_str().into(),
        auto_unlocked: true,
        needs_passphrase_setup: false,
        message: "Local devnet wallet created using secure OS storage".into(),
    })
}

pub fn create_wallet_with_passphrase(
    data_dir: &Path,
    passphrase: &str,
) -> Result<LocalWalletInfoDto, String> {
    let wdir = wallets_dir(data_dir);
    let wpath = default_wallet_path(data_dir);
    if wpath.exists() {
        return Err("local wallet already exists (no-clobber)".into());
    }
    if passphrase.len() < 8 {
        return Err("passphrase must be at least 8 characters".into());
    }
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let pass = SecretBytes::new(passphrase.as_bytes().to_vec());
    let ks = WalletKeystore::generate(AddressNetwork::Devnet).map_err(|e| e.to_string())?;
    ks.save_encrypted_noclobber(&wpath, &pass)
        .map_err(|e| e.to_string())?;
    let backend = secure_store::available_backend();
    let auto_unlocked = if backend != secure_store::SecureStoreBackend::Unavailable {
        secure_store::seal_passphrase(&wdir, &pass).is_ok()
    } else {
        false
    };
    Ok(LocalWalletInfoDto {
        exists: true,
        address: Some(ks.address),
        owner_hex: Some(ks.owner.to_hex()),
        wallet_file: wpath.to_string_lossy().to_string(),
        secure_store_backend: backend.as_str().into(),
        auto_unlocked,
        needs_passphrase_setup: false,
        message: "Encrypted local devnet wallet created".into(),
    })
}

pub fn import_wallet_keystore(
    data_dir: &Path,
    src_path: &str,
    passphrase: &str,
) -> Result<LocalWalletInfoDto, String> {
    let wdir = wallets_dir(data_dir);
    let wpath = default_wallet_path(data_dir);
    if wpath.exists() {
        return Err("local wallet already exists; backup and remove manually before importing".into());
    }
    let _ = adapter::read_regular_file_capped(src_path, 64 * 1024)?;
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let pass = SecretBytes::new(passphrase.as_bytes().to_vec());
    let ks = restore_keystore_noclobber(Path::new(src_path.trim()), &wpath, &pass)
        .map_err(|e| e.to_string())?;
    let backend = secure_store::available_backend();
    let auto_unlocked = if backend != secure_store::SecureStoreBackend::Unavailable {
        secure_store::seal_passphrase(&wdir, &pass).is_ok()
    } else {
        false
    };
    Ok(LocalWalletInfoDto {
        exists: true,
        address: Some(ks.address),
        owner_hex: Some(ks.owner.to_hex()),
        wallet_file: wpath.to_string_lossy().to_string(),
        secure_store_backend: backend.as_str().into(),
        auto_unlocked,
        needs_passphrase_setup: false,
        message: "Wallet backup verified and imported".into(),
    })
}

pub fn backup_local_wallet(data_dir: &Path, out_path: &str) -> Result<String, String> {
    let wpath = default_wallet_path(data_dir);
    if !wpath.is_file() {
        return Err("no local wallet found to back up".into());
    }
    let dst = PathBuf::from(out_path.trim());
    backup_keystore_noclobber(&wpath, &dst).map_err(|e| e.to_string())?;
    Ok(dst.to_string_lossy().to_string())
}

pub async fn estimate_transfer_fee(
    cfg: &ConnectionConfig,
    has_change: bool,
) -> Result<FeeEstimateDto, String> {
    let est_bytes = if has_change {
        TX_BYTES_1IN_2OUT
    } else {
        TX_BYTES_1IN_1OUT
    };
    let (code, body) = adapter::http_loopback_get(cfg.api_addr, "/v1/mempool/status", Duration::from_secs(3)).await?;
    if code == 200 {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            let num = v["min_fee_per_byte_num"].as_u64().unwrap_or(0);
            let den = v["min_fee_per_byte_den"].as_u64().unwrap_or(1).max(1);
            if num > 0 {
                let prod = u128::from(est_bytes).saturating_mul(u128::from(num));
                let ceil = (prod + u128::from(den) - 1) / u128::from(den);
                return Ok(FeeEstimateDto {
                    fee_atomic: ceil.to_string(),
                    fee_per_byte_num: num.to_string(),
                    fee_per_byte_den: den.to_string(),
                    estimated_tx_bytes: est_bytes,
                    source: "node_mempool_policy".into(),
                    note: "Based on node relay fee policy and estimated wire size".into(),
                });
            }
        }
    }
    Ok(FeeEstimateDto {
        fee_atomic: DEFAULT_DEVNET_FEE_ATOMIC.to_string(),
        fee_per_byte_num: "0".into(),
        fee_per_byte_den: "1".into(),
        estimated_tx_bytes: est_bytes,
        source: "devnet_default".into(),
        note: "Mempool fee floor is zero. Using the suggested devnet fee, payable to the miner. Inclusion is not guaranteed.".into(),
    })
}

#[allow(dead_code)]
pub async fn sign_and_submit_bound_plan(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    plan: &UnsignedTransferPlan,
    optional_passphrase: Option<String>,
) -> Result<SignedSubmitResultDto, String> {
    let aid = active_account_id(data_dir);
    sign_and_submit_bound_plan_for_account(data_dir, cfg, &aid, plan, optional_passphrase).await
}

pub fn load_verified_account_keystore(
    data_dir: &Path,
    account_id: &str,
    plan: &UnsignedTransferPlan,
    optional_passphrase: Option<String>,
) -> Result<WalletKeystore, String> {
    let reg = ensure_registry_migrated(data_dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id)
        .ok_or_else(|| format!("unknown account ID: {account_id}"))?;
    if acct.owner_hex != plan.change_owner_hex
        || !plan.inputs.iter().all(|i| i.owner_hex == acct.owner_hex)
    {
        return Err(
            "selected account differs from draft sender. Cancel and prepare again"
                .into(),
        );
    }
    let wdir = wallets_dir(data_dir);
    let wpath = wdir.join(&acct.keystore_file);
    if !wpath.is_file() {
        return Err("local wallet file not found".into());
    }
    let pass: SecretBytes = match optional_passphrase.filter(|p| !p.is_empty()) {
        Some(p) => SecretBytes::new(p.into_bytes()),
        None => secure_store::unseal_account_passphrase(&wdir, account_id)
            .map_err(|_| "password required to unlock wallet".to_string())?,
    };
    WalletKeystore::load_encrypted(&wpath, &pass).map_err(|e| e.to_string())
}

pub async fn sign_and_submit_bound_plan_for_account(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    plan: &UnsignedTransferPlan,
    optional_passphrase: Option<String>,
) -> Result<SignedSubmitResultDto, String> {
    let ks = load_verified_account_keystore(data_dir, account_id, plan, optional_passphrase)?;
    let pkt = sign_transfer_plan(ks.keypair(), plan).map_err(|e| e.to_string())?;
    let pkt_json = serde_json::to_string(&pkt).map_err(|e| e.to_string())?;
    let (tx_bytes, tid, wid) = adapter::verify_signed_packet_against_plan(&pkt_json, plan)?;
    let res = adapter::submit_verified_tx_bytes(cfg, tx_bytes, tid, wid).await?;
    let _ = record_submitted_transfer_for_account(data_dir, Some(account_id), plan, &res);
    Ok(res)
}

#[derive(Deserialize)]
struct NodeTxStatusResp {
    status: String,
    #[serde(default)]
    block_id: Option<String>,
    #[serde(default)]
    block_height: Option<u64>,
    #[serde(default)]
    confirmations: u64,
    #[serde(default)]
    in_mempool: bool,
    #[serde(default)]
    hint_block_on_active_chain: Option<bool>,
    tip_id: String,
    tip_height: u64,
    state_version: u64,
    #[serde(default)]
    mempool_admitted_unix_ms: Option<u64>,
    #[serde(default)]
    mempool_last_event: Option<String>,
    #[serde(default)]
    mempool_last_reason: Option<String>,
}

fn build_tx_status_path(txid: &str, rec: &TrackedTxRecord) -> String {
    let mut params = Vec::new();
    if let Some(ref bid) = rec.confirmed_block_id {
        params.push(format!("hint_block_id={bid}"));
    }
    if let Some(h) = rec.confirmed_height {
        params.push(format!("hint_height={h}"));
    }
    if let Some(sh) = rec.submitted_at_height {
        params.push(format!("since_height={sh}"));
    }
    if params.is_empty() {
        format!("/v1/tx/{txid}/status")
    } else {
        format!("/v1/tx/{txid}/status?{}", params.join("&"))
    }
}

fn record_to_dto(rec: &TrackedTxRecord, stale: bool) -> TxLifecycleDto {
    TxLifecycleDto {
        txid: rec.txid.clone(),
        status: if stale && rec.last_verified_tip_id.is_some() {
            "stale".into()
        } else {
            rec.status.clone()
        },
        confirmations: rec.confirmations,
        block_id: rec.confirmed_block_id.clone(),
        block_height: rec.confirmed_height,
        tip_id: rec.last_verified_tip_id.clone(),
        tip_height: rec
            .last_verified_tip_height
            .map(|h| h.to_string())
            .unwrap_or_else(|| "0".into()),
        stale,
        archived_other_branch: rec.archived_other_branch,
        reorg_events: rec.reorg_events.clone(),
        message: rec.message.clone(),
        submitted_at_unix_ms: rec.submitted_at_unix_ms,
        node_accepted_unix_ms: rec.node_accepted_unix_ms,
        first_confirmed_unix_ms: rec.first_confirmed_unix_ms,
        mempool_last_event: rec.mempool_last_event.clone(),
        mempool_last_reason: rec.mempool_last_reason.clone(),
    }
}

fn is_consistent_snapshot(resp: &NodeTxStatusResp, prev_state_version: Option<u64>) -> bool {
    if let Some(bh) = resp.block_height {
        if bh > resp.tip_height {
            return false;
        }
    }
    if let Some(prev_sv) = prev_state_version {
        if resp.state_version < prev_sv {
            return false;
        }
    }
    true
}

async fn fetch_active_header_block_id(cfg: &ConnectionConfig, height: u64) -> Option<String> {
    let (code, body) = adapter::http_loopback_get(
        cfg.api_addr,
        &format!("/v1/headers/{height}"),
        Duration::from_secs(3),
    )
    .await
    .ok()?;
    if code != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    v["block_id"].as_str().map(|s| s.to_string())
}

fn archive_existing_branch_record(rec: &mut TrackedTxRecord, now: u64) {
    if let (Some(old_bid), Some(old_h)) = (rec.confirmed_block_id.take(), rec.confirmed_height.take()) {
        let already = rec
            .archived_branch_records
            .iter()
            .any(|a| a.block_id == old_bid && a.height == old_h);
        if !already {
            rec.archived_branch_records.push(ArchivedBranchRecord {
                block_id: old_bid,
                height: old_h,
                tip_id: rec.last_verified_tip_id.clone(),
                branch_block1_id: rec.branch_block1_id.clone(),
                archived_at_unix: now,
            });
        }
    }
    rec.confirmations = 0;
}

/// Checks whether a tracked record belongs to a different chain branch (e.g. a prior pilot
/// restarted with the same ChainID and genesis).
async fn is_record_from_different_branch(
    cfg: &ConnectionConfig,
    rec: &TrackedTxRecord,
    current_block1: Option<&str>,
) -> bool {
    if let (Some(ref rec_b1), Some(cur_b1)) = (&rec.branch_block1_id, current_block1) {
        if rec_b1 != cur_b1 {
            return true;
        }
    }
    if let (Some(ref conf_bid), Some(conf_h)) = (&rec.confirmed_block_id, rec.confirmed_height) {
        if conf_h >= 1 {
            if let Some(cur_at_h) = fetch_active_header_block_id(cfg, conf_h).await {
                if cur_at_h != *conf_bid && rec.branch_block1_id.is_none() {
                    return true;
                }
            }
        }
    }
    false
}

/// Reconciles stored `tracked_txs.json` records against the connected node's active branch
/// WITHOUT deleting old-pilot records.
pub async fn reconcile_tracked_transfers(
    data_dir: &Path,
    cfg: &ConnectionConfig,
) -> Result<(), String> {
    let items = load_tracked_txs(data_dir);
    if items.is_empty() {
        return Ok(());
    }
    let current_block1 = fetch_active_header_block_id(cfg, 1).await;
    for rec in &items {
        let diff = is_record_from_different_branch(cfg, rec, current_block1.as_deref()).await;
        if diff || rec.branch_block1_id.is_none() {
            let _ = check_tx_lifecycle_inner(data_dir, cfg, &rec.txid, current_block1.clone(), diff).await;
        }
    }
    Ok(())
}

/// Checks transaction lifecycle strictly via `GET /v1/tx/{txid}/status` using the active
/// chain's `block_id` / `txid` relation (NEVER via unspent `vout=0` UTXO existence!).
pub async fn check_tx_lifecycle(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    txid: &str,
) -> Result<TxLifecycleDto, String> {
    check_tx_lifecycle_inner(data_dir, cfg, txid, None, false).await
}

async fn check_tx_lifecycle_inner(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    txid: &str,
    known_block1: Option<String>,
    force_different_branch: bool,
) -> Result<TxLifecycleDto, String> {
    let clean = txid.trim().to_ascii_lowercase();
    if clean.len() != 96 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("txid must be 96 hex chars".into());
    }

    let mut items = load_tracked_txs(data_dir);
    let idx = if let Some(pos) = items.iter().position(|r| r.txid == clean) {
        pos
    } else {
        items.insert(
            0,
            TrackedTxRecord {
                txid: clean.clone(),
                account_id: None,
                sender_address: None,
                recipient: String::new(),
                amount_atomic: "0".into(),
                fee_atomic: "0".into(),
                burn_atomic: "0".into(),
                submitted_at_height: None,
                submitted_at_unix: unix_now_secs(),
                submitted_at_unix_ms: None,
                node_accepted_unix_ms: None,
                first_confirmed_unix_ms: None,
                mempool_last_event: None,
                mempool_last_reason: None,
                status: "unknown".into(),
                confirmed_block_id: None,
                confirmed_height: None,
                confirmations: 0,
                last_verified_tip_id: None,
                last_verified_tip_height: None,
                last_verified_state_version: None,
                last_verified_at_unix: None,
                branch_block1_id: None,
                archived_other_branch: false,
                archived_branch_records: Vec::new(),
                reorg_events: Vec::new(),
                message: "Awaiting verification".into(),
            },
        );
        items.truncate(MAX_TRACKED_TXS);
        0
    };

    let (current_block1, different_branch) = if force_different_branch {
        (known_block1, true)
    } else if items[idx].branch_block1_id.is_some() {
        let cb1 = match known_block1 {
            Some(b) => Some(b),
            None => fetch_active_header_block_id(cfg, 1).await,
        };
        let diff = is_record_from_different_branch(cfg, &items[idx], cb1.as_deref()).await;
        (cb1, diff)
    } else {
        (known_block1, false)
    };
    let path = if different_branch {
        // Query without stale hint_block_id / hint_height / since_height from the old pilot branch.
        format!("/v1/tx/{clean}/status")
    } else {
        build_tx_status_path(&clean, &items[idx])
    };
    let prev_sv = if different_branch {
        None
    } else {
        items[idx].last_verified_state_version
    };
    let mut parsed_opt: Option<NodeTxStatusResp> = None;
    let mut last_err_msg: Option<String> = None;

    for attempt in 0..2 {
        match adapter::http_loopback_get(cfg.api_addr, &path, Duration::from_secs(4)).await {
            Ok((200, body)) => match serde_json::from_str::<NodeTxStatusResp>(&body) {
                Ok(resp) => {
                    if is_consistent_snapshot(&resp, prev_sv) {
                        parsed_opt = Some(resp);
                        break;
                    }
                    last_err_msg = Some("Chain tip changed during the read. Refreshed data.".into());
                    if attempt == 1 {
                        break;
                    }
                }
                Err(e) => {
                    last_err_msg = Some(format!("Invalid API response: {e}"));
                    break;
                }
            },
            Ok((code, _)) => {
                // HTTP 404/429/503/504 and other errors are NEVER reorg!
                last_err_msg = Some(format!(
                    "Transaction status unavailable (HTTP {code}). No reorg inferred."
                ));
                break;
            }
            Err(e) => {
                last_err_msg = Some(format!("Node unreachable ({e}). No reorg inferred."));
                break;
            }
        }
    }

    let rec = &mut items[idx];
    let Some(resp) = parsed_opt else {
        let msg = last_err_msg.unwrap_or_else(|| "Transaction status unavailable".into());
        if rec.last_verified_tip_id.is_some() {
            rec.message = format!("{msg} (last verified status preserved)");
            let dto = record_to_dto(rec, true);
            let _ = save_tracked_txs(data_dir, &items);
            return Ok(dto);
        } else {
            rec.status = "unavailable".into();
            rec.message = msg;
            let dto = record_to_dto(rec, false);
            let _ = save_tracked_txs(data_dir, &items);
            return Ok(dto);
        }
    };

    let now = unix_now_secs();
    let now_ms = unix_now_ms();
    if different_branch {
        // Preserve old-pilot confirmation details without deleting the record or mislabeling as same-branch reorg.
        archive_existing_branch_record(rec, now);
        rec.branch_block1_id = current_block1.clone();
        match resp.status.as_str() {
            "confirmed" => {
                rec.archived_other_branch = false;
                rec.confirmed_block_id = resp.block_id.clone();
                rec.confirmed_height = resp.block_height;
                rec.confirmations = resp.confirmations;
                rec.status = "confirmed".into();
                rec.first_confirmed_unix_ms = Some(now_ms);
                rec.message = format!(
                    "Confirmed on current branch ({} confirmations, height {}). Previous branch record archived.",
                    resp.confirmations,
                    resp.block_height.unwrap_or(resp.tip_height)
                );
            }
            "pending" => {
                rec.archived_other_branch = false;
                rec.status = "pending".into();
                rec.message = "Pending in current mempool. Previous branch record archived.".into();
            }
            _ => {
                rec.archived_other_branch = true;
                rec.status = "unknown".into();
                rec.message =
                    "Prior network or branch record preserved separately from active history".into();
            }
        }
        rec.last_verified_tip_id = Some(resp.tip_id);
        rec.last_verified_tip_height = Some(resp.tip_height);
        rec.last_verified_state_version = Some(resp.state_version);
        rec.last_verified_at_unix = Some(now);
        let dto = record_to_dto(rec, false);
        save_tracked_txs(data_dir, &items)?;
        return Ok(dto);
    }
    if rec.branch_block1_id.is_none() && current_block1.is_some() {
        rec.branch_block1_id = current_block1;
    }
    if let Some(adm_ms) = resp.mempool_admitted_unix_ms {
        rec.node_accepted_unix_ms.get_or_insert(adm_ms);
    }
    if resp.mempool_last_event.is_some() {
        rec.mempool_last_event = resp.mempool_last_event.clone();
    }
    if resp.mempool_last_reason.is_some() {
        rec.mempool_last_reason = resp.mempool_last_reason.clone();
    }
    let old_confirmed = match (&rec.confirmed_block_id, rec.confirmed_height) {
        (Some(bid), Some(h)) => Some((bid.clone(), h)),
        _ => None,
    };

    match resp.status.as_str() {
        "confirmed" => {
            if rec.first_confirmed_unix_ms.is_none() {
                rec.first_confirmed_unix_ms = Some(now_ms);
            }
            let Some(new_bid) = resp.block_id.clone() else {
                rec.message = "Missing block_id in node response. Last status preserved.".into();
                let dto = record_to_dto(rec, true);
                let _ = save_tracked_txs(data_dir, &items);
                return Ok(dto);
            };
            let new_h = resp.block_height.unwrap_or(resp.tip_height);
            if let Some((old_bid, old_h)) = old_confirmed {
                if old_bid != new_bid {
                    rec.reorg_events.push(TxReorgEvent {
                        old_block_id: old_bid,
                        old_height: old_h,
                        detected_at_tip_id: resp.tip_id.clone(),
                        detected_at_tip_height: resp.tip_height,
                        outcome_after_reorg: "reconfirmed".into(),
                        detected_at_unix: now,
                    });
                    rec.message = format!(
                        "Confirmed again after reorg ({} confirmations, height {new_h})",
                        resp.confirmations
                    );
                } else {
                    rec.message = format!("Confirmed on active chain ({} confirmations)", resp.confirmations);
                }
            } else {
                rec.message = format!("Included on active chain ({} confirmations)", resp.confirmations);
            }
            rec.status = "confirmed".into();
            rec.confirmed_block_id = Some(new_bid);
            rec.confirmed_height = Some(new_h);
            rec.confirmations = resp.confirmations;
        }
        "pending" => {
            if let Some((old_bid, old_h)) = old_confirmed {
                if resp.hint_block_on_active_chain == Some(false) {
                    rec.reorg_events.push(TxReorgEvent {
                        old_block_id: old_bid,
                        old_height: old_h,
                        detected_at_tip_id: resp.tip_id.clone(),
                        detected_at_tip_height: resp.tip_height,
                        outcome_after_reorg: "returned_to_mempool".into(),
                        detected_at_unix: now,
                    });
                    rec.status = "pending".into();
                    rec.confirmed_block_id = None;
                    rec.confirmed_height = None;
                    rec.confirmations = 0;
                    rec.message = "Returned to mempool after reorg (pending)".into();
                } else {
                    rec.message = "Inconsistent tip response. Previous confirmation preserved.".into();
                    let dto = record_to_dto(rec, true);
                    let _ = save_tracked_txs(data_dir, &items);
                    return Ok(dto);
                }
            } else {
                rec.status = "pending".into();
                rec.confirmations = 0;
                rec.message = if resp.in_mempool {
                    "Pending in mempool (awaiting inclusion)".into()
                } else {
                    "Awaiting confirmation".into()
                };
            }
        }
        "history_unavailable" => {
            rec.status = "history_unavailable".into();
            rec.message = "Block history pruned locally. No reorg inferred.".into();
        }
        "unknown" => {
            if let Some((old_bid, old_h)) = old_confirmed {
                if resp.hint_block_on_active_chain == Some(false) {
                    rec.reorg_events.push(TxReorgEvent {
                        old_block_id: old_bid,
                        old_height: old_h,
                        detected_at_tip_id: resp.tip_id.clone(),
                        detected_at_tip_height: resp.tip_height,
                        outcome_after_reorg: "reverted".into(),
                        detected_at_unix: now,
                    });
                    rec.status = "reorg_reverted".into();
                    rec.confirmed_block_id = None;
                    rec.confirmed_height = None;
                    rec.confirmations = 0;
                    rec.message =
                        "Previous block left the active chain. Reorg reverted this transaction.".into();
                } else {
                    rec.message = "Inconsistent branch response. Previous confirmation preserved.".into();
                    let dto = record_to_dto(rec, true);
                    let _ = save_tracked_txs(data_dir, &items);
                    return Ok(dto);
                }
            } else {
                rec.status = "unknown".into();
                rec.confirmations = 0;
                rec.message =
                    "Transaction absent from active chain and mempool (dropped or never admitted)".into();
            }
        }
        _ => {
            rec.message = "Unknown transaction status. Last status preserved.".into();
            let dto = record_to_dto(rec, true);
            let _ = save_tracked_txs(data_dir, &items);
            return Ok(dto);
        }
    }

    rec.last_verified_tip_id = Some(resp.tip_id);
    rec.last_verified_tip_height = Some(resp.tip_height);
    rec.last_verified_state_version = Some(resp.state_version);
    rec.last_verified_at_unix = Some(now);

    let dto = record_to_dto(rec, false);
    save_tracked_txs(data_dir, &items)?;
    Ok(dto)
}

#[cfg(test)]
mod tests {
    use super::*;
    use upow_consensus::UtxoRecord;
    use upow_primitives::{Hash256, Hash384, OutPoint, DEVNET_CHAIN_ID_BYTES};
    use upow_wallet::{encode_owner_address, prepare_transfer_plan};

    #[test]
    fn first_launch_single_wallet_persists_and_idempotency_blocks_double_submit() {
        let dir = tempfile::tempdir().unwrap();
        let w1 = create_wallet_with_passphrase(dir.path(), "test-pass-1234").unwrap();
        assert!(w1.exists);
        let addr1 = w1.address.clone().unwrap();
        assert!(addr1.starts_with("udv1"));

        // Re-running init_or_load MUST return the exact same address without overwriting.
        let w2 = init_or_load_local_wallet(dir.path()).unwrap();
        assert_eq!(w2.address.as_deref(), Some(addr1.as_str()));

        // CLI-compatible backup roundtrip
        let bak_path = dir.path().join("backup.wallet.json");
        backup_local_wallet(dir.path(), &bak_path.to_string_lossy()).unwrap();
        let loaded = WalletKeystore::load_encrypted(&bak_path, b"test-pass-1234").unwrap();
        assert_eq!(loaded.address, addr1);

        // Idempotency guard test
        let rec_owner = Hash384([0x22; 48]);
        let rec_addr = encode_owner_address(AddressNetwork::Devnet, &rec_owner).unwrap();
        let sender_owner = Hash384::from_hex(&w1.owner_hex.unwrap()).unwrap();
        let utxos = vec![(
            OutPoint {
                txid: Hash384([0x11; 48]),
                output_index: 0,
            },
            UtxoRecord {
                amount: 10_000_000,
                owner: sender_owner,
                created_height: 1,
                is_coinbase: true,
            },
        )];
        let plan = prepare_transfer_plan(
            AddressNetwork::Devnet,
            Hash256(DEVNET_CHAIN_ID_BYTES),
            200,
            &utxos,
            sender_owner,
            &rec_addr,
            5_000_000,
            100_000,
            0,
        )
        .unwrap();
        assert_eq!(plan.burn, 0);

        let digest = SubmitIdempotencyGuard::plan_digest_hex(&plan).unwrap();
        let mut guard = SubmitIdempotencyGuard::default();
        assert!(guard.try_begin(&digest).is_ok());
        // Duplicate click while in flight is blocked!
        assert!(matches!(guard.try_begin(&digest), Err(None)));
        guard.finish(
            &digest,
            SignedSubmitResultDto {
                status: "ambiguous_timeout".into(),
                txid: Some("a".repeat(96)),
                witness_id: Some("b".repeat(96)),
                message: "timeout".into(),
            },
        );
        // Retry after ambiguous timeout returns cached outcome instead of resubmitting!
        assert!(matches!(
            guard.try_begin(&digest),
            Err(Some(r)) if r.status == "ambiguous_timeout"
        ));
    }

    async fn spawn_mock_api(
        responses: Vec<(u16, String)>,
    ) -> (
        ConnectionConfig,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut paths = Vec::new();
            for (code, body) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                assert!(
                    path.starts_with("/v1/tx/"),
                    "wallet MUST NOT query /v1/utxo for tx confirmation: {path}"
                );
                paths.push(path);
                let resp = format!(
                    "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
            paths
        });
        let cfg = ConnectionConfig {
            api_addr: addr,
            bearer_token: None,
            miner_ctrl_endpoint: None,
            miner_ctrl_token: None,
        };
        (cfg, handle)
    }

    #[tokio::test]
    async fn tx_lifecycle_handles_all_9_phase88_scenarios() {
        let dir = tempfile::tempdir().unwrap();
        let tx1 = "a".repeat(96);
        let tx2 = "b".repeat(96);
        let tx3 = "c".repeat(96);
        let tx4 = "d".repeat(96);
        let b1 = "1".repeat(96);
        let b2 = "2".repeat(96);
        let tip1 = "f".repeat(96);

        let responses = vec![
            // 1. First confirmation at height 10 in block b1
            (200, serde_json::json!({
                "txid": tx1, "status": "confirmed", "block_id": b1, "block_height": 10,
                "confirmations": 1, "in_mempool": false, "hint_block_on_active_chain": null,
                "tip_id": tip1, "tip_height": 10, "state_version": 10
            }).to_string()),
            // 2. Recipient spent vout=0, height advanced to 15 -> MUST stay confirmed in b1!
            (200, serde_json::json!({
                "txid": tx1, "status": "confirmed", "block_id": b1, "block_height": 10,
                "confirmations": 6, "in_mempool": false, "hint_block_on_active_chain": true,
                "tip_id": tip1, "tip_height": 15, "state_version": 15
            }).to_string()),
            // 3. Same height 10, DIFFERENT block_id b2 -> reconfirmed + reorg event recorded
            (200, serde_json::json!({
                "txid": tx1, "status": "confirmed", "block_id": b2, "block_height": 10,
                "confirmations": 7, "in_mempool": false, "hint_block_on_active_chain": false,
                "tip_id": tip1, "tip_height": 16, "state_version": 16
            }).to_string()),
            // 4. Reorg reverted (old b2 no longer on active chain, not in mempool)
            (200, serde_json::json!({
                "txid": tx1, "status": "unknown", "block_id": null, "block_height": null,
                "confirmations": 0, "in_mempool": false, "hint_block_on_active_chain": false,
                "tip_id": tip1, "tip_height": 17, "state_version": 17
            }).to_string()),
            // 5. Transient HTTP errors (404, 429, 503, 504) MUST NOT mark reorg_reverted
            (404, r#"{"error":"not_found"}"#.to_string()),
            (429, r#"{"error":"busy"}"#.to_string()),
            (503, r#"{"error":"not_ready"}"#.to_string()),
            (504, r#"{"error":"timeout"}"#.to_string()),
            // 6. Pruned history -> history_unavailable (NOT reorg_reverted)
            (200, serde_json::json!({
                "txid": tx1, "status": "history_unavailable", "block_id": null, "block_height": null,
                "confirmations": 0, "in_mempool": false, "hint_block_on_active_chain": null,
                "tip_id": tip1, "tip_height": 600, "state_version": 600
            }).to_string()),
            // 7. Spend before first poll (tx2 already confirmed even though vout=0 is gone)
            (200, serde_json::json!({
                "txid": tx2, "status": "confirmed", "block_id": b1, "block_height": 12,
                "confirmations": 4, "in_mempool": false, "hint_block_on_active_chain": null,
                "tip_id": tip1, "tip_height": 15, "state_version": 15
            }).to_string()),
            // 8. Pending tx dropped from mempool -> unknown (NOT reorg_reverted)
            (200, serde_json::json!({
                "txid": tx3, "status": "pending", "block_id": null, "block_height": null,
                "confirmations": 0, "in_mempool": true, "hint_block_on_active_chain": null,
                "tip_id": tip1, "tip_height": 15, "state_version": 15
            }).to_string()),
            (200, serde_json::json!({
                "txid": tx3, "status": "unknown", "block_id": null, "block_height": null,
                "confirmations": 0, "in_mempool": false, "hint_block_on_active_chain": null,
                "tip_id": tip1, "tip_height": 16, "state_version": 16
            }).to_string()),
            // 9. Unverified tx hitting HTTP 503 -> unavailable (NOT reorg_reverted)
            (503, r#"{"error":"not_ready"}"#.to_string()),
        ];

        let (cfg, server) = spawn_mock_api(responses).await;

        let r1 = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
        assert_eq!(r1.status, "confirmed");
        assert_eq!(r1.block_id.as_deref(), Some(b1.as_str()));
        assert_eq!(r1.confirmations, 1);

        let r2 = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
        assert_eq!(r2.status, "confirmed");
        assert_eq!(r2.confirmations, 6);
        assert!(r2.reorg_events.is_empty());

        let r3 = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
        assert_eq!(r3.status, "confirmed");
        assert_eq!(r3.block_id.as_deref(), Some(b2.as_str()));
        assert_eq!(r3.reorg_events.len(), 1);
        assert_eq!(r3.reorg_events[0].outcome_after_reorg, "reconfirmed");

        let r4 = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
        assert_eq!(r4.status, "reorg_reverted");
        assert_eq!(r4.reorg_events.len(), 2);
        assert_eq!(r4.reorg_events[1].outcome_after_reorg, "reverted");

        // Reload journal from disk (restart persistence check)
        let persisted = load_tracked_txs(dir.path());
        assert_eq!(persisted.iter().find(|x| x.txid == tx1).unwrap().reorg_events.len(), 2);

        // Transient HTTP errors on previously verified tx -> stale, NEVER new reorg event
        for _ in 0..4 {
            let rs = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
            assert_eq!(rs.status, "stale");
            assert!(rs.stale);
            assert_eq!(rs.reorg_events.len(), 2);
        }

        let rp = check_tx_lifecycle(dir.path(), &cfg, &tx1).await.unwrap();
        assert_eq!(rp.status, "history_unavailable");
        assert_eq!(rp.reorg_events.len(), 2);

        let r_tx2 = check_tx_lifecycle(dir.path(), &cfg, &tx2).await.unwrap();
        assert_eq!(r_tx2.status, "confirmed");
        assert_eq!(r_tx2.confirmations, 4);

        let r_tx3_a = check_tx_lifecycle(dir.path(), &cfg, &tx3).await.unwrap();
        assert_eq!(r_tx3_a.status, "pending");
        let r_tx3_b = check_tx_lifecycle(dir.path(), &cfg, &tx3).await.unwrap();
        assert_eq!(r_tx3_b.status, "unknown");
        assert!(r_tx3_b.reorg_events.is_empty());

        let r_tx4 = check_tx_lifecycle(dir.path(), &cfg, &tx4).await.unwrap();
        assert_eq!(r_tx4.status, "unavailable");
        assert!(r_tx4.reorg_events.is_empty());

        let paths = server.await.unwrap();
        assert!(paths[1].contains(&format!("hint_block_id={b1}")));
    }

    #[test]
    fn multi_account_migration_isolation_import_guards_and_cross_sign_block() {
        let dir = tempfile::tempdir().unwrap();
        // 1. Legacy single wallet created first (no accounts.json yet).
        let legacy = create_wallet_with_passphrase(dir.path(), "legacy-pass-1").unwrap();
        let legacy_addr = legacy.address.clone().unwrap();
        let legacy_owner = Hash384::from_hex(&legacy.owner_hex.clone().unwrap()).unwrap();

        // 2. First list migrates legacy wallet idempotently without overwriting or decrypting.
        let v1 = list_wallet_accounts(dir.path()).unwrap();
        assert_eq!(v1.accounts.len(), 1);
        assert_eq!(v1.active_account_id, "default");
        assert_eq!(v1.accounts[0].address, legacy_addr);
        assert!(v1.accounts[0].is_legacy_default);

        // Re-running migration never duplicates.
        let v1b = list_wallet_accounts(dir.path()).unwrap();
        assert_eq!(v1b.accounts.len(), 1);

        // 3. Create second independent account (different address, separate UPOW-WALLET-v1 keystore).
        let v2 = create_wallet_account(dir.path(), "Savings", Some("acct-two-pass-99".into())).unwrap();
        assert_eq!(v2.accounts.len(), 2);
        let acct2_id = v2.active_account_id.clone();
        assert_ne!(acct2_id, "default");
        let acct2_addr = v2.accounts.iter().find(|a| a.id == acct2_id).unwrap().address.clone();
        assert_ne!(acct2_addr, legacy_addr);

        // 4. Rename updates metadata only and persists across reload.
        let v3 = rename_wallet_account(dir.path(), &acct2_id, "Pilot savings").unwrap();
        assert_eq!(
            v3.accounts.iter().find(|a| a.id == acct2_id).unwrap().label,
            "Pilot savings"
        );

        // 5. Encrypted backup & duplicate / corrupt / wrong-passphrase import guards.
        let bak_path = dir.path().join("acct2.bak.json");
        backup_wallet_account(dir.path(), &acct2_id, &bak_path.to_string_lossy()).unwrap();
        assert!(import_wallet_account(dir.path(), &bak_path.to_string_lossy(), "acct-two-pass-99", "Dup").is_err());

        let bad_file = dir.path().join("corrupt.json");
        std::fs::write(&bad_file, "{bad json").unwrap();
        assert!(import_wallet_account(dir.path(), &bad_file.to_string_lossy(), "pw123456", "Bad").is_err());

        let other_dir = tempfile::tempdir().unwrap();
        assert!(import_wallet_account(other_dir.path(), &bak_path.to_string_lossy(), "wrong-pass", "Wrong").is_err());
        let imported = import_wallet_account(other_dir.path(), &bak_path.to_string_lossy(), "acct-two-pass-99", "Restored").unwrap();
        assert_eq!(imported.accounts[0].address, acct2_addr);

        // 6. Cross-account plan signing MUST be rejected!
        let utxos = vec![(
            OutPoint { txid: Hash384([0x33; 48]), output_index: 0 },
            UtxoRecord { amount: 10_000_000, owner: legacy_owner, created_height: 1, is_coinbase: true },
        )];
        let plan_for_legacy = prepare_transfer_plan(
            AddressNetwork::Devnet,
            Hash256(DEVNET_CHAIN_ID_BYTES),
            200,
            &utxos,
            legacy_owner,
            &acct2_addr,
            1_000_000,
            100_000,
            0,
        )
        .unwrap();
        assert!(load_verified_account_keystore(dir.path(), &acct2_id, &plan_for_legacy, Some("acct-two-pass-99".into())).is_err());
        assert!(load_verified_account_keystore(dir.path(), "default", &plan_for_legacy, Some("legacy-pass-1".into())).is_ok());

        // 7. Per-account tx tracking isolation.
        let _ = record_submitted_transfer_for_account(
            dir.path(),
            Some("default"),
            &plan_for_legacy,
            &SignedSubmitResultDto {
                status: "mempool_accepted".into(),
                txid: Some("e".repeat(96)),
                witness_id: Some("f".repeat(96)),
                message: "ok".into(),
            },
        );
        assert_eq!(list_tracked_transfers_for_account(dir.path(), "default").len(), 1);
        assert_eq!(list_tracked_transfers_for_account(dir.path(), &acct2_id).len(), 0);

        let acct2_owner = upow_wallet::decode_owner_address(AddressNetwork::Devnet, &acct2_addr)
            .unwrap();
        let mut offline_plan = plan_for_legacy.clone();
        offline_plan.change_owner_hex = acct2_owner.to_hex();
        offline_plan.inputs[0].owner_hex = offline_plan.change_owner_hex.clone();
        record_submitted_transfer(
            dir.path(),
            &offline_plan,
            &SignedSubmitResultDto {
                status: "mempool_accepted".into(),
                txid: Some("a".repeat(96)),
                witness_id: None,
                message: "offline submission".into(),
            },
        )
        .unwrap();
        assert_eq!(list_tracked_transfers_for_account(dir.path(), "default").len(), 1);
        let offline_history = list_tracked_transfers_for_account(dir.path(), &acct2_id);
        assert_eq!(offline_history.len(), 1);
        assert_eq!(offline_history[0].sender_address.as_deref(), Some(acct2_addr.as_str()));

        // 8. Active account switch persists across reload.
        set_active_wallet_account(dir.path(), "default").unwrap();
        assert_eq!(list_wallet_accounts(dir.path()).unwrap().active_account_id, "default");
    }

    #[tokio::test]
    async fn old_pilot_branch_records_are_archived_and_reappearing_tx_shows_only_current_branch() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let tx_only_old = "1".repeat(96);
        let tx_reborn = "2".repeat(96);
        let old_b1 = "a".repeat(96);
        let new_b1 = "b".repeat(96);
        let old_block = "c".repeat(96);
        let new_block = "d".repeat(96);
        let new_tip = "e".repeat(96);

        // Seed two records confirmed on the OLD pilot branch (same ChainID & genesis).
        let seeded = vec![
            TrackedTxRecord {
                txid: tx_only_old.clone(),
                account_id: Some("default".into()),
                sender_address: None,
                recipient: "udv1old".into(),
                amount_atomic: "100000".into(),
                fee_atomic: "1000".into(),
                burn_atomic: "0".into(),
                submitted_at_height: Some(50),
                submitted_at_unix: 100,
                submitted_at_unix_ms: None,
                node_accepted_unix_ms: None,
                first_confirmed_unix_ms: None,
                mempool_last_event: None,
                mempool_last_reason: None,
                status: "confirmed".into(),
                confirmed_block_id: Some(old_block.clone()),
                confirmed_height: Some(55),
                confirmations: 40,
                last_verified_tip_id: Some(old_block.clone()),
                last_verified_tip_height: Some(95),
                last_verified_state_version: Some(95),
                last_verified_at_unix: Some(120),
                branch_block1_id: Some(old_b1.clone()),
                archived_other_branch: false,
                archived_branch_records: Vec::new(),
                reorg_events: Vec::new(),
                message: "old confirmed".into(),
            },
            TrackedTxRecord {
                txid: tx_reborn.clone(),
                account_id: Some("default".into()),
                sender_address: None,
                recipient: "udv1new".into(),
                amount_atomic: "200000".into(),
                fee_atomic: "1000".into(),
                burn_atomic: "0".into(),
                submitted_at_height: Some(60),
                submitted_at_unix: 100,
                submitted_at_unix_ms: None,
                node_accepted_unix_ms: None,
                first_confirmed_unix_ms: None,
                mempool_last_event: None,
                mempool_last_reason: None,
                status: "confirmed".into(),
                confirmed_block_id: Some(old_block.clone()),
                confirmed_height: Some(62),
                confirmations: 33,
                last_verified_tip_id: Some(old_block.clone()),
                last_verified_tip_height: Some(95),
                last_verified_state_version: Some(95),
                last_verified_at_unix: Some(120),
                branch_block1_id: Some(old_b1.clone()),
                archived_other_branch: false,
                archived_branch_records: Vec::new(),
                reorg_events: Vec::new(),
                message: "old confirmed reborn".into(),
            },
        ];
        save_tracked_txs(dir.path(), &seeded).unwrap();

        // Mock node on the NEW restarted branch (different block #1, lower state_version=12).
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let tx_only_old_c = tx_only_old.clone();
        let tx_reborn_c = tx_reborn.clone();
        let new_b1_c = new_b1.clone();
        let new_block_c = new_block.clone();
        let new_tip_c = new_tip.clone();
        let srv = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap_or(0);
                if n == 0 { break; }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                let body = if path == "/v1/headers/1" {
                    serde_json::json!({ "block_id": new_b1_c, "height": 1 }).to_string()
                } else if path == format!("/v1/tx/{tx_only_old_c}/status") {
                    serde_json::json!({
                        "status": "unknown",
                        "confirmations": 0,
                        "in_mempool": false,
                        "tip_id": new_tip_c,
                        "tip_height": 12,
                        "state_version": 12
                    }).to_string()
                } else if path == format!("/v1/tx/{tx_reborn_c}/status") {
                    serde_json::json!({
                        "status": "confirmed",
                        "block_id": new_block_c,
                        "block_height": 9,
                        "confirmations": 4,
                        "in_mempool": false,
                        "tip_id": new_tip_c,
                        "tip_height": 12,
                        "state_version": 12
                    }).to_string()
                } else {
                    serde_json::json!({ "error": "not_found" }).to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });

        let cfg = ConnectionConfig {
            api_addr: addr,
            bearer_token: None,
            miner_ctrl_endpoint: None,
            miner_ctrl_token: None,
        };

        let r_old = check_tx_lifecycle(dir.path(), &cfg, &tx_only_old).await.unwrap();
        assert!(r_old.archived_other_branch);
        assert_eq!(r_old.status, "unknown");
        assert!(r_old.block_id.is_none());
        assert!(r_old.reorg_events.is_empty());

        let r_reborn = check_tx_lifecycle(dir.path(), &cfg, &tx_reborn).await.unwrap();
        assert!(!r_reborn.archived_other_branch);
        assert_eq!(r_reborn.status, "confirmed");
        assert_eq!(r_reborn.block_id.as_deref(), Some(new_block.as_str()));
        assert_eq!(r_reborn.block_height, Some(9));
        assert_eq!(r_reborn.confirmations, 4);
        assert!(r_reborn.reorg_events.is_empty());

        // Old records MUST still exist on disk (not deleted!).
        let persisted = load_tracked_txs(dir.path());
        assert_eq!(persisted.len(), 2);
        let p_old = persisted.iter().find(|r| r.txid == tx_only_old).unwrap();
        assert!(p_old.archived_other_branch);
        assert_eq!(p_old.archived_branch_records.len(), 1);
        assert_eq!(p_old.archived_branch_records[0].block_id, old_block);

        let p_reborn = persisted.iter().find(|r| r.txid == tx_reborn).unwrap();
        assert!(!p_reborn.archived_other_branch);
        assert_eq!(p_reborn.branch_block1_id.as_deref(), Some(new_b1.as_str()));
        assert_eq!(p_reborn.archived_branch_records.len(), 1);
        assert_eq!(p_reborn.archived_branch_records[0].height, 62);

        srv.abort();
    }

    #[test]
    fn portable_recovery_roundtrip_and_guards() {
        use upow_consensus::UtxoRecord;
        use upow_primitives::{Hash256, OutPoint, DEVNET_CHAIN_ID_BYTES};
        use upow_wallet::prepare_transfer_plan;

        let src_dir = tempfile::tempdir().unwrap();
        let src_pass = "SourceDesktopPass!2026";
        let created = create_wallet_account(src_dir.path(), "Source account", Some(src_pass.into())).unwrap();
        let acct = &created.accounts[0];

        // Short backup passphrase rejected
        assert!(export_portable_wallet_backup(src_dir.path(), &acct.id, Some(src_pass.into()), "short").is_err());

        // Export portable backup with independent passphrase
        let bak_pass = "PortableBackupPass!892";
        let exported = export_portable_wallet_backup(
            src_dir.path(),
            &acct.id,
            Some(src_pass.into()),
            bak_pass,
        )
        .unwrap();
        assert!(exported.recovery_code.starts_with(upow_wallet::RECOVERY_CODE_PREFIX));
        assert_eq!(exported.address, acct.address);

        // Import into a fresh destination directory
        let dst_dir = tempfile::tempdir().unwrap();
        let dst_pass = "DestLocalPass!2026";
        // Wrong recovery passphrase rejected; registry remains empty
        assert!(import_portable_wallet_recovery(dst_dir.path(), &exported.recovery_code, "WrongPass!123", "Invalid", Some(dst_pass.into())).is_err());
        assert!(list_wallet_accounts(dst_dir.path()).unwrap().accounts.is_empty());

        // Corrupt input rejected
        assert!(import_portable_wallet_recovery(dst_dir.path(), "UPOW-REC-v1:!!!bad!!!", bak_pass, "Corrupt", Some(dst_pass.into())).is_err());
        assert!(list_wallet_accounts(dst_dir.path()).unwrap().accounts.is_empty());

        // Valid import succeeds and preserves exact address/owner
        let imported = import_portable_wallet_recovery(
            dst_dir.path(),
            &exported.recovery_code,
            bak_pass,
            "Migrated account",
            Some(dst_pass.into()),
        )
        .unwrap();
        assert_eq!(imported.accounts.len(), 1);
        assert_eq!(imported.accounts[0].address, acct.address);
        assert_eq!(imported.accounts[0].owner_hex, acct.owner_hex);

        // Wrong network rejected (mainnet JSON payload)
        let mut wrong_net: serde_json::Value = serde_json::from_str(&exported.keystore_json).unwrap();
        wrong_net["network"] = serde_json::Value::String("upow".into());
        assert!(import_portable_wallet_recovery(
            dst_dir.path(),
            &wrong_net.to_string(),
            bak_pass,
            "Wrong network",
            Some(dst_pass.into()),
        )
        .is_err());

        // Duplicate import rejected while preserving existing accounts & active account
        let prev_active = imported.active_account_id.clone();
        assert!(import_portable_wallet_recovery(
            dst_dir.path(),
            &exported.keystore_json,
            bak_pass,
            "Copy",
            Some(dst_pass.into()),
        )
        .is_err());
        let after_dup = list_wallet_accounts(dst_dir.path()).unwrap();
        assert_eq!(after_dup.accounts.len(), 1);
        assert_eq!(after_dup.active_account_id, prev_active);

        // Restored keystore can sign a valid transfer plan for the exact same owner
        let dst_acct = &after_dup.accounts[0];
        let ks = WalletKeystore::load_encrypted(
            &wallets_dir(dst_dir.path()).join(&dst_acct.keystore_file),
            dst_pass.as_bytes(),
        )
        .unwrap();
        let owner = ks.owner;
        let rec = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
        let utxos = vec![(
            OutPoint {
                txid: Hash384([0x33; 48]),
                output_index: 0,
            },
            UtxoRecord {
                amount: 5_000_000,
                owner,
                created_height: 1,
                is_coinbase: true,
            },
        )];
        let plan = prepare_transfer_plan(
            AddressNetwork::Devnet,
            Hash256(DEVNET_CHAIN_ID_BYTES),
            120,
            &utxos,
            owner,
            &rec.address,
            2_000_000,
            100_000,
            0,
        )
        .unwrap();
        let pkt = sign_transfer_plan(ks.keypair(), &plan).unwrap();
        assert!(!pkt.txid_hex.is_empty());
    }
}
