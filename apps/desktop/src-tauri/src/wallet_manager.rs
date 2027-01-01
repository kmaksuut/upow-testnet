//! Local encrypted wallet manager for desktop first-launch experience.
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
//!   pilot default (`100_000` atomic = `0.00100000 UPOW`). Normal default burn is **strictly `0`**.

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

pub const DEFAULT_PILOT_FEE_ATOMIC: u64 = 100_000; // 0.00100000 UPOW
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
    pub source: String, // "node_mempool_policy" | "pilot_default"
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
    #[serde(default)]
    pub password_protected: bool,
    #[serde(default)]
    pub watch_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountSigningCapabilityDto {
    pub account_id: String,
    pub exists: bool,
    pub auto_unlocked: bool,
    pub password_protected: bool,
    pub requires_passphrase: bool,
    pub watch_only: bool,
    pub secure_store_backend: String,
    pub next_action: String, // "ready_auto_unlock" | "enter_passphrase" | "watch_only" | "create_or_unlock_wallet"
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
    let mut tmp = tempfile::NamedTempFile::new_in(&wdir).map_err(|e| format!("create accounts temp: {e}"))?;
    std::io::Write::write_all(&mut tmp, &json).map_err(|e| format!("write accounts temp: {e}"))?;
    tmp.as_file().sync_all().map_err(|e| format!("sync accounts temp: {e}"))?;
    tmp.persist(&final_path).map_err(|e| format!("commit accounts registry: {}", e.error))?;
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
                        password_protected: !secure_store::has_sealed_account_passphrase(&wdir, "default"),
                        watch_only: false,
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
        let expected_pp = !unlocked && !acct.watch_only;
        if acct.password_protected != expected_pp {
            acct.password_protected = expected_pp;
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

    let (pass, auto_unlock, password_protected) = match optional_passphrase.filter(|p| !p.is_empty()) {
        Some(p) => {
            if p.len() < 8 {
                return Err("password must contain at least 8 characters".into());
            }
            // User explicitly chose a passphrase: do NOT seal it in DPAPI so signing genuinely prompts & verifies it!
            (SecretBytes::new(p.into_bytes()), false, true)
        }
        None => {
            if backend == secure_store::SecureStoreBackend::Unavailable {
                return Err("secure OS storage unavailable. Enter at least 8 password characters".into());
            }
            (generate_random_passphrase(), true, false)
        }
    };

    let ks = WalletKeystore::generate(AddressNetwork::active()).map_err(|e| e.to_string())?;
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
        password_protected,
        watch_only: false,
    });
    reg.active_account_id = id;
    save_registry_atomic(data_dir, &reg)?;
    list_wallet_accounts(data_dir)
}

pub fn get_account_signing_capability(
    data_dir: &Path,
    account_id: Option<&str>,
) -> Result<AccountSigningCapabilityDto, String> {
    let backend = secure_store::available_backend();
    let reg = ensure_registry_migrated(data_dir)?;
    let target_id = account_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(reg.active_account_id.as_str());
    let Some(acct) = reg.accounts.iter().find(|a| a.id == target_id) else {
        return Ok(AccountSigningCapabilityDto {
            account_id: target_id.to_string(),
            exists: false,
            auto_unlocked: false,
            password_protected: false,
            requires_passphrase: false,
            watch_only: false,
            secure_store_backend: backend.as_str().into(),
            next_action: "create_or_unlock_wallet".into(),
        });
    };
    let wdir = wallets_dir(data_dir);
    let sealed = secure_store::has_sealed_account_passphrase(&wdir, &acct.id);
    if acct.watch_only {
        return Ok(AccountSigningCapabilityDto {
            account_id: acct.id.clone(),
            exists: true,
            auto_unlocked: false,
            password_protected: false,
            requires_passphrase: false,
            watch_only: true,
            secure_store_backend: backend.as_str().into(),
            next_action: "watch_only".into(),
        });
    }
    let requires_passphrase = !sealed;
    Ok(AccountSigningCapabilityDto {
        account_id: acct.id.clone(),
        exists: true,
        auto_unlocked: sealed,
        password_protected: requires_passphrase,
        requires_passphrase,
        watch_only: false,
        secure_store_backend: backend.as_str().into(),
        next_action: if requires_passphrase {
            "enter_passphrase".into()
        } else {
            "ready_auto_unlock".into()
        },
    })
}

pub fn reorder_wallet_accounts(
    data_dir: &Path,
    ordered_ids: &[String],
) -> Result<WalletAccountsViewDto, String> {
    let mut reg = ensure_registry_migrated(data_dir)?;
    if ordered_ids.is_empty() {
        return list_wallet_accounts(data_dir);
    }
    let mut new_order = Vec::with_capacity(reg.accounts.len());
    let mut used = HashSet::new();
    for oid in ordered_ids {
        if let Some(acct) = reg.accounts.iter().find(|a| &a.id == oid) {
            if used.insert(acct.id.clone()) {
                new_order.push(acct.clone());
            }
        }
    }
    for acct in &reg.accounts {
        if used.insert(acct.id.clone()) {
            new_order.push(acct.clone());
        }
    }
    reg.accounts = new_order;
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

pub fn validate_account_label(label: &str) -> Result<String, String> {
    let clean = label.trim();
    let count = clean.chars().count();
    if count == 0 || count > 48 {
        return Err("account label must contain 1–48 characters".into());
    }
    for ch in clean.chars() {
        let is_bidi = matches!(
            ch,
            '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        );
        if ch.is_control() || is_bidi {
            return Err("account label cannot contain control or BiDi override characters".into());
        }
    }
    Ok(clean.to_string())
}

pub fn rename_wallet_account(
    data_dir: &Path,
    account_id: &str,
    new_label: &str,
) -> Result<WalletAccountsViewDto, String> {
    let clean = validate_account_label(new_label)?;
    let mut reg = ensure_registry_migrated(data_dir)?;
    let acct = reg
        .accounts
        .iter_mut()
        .find(|a| a.id == account_id)
        .ok_or_else(|| format!("unknown account ID: {account_id}"))?;
    acct.label = clean;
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
        password_protected: !sealed_ok,
        watch_only: false,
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
    if ks.network != AddressNetwork::active() {
        return Err("network mismatch: only UPOW-TESTNET-2 (ut21) accounts can be imported".into());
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
            (SecretBytes::new(p.into_bytes()), false)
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
            Err(e) => {
                let _ = std::fs::remove_file(&wpath);
                return Err(format!("could not seal imported account in OS vault: {e}"));
            }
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
        password_protected: !sealed_ok,
        watch_only: false,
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
    #[serde(default)]
    pub plan_json: Option<String>,
    #[serde(default)]
    pub replaced_by_txid: Option<String>,
    #[serde(default)]
    pub can_speed_up: bool,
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
    #[serde(default)]
    pub can_speed_up: bool,
    #[serde(default)]
    pub replaced_by_txid: Option<String>,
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

fn compute_can_speed_up(rec: &TrackedTxRecord) -> bool {
    rec.status == "pending" && rec.plan_json.is_some() && rec.replaced_by_txid.is_none()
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
    let mut items = serde_json::from_str::<Vec<TrackedTxRecord>>(&raw).unwrap_or_default();
    for rec in &mut items {
        rec.can_speed_up = compute_can_speed_up(rec);
    }
    items
}

fn save_tracked_txs(data_dir: &Path, items: &[TrackedTxRecord]) -> Result<(), String> {
    let wdir = wallets_dir(data_dir);
    std::fs::create_dir_all(&wdir).map_err(|e| format!("create wallets dir: {e}"))?;
    let mut trimmed: Vec<TrackedTxRecord> = items.iter().take(MAX_TRACKED_TXS).cloned().collect();
    for rec in &mut trimmed {
        rec.can_speed_up = compute_can_speed_up(rec);
    }
    let json = serde_json::to_vec_pretty(&trimmed).map_err(|e| e.to_string())?;
    let final_path = tracked_txs_path(data_dir);
    let mut tmp = tempfile::NamedTempFile::new_in(&wdir).map_err(|e| format!("create tracked txs temp: {e}"))?;
    std::io::Write::write_all(&mut tmp, &json).map_err(|e| format!("write tracked txs temp: {e}"))?;
    tmp.as_file().sync_all().map_err(|e| format!("sync tracked txs temp: {e}"))?;
    tmp.persist(&final_path).map_err(|e| format!("commit tracked txs: {}", e.error))?;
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
        "ambiguous_timeout" | "rate_limited" => "ambiguous_timeout",
        _ => "rejected",
    };
    let now_ms = unix_now_ms();
    let (recipient_label, tracked_amount) = if !plan.outputs.is_empty() {
        let total: u128 = plan
            .outputs
            .iter()
            .fold(0u128, |acc, o| acc.saturating_add(u128::from(o.amount)));
        let label = if plan.outputs.len() == 1 {
            plan.outputs[0].address.clone()
        } else {
            format!("{} recipients", plan.outputs.len())
        };
        (label, total.min(u128::from(u64::MAX)) as u64)
    } else if plan.burn > 0 && plan.send_amount == 0 {
        ("Protocol Burn".to_string(), 0u64)
    } else {
        (plan.recipient_address.clone(), plan.send_amount)
    };
    let rec = TrackedTxRecord {
        txid: txid.clone(),
        account_id: account_id.map(|s| s.to_string()),
        sender_address: Some(sender_address),
        recipient: recipient_label,
        amount_atomic: tracked_amount.to_string(),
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
        plan_json: serde_json::to_string(plan).ok(),
        replaced_by_txid: None,
        can_speed_up: status == "pending",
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
        // Only permanently cache accepted submissions; rate_limited/ambiguous_timeout are
        // manually retryable via the durable journal once Retry-After expires (R09).
        if result.status == "mempool_accepted" {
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
        || env.network != AddressNetwork::active().hrp_str()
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
    let ks = WalletKeystore::generate(AddressNetwork::active()).map_err(|e| e.to_string())?;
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
        message: "Local pilot wallet created using secure OS storage".into(),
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
    let ks = WalletKeystore::generate(AddressNetwork::active()).map_err(|e| e.to_string())?;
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
        message: "Encrypted local testnet wallet created".into(),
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
    let est_bytes = upow_wallet::framed_v1_tx_len(1, 1 + usize::from(has_change)) as u64;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;
    let min_fee = upow_wallet::effective_min_fee(est_bytes as usize, policy_num, policy_den);
    let source = if policy_num > 0 {
        "node_mempool_policy"
    } else {
        "protocol_minimum"
    };
    Ok(FeeEstimateDto {
        fee_atomic: min_fee.to_string(),
        fee_per_byte_num: policy_num.to_string(),
        fee_per_byte_den: policy_den.to_string(),
        estimated_tx_bytes: est_bytes,
        source: source.into(),
        note: "Iterative exact framed-byte fee estimate from node relay policy.".into(),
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

pub fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tx_journal.json")
}

fn load_journal_strict_or_err(data_dir: &Path) -> Result<upow_wallet::TxJournal, String> {
    let now = unix_now_secs();
    upow_wallet::TxJournal::load_strict(&journal_path(data_dir), now)
        .map_err(|e| format!("transaction journal unavailable (corrupt file preserved): {e}"))
}

/// Filters out UTXOs reserved by any active/uncertain entry in the durable TxJournal (R09).
pub fn filter_unreserved_utxos(
    data_dir: &Path,
    chain_id_hex: &str,
    account_id: &str,
    utxos: Vec<(upow_primitives::OutPoint, upow_consensus::UtxoRecord)>,
) -> Result<Vec<(upow_primitives::OutPoint, upow_consensus::UtxoRecord)>, String> {
    let journal = load_journal_strict_or_err(data_dir)?;
    let reserved = journal.reserved_outpoints(chain_id_hex, account_id);
    if reserved.is_empty() {
        return Ok(utxos);
    }
    Ok(utxos
        .into_iter()
        .filter(|(op, _)| !reserved.contains(op))
        .collect())
}

/// Manually retries the exact signed raw transaction persisted in the durable journal (R09).
/// Enforces `retry_after_unix`, never re-signs, and never alters inputs/outputs/fee.
pub async fn retry_journal_tx(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    approval_key: &str,
) -> Result<SignedSubmitResultDto, String> {
    let now = unix_now_secs();
    let jpath = journal_path(data_dir);
    let mut journal = upow_wallet::TxJournal::load_strict(&jpath, now)
        .map_err(|e| format!("transaction journal unavailable (corrupt file preserved): {e}"))?;
    let entry = journal
        .entries
        .iter_mut()
        .find(|e| e.approval_key == approval_key)
        .ok_or_else(|| "journal entry not found".to_string())?;
    if !matches!(
        entry.state,
        upow_wallet::JournalTxState::UncertainBroadcast | upow_wallet::JournalTxState::Signed
    ) {
        return Err(format!(
            "cannot retry transaction in state '{:?}'",
            entry.state
        ));
    }
    if let Err(rem) = entry.can_retry_at(now) {
        return Err(format!("Retry-After active: wait {rem}s before retrying"));
    }
    let raw_hex = entry
        .raw_tx_hex
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "exact signed transaction bytes unavailable for retry".to_string())?;
    let tx_bytes = hex::decode(&raw_hex).map_err(|_| "stored raw_tx_hex is corrupt".to_string())?;
    let mut reader = upow_primitives::ByteReader::new(&tx_bytes);
    let tx = upow_primitives::Transaction::decode_from_reader(&mut reader)
        .map_err(|e| format!("stored tx decode failed: {e}"))?;
    if reader.remaining() != 0 {
        return Err("trailing bytes in stored transaction".into());
    }
    let body_b = tx.body.encode().map_err(|e| e.to_string())?;
    let wit_b = tx.witness.encode_for(false).map_err(|e| e.to_string())?;
    let tid = upow_crypto::tx_id(&body_b).to_hex();
    let wid = upow_crypto::witness_id(&body_b, &wit_b).to_hex();
    if let Some(ref exp_tid) = entry.txid_hex {
        if !exp_tid.eq_ignore_ascii_case(&tid) {
            return Err("stored raw transaction does not match journal txid".into());
        }
    }
    entry.retry_attempts = entry.retry_attempts.saturating_add(1);
    entry.updated_unix = now;
    journal
        .save_atomic(&jpath)
        .map_err(|e| format!("failed to persist retry attempt: {e}"))?;

    let res = adapter::submit_verified_tx_bytes(cfg, tx_bytes, tid.clone(), wid).await?;
    apply_submit_result_to_journal(data_dir, approval_key, &res);

    let mut tracked = load_tracked_txs(data_dir);
    if let Some(rec) = tracked.iter_mut().find(|r| r.txid.eq_ignore_ascii_case(&tid)) {
        rec.status = match res.status.as_str() {
            "mempool_accepted" => "pending".into(),
            "ambiguous_timeout" | "rate_limited" => "ambiguous_timeout".into(),
            _ => "rejected".into(),
        };
        rec.message = res.message.clone();
        rec.can_speed_up = rec.status == "pending";
        let _ = save_tracked_txs(data_dir, &tracked);
    }
    Ok(res)
}

fn make_journal_entry_from_plan(
    approval_key: String,
    account_id: &str,
    plan: &UnsignedTransferPlan,
    txid_hex: String,
    witness_id_hex: String,
    replaces_txid: Option<String>,
    now_unix: u64,
) -> upow_wallet::JournalEntry {
    let recs = plan.effective_recipients().unwrap_or_default();
    let (recipient_summary, amt_total) = if !recs.is_empty() {
        let sum: u128 = recs.iter().fold(0u128, |a, r| a.saturating_add(u128::from(r.amount)));
        let label = if recs.len() == 1 {
            recs[0].address.clone()
        } else {
            format!("{} recipients", recs.len())
        };
        (label, sum.min(u128::from(u64::MAX)) as u64)
    } else if plan.burn > 0 {
        ("Protocol Burn".into(), 0)
    } else {
        (plan.recipient_address.clone(), plan.send_amount)
    };
    let intent_str = match plan.intent {
        upow_wallet::PlanIntent::Send => "send",
        upow_wallet::PlanIntent::MultiSend => "multi_send",
        upow_wallet::PlanIntent::Burn => "burn",
    };
    upow_wallet::JournalEntry {
        approval_key,
        chain_id_hex: plan.chain_id_hex.clone(),
        account_id: account_id.to_string(),
        intent: intent_str.into(),
        state: upow_wallet::JournalTxState::Signed,
        txid_hex: Some(txid_hex),
        reserved_inputs: plan
            .inputs
            .iter()
            .map(|i| upow_wallet::ReservedOutpoint {
                chain_id_hex: plan.chain_id_hex.clone(),
                account_id: account_id.to_string(),
                txid_hex: i.txid_hex.clone(),
                output_index: i.output_index,
            })
            .collect(),
        change_outpoint: None,
        recipient_summary,
        amount_atomic: amt_total.to_string(),
        fee_atomic: plan.fee.to_string(),
        burn_atomic: plan.burn.to_string(),
        created_unix: now_unix,
        updated_unix: now_unix,
        block_id_hex: None,
        block_height: None,
        note: None,
        last_error: None,
        witness_id_hex: Some(witness_id_hex),
        replaces_txid,
        replaced_by_txid: None,
        last_http_status: None,
        retry_after_unix: None,
        raw_tx_hex: None,
        retry_attempts: 0,
    }
}

fn apply_submit_result_to_journal(
    data_dir: &Path,
    approval_key: &str,
    res: &SignedSubmitResultDto,
) {
    let now = unix_now_secs();
    let Ok(mut j) = upow_wallet::TxJournal::load_strict(&journal_path(data_dir), now) else {
        return;
    };
    let new_state = match res.status.as_str() {
        "mempool_accepted" => upow_wallet::JournalTxState::Accepted,
        "rate_limited" | "ambiguous_timeout" => upow_wallet::JournalTxState::UncertainBroadcast,
        _ => upow_wallet::JournalTxState::Rejected,
    };
    if let Some(e) = j.entries.iter_mut().find(|x| x.approval_key == approval_key) {
        e.state = new_state;
        e.last_http_status = res.http_status;
        e.retry_after_unix = res.retry_after_secs.map(|s| now.saturating_add(s));
        if new_state == upow_wallet::JournalTxState::Accepted
            || new_state == upow_wallet::JournalTxState::Rejected
        {
            e.raw_tx_hex = None;
        }
        e.last_error = if new_state == upow_wallet::JournalTxState::Accepted {
            None
        } else {
            Some(res.message.clone())
        };
        e.updated_unix = now;
    }
    j.prune_resolved_keeping_active(500);
    let _ = j.save_atomic(&journal_path(data_dir));
}

/// O14/O15: pre-sign live revalidation against live UTXOs, fee policy, and active journal reservations.
pub async fn revalidate_plan_live(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    plan: &UnsignedTransferPlan,
    ignore_txid: Option<&str>,
) -> Result<upow_wallet::SimulationReport, String> {
    let sender_owner = Hash384::from_hex(&plan.change_owner_hex)
        .map_err(|e| format!("invalid plan sender owner: {e}"))?;
    let (tip_id, tip_h, sv, utxos) =
        adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender_owner).await?;
    let (policy_num, policy_den) = adapter::fetch_mempool_fee_policy(cfg.api_addr).await;
    let journal = load_journal_strict_or_err(data_dir)?;
    let mut reserved_outpoints = Vec::new();
    for e in &journal.entries {
        if !e.state.holds_reservation() {
            continue;
        }
        if let Some(ign) = ignore_txid {
            if e.txid_hex.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(ign)) {
                continue;
            }
        }
        if !e.chain_id_hex.eq_ignore_ascii_case(&plan.chain_id_hex) {
            continue;
        }
        let _ = account_id;
        for r in &e.reserved_inputs {
            reserved_outpoints.push((r.txid_hex.clone(), r.output_index));
        }
    }
    let ctx = upow_wallet::SimulationContext {
        expected_network: Some(AddressNetwork::active().hrp_str().to_string()),
        expected_chain_id_hex: Some(upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex()),
        tip_id_hex: Some(tip_id.to_hex()),
        tip_height: Some(tip_h),
        state_version: Some(sv),
        live_evidence: true,
        reserved_outpoints,
    };
    Ok(upow_wallet::simulate_plan_with_context(
        plan,
        &utxos,
        policy_num,
        policy_den,
        &ctx,
    ))
}

pub async fn sign_and_submit_bound_plan_for_account(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    plan: &UnsignedTransferPlan,
    optional_passphrase: Option<String>,
) -> Result<SignedSubmitResultDto, String> {
    // O14: live pre-sign revalidation against tip UTXOs, fee policy, and durable reservations.
    let sim = revalidate_plan_live(data_dir, cfg, account_id, plan, None).await?;
    if !sim.eligible {
        return Err(format!(
            "pre-sign live revalidation failed: {}",
            sim.blockers.join("; ")
        ));
    }

    let ks = load_verified_account_keystore(data_dir, account_id, plan, optional_passphrase)?;
    let pkt = sign_transfer_plan(ks.keypair(), plan).map_err(|e| e.to_string())?;
    let pkt_json = serde_json::to_string(&pkt).map_err(|e| e.to_string())?;
    let (tx_bytes, tid, wid) = adapter::verify_signed_packet_against_plan(&pkt_json, plan)?;

    // K03: durable pre-broadcast TxJournal reservation written atomically BEFORE network I/O.
    let now = unix_now_secs();
    let approval_key = format!("tx-{}-{}", &tid[..tid.len().min(16)], upow_ipc::generate_ipc_token().chars().take(8).collect::<String>());
    let mut journal = load_journal_strict_or_err(data_dir)?;
    let mut entry = make_journal_entry_from_plan(
        approval_key.clone(),
        account_id,
        plan,
        tid.clone(),
        wid.clone(),
        None,
        now,
    );
    entry.raw_tx_hex = Some(hex::encode(&tx_bytes));
    journal
        .reserve(entry)
        .map_err(|e| format!("could not reserve inputs in durable journal: {e}"))?;
    journal
        .save_atomic(&journal_path(data_dir))
        .map_err(|e| format!("could not persist pre-broadcast journal: {e}"))?;

    let res = adapter::submit_verified_tx_bytes(cfg, tx_bytes, tid, wid).await?;
    apply_submit_result_to_journal(data_dir, &approval_key, &res);
    let _ = record_submitted_transfer_for_account(data_dir, Some(account_id), plan, &res);
    Ok(res)
}

/// Builds a Strict Fee-Bump Only RBF replacement plan (no signing or broadcasting yet).
pub async fn build_rbf_speed_up_plan(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    txid: &str,
    bump_pct: Option<u64>,
) -> Result<(UnsignedTransferPlan, u64, u64, usize, usize, u64, u64, u64, bool), String> {
    let items = load_tracked_txs(data_dir);
    let rec = items
        .iter()
        .find(|r| r.txid == txid)
        .ok_or_else(|| "Pending transaction not found in local wallet history.".to_string())?;
    if rec.status != "pending" || rec.replaced_by_txid.is_some() {
        return Err(format!("Transaction cannot be sped up in state '{}'.", rec.status));
    }
    if let Some(ref ra) = rec.account_id {
        if ra != account_id {
            return Err("Transaction belongs to a different wallet account.".into());
        }
    }
    let old_plan_json = rec
        .plan_json
        .clone()
        .ok_or_else(|| "Original transfer plan unavailable for RBF speed-up.".to_string())?;
    let old_plan: UnsignedTransferPlan =
        serde_json::from_str(&old_plan_json).map_err(|e| format!("Invalid stored plan: {e}"))?;
    let pct = bump_pct.unwrap_or(25).clamp(20, 500);
    let recs = old_plan.effective_recipients().map_err(|e| e.to_string())?;
    let old_out_count = recs.len() + usize::from(old_plan.change_amount > 0);
    let old_bytes = old_plan
        .estimated_frame_bytes
        .max(upow_wallet::framed_v1_tx_len(old_plan.inputs.len(), old_out_count))
        .max(1);
    let min_bump = (old_plan.fee / 5)
        .max(upow_primitives::minimum_fee(old_bytes))
        .max(1);
    let mut delta_fee = (old_plan.fee.saturating_mul(pct) / 100).max(min_bump);
    let mut new_plan = old_plan.clone();
    new_plan.fee_source = format!("rbf_speed_up_+{pct}pct");
    let mut added_spare_utxo = false;
    let mut final_bytes = old_bytes;

    if old_plan.change_amount >= delta_fee {
        let next_change = old_plan.change_amount - delta_fee;
        let next_out_count = recs.len() + usize::from(next_change > 0);
        let next_bytes = upow_wallet::framed_v1_tx_len(new_plan.inputs.len(), next_out_count).max(1);
        let mut next_fee = old_plan.fee.saturating_add(delta_fee);
        let min_rate_fee = (u128::from(old_plan.fee) * u128::from(next_bytes as u64)
            / u128::from(old_bytes as u64))
        .saturating_add(1) as u64;
        if next_fee < min_rate_fee {
            let extra = min_rate_fee - next_fee;
            if next_change < extra {
                return Err("Insufficient change to meet strict RBF fee-rate increase.".into());
            }
            next_fee = min_rate_fee;
            new_plan.change_amount = next_change - extra;
        } else {
            new_plan.change_amount = next_change;
        }
        new_plan.fee = next_fee;
        new_plan.estimated_frame_bytes = next_bytes;
        final_bytes = next_bytes;
    } else {
        let sender_owner = upow_primitives::Hash384::from_hex(&old_plan.change_owner_hex)
            .map_err(|e| format!("Invalid sender owner: {e}"))?;
        let (_tip_id, tip_h, _sv, utxos) =
            adapter::fetch_spendable_owner_utxos(cfg.api_addr, sender_owner).await?;
        let used: HashSet<(String, u32)> = old_plan
            .inputs
            .iter()
            .map(|i| (i.txid_hex.clone(), i.output_index))
            .collect();
        let spend_h = tip_h.saturating_add(1);
        let mut candidates: Vec<_> = utxos
            .into_iter()
            .filter(|(op, r)| {
                r.owner == sender_owner
                    && !used.contains(&(op.txid.to_hex(), op.output_index))
                    && (!r.is_coinbase
                        || spend_h.saturating_sub(r.created_height)
                            >= upow_primitives::COINBASE_MATURITY)
            })
            .collect();
        candidates.sort_by_key(|(_, r)| r.amount);

        let mut added_sum = 0u64;
        let mut funded = false;
        for (op, r) in candidates {
            if new_plan.inputs.len() >= upow_primitives::MAX_TX_ITEMS {
                break;
            }
            new_plan.inputs.push(upow_wallet::PlanInput {
                txid_hex: op.txid.to_hex(),
                output_index: op.output_index,
                amount: r.amount,
                owner_hex: r.owner.to_hex(),
                created_height: r.created_height,
                is_coinbase: r.is_coinbase,
            });
            added_spare_utxo = true;
            added_sum = added_sum.saturating_add(r.amount);
            let avail = old_plan.change_amount.saturating_add(added_sum);
            let next_bytes = upow_wallet::framed_v1_tx_len(new_plan.inputs.len(), recs.len() + 1).max(1);
            let min_rate_fee = (u128::from(old_plan.fee) * u128::from(next_bytes as u64)
                / u128::from(old_bytes as u64))
            .saturating_add(1) as u64;
            let req_bump = min_bump.max(upow_primitives::minimum_fee(next_bytes));
            delta_fee = delta_fee.max(req_bump);
            let target_fee = old_plan.fee.saturating_add(delta_fee).max(min_rate_fee);
            let needed = target_fee.saturating_sub(old_plan.fee);
            if avail >= needed {
                new_plan.fee = target_fee;
                new_plan.change_amount = avail - needed;
                new_plan.estimated_frame_bytes = next_bytes;
                final_bytes = next_bytes;
                funded = true;
                break;
            }
        }
        if !funded {
            return Err("Insufficient change or spare mature UTXO to pay RBF fee bump.".into());
        }
    }

    Ok((
        new_plan.clone(),
        old_plan.fee,
        new_plan.fee,
        old_bytes,
        final_bytes,
        old_plan.change_amount,
        new_plan.change_amount,
        pct,
        added_spare_utxo,
    ))
}

/// Atomically commits a prepared RBF replacement plan using `TxJournal::load_strict`,
/// `record_rbf_replacement`, strict `AdmitReceipt` verification, and fresh post-await reload (O01, K03).
pub async fn commit_rbf_replacement_plan(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    original_txid: &str,
    new_plan: &UnsignedTransferPlan,
    optional_passphrase: Option<String>,
) -> Result<SignedSubmitResultDto, String> {
    let ks = load_verified_account_keystore(data_dir, account_id, new_plan, optional_passphrase)?;
    let pkt = sign_transfer_plan(ks.keypair(), new_plan).map_err(|e| e.to_string())?;
    let pkt_json = serde_json::to_string(&pkt).map_err(|e| e.to_string())?;
    let (tx_bytes, tid, wid) = adapter::verify_signed_packet_against_plan(&pkt_json, new_plan)?;

    let now = unix_now_secs();
    let approval_key = format!("rbf-{}-{}", &tid[..tid.len().min(16)], upow_ipc::generate_ipc_token().chars().take(8).collect::<String>());
    let mut journal = load_journal_strict_or_err(data_dir)?;
    let rep_entry = make_journal_entry_from_plan(
        approval_key.clone(),
        account_id,
        new_plan,
        tid.clone(),
        wid.clone(),
        Some(original_txid.to_string()),
        now,
    );
    if let Some(orig_key) = journal
        .entries
        .iter()
        .find(|e| e.txid_hex.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(original_txid)))
        .map(|e| e.approval_key.clone())
    {
        journal
            .record_rbf_replacement(&orig_key, rep_entry, now)
            .map_err(|e| format!("could not link RBF replacement in journal: {e}"))?;
    } else {
        journal
            .reserve(rep_entry)
            .map_err(|e| format!("could not reserve RBF entry in journal: {e}"))?;
    }
    journal
        .save_atomic(&journal_path(data_dir))
        .map_err(|e| format!("could not persist pre-broadcast RBF journal: {e}"))?;

    let res = adapter::submit_verified_tx_bytes(cfg, tx_bytes, tid, wid).await?;
    apply_submit_result_to_journal(data_dir, &approval_key, &res);

    // Reload FRESH tracked_txs after await so we NEVER overwrite concurrent updates with stale items!
    if res.status == "mempool_accepted" {
        let new_txid = res.txid.clone().unwrap_or_default();
        let short_new: String = new_txid.chars().take(12).collect();
        let mut fresh_items = load_tracked_txs(data_dir);
        if let Some(old_rec) = fresh_items.iter_mut().find(|r| r.txid == original_txid) {
            old_rec.status = "replaced".into();
            old_rec.replaced_by_txid = (!new_txid.is_empty()).then_some(new_txid);
            old_rec.can_speed_up = false;
            old_rec.mempool_last_event = Some("replaced".into());
            old_rec.mempool_last_reason = Some("rbf_fee_bump".into());
            old_rec.message = format!("Replaced by higher-fee tx {short_new}…");
        }
        let network = AddressNetwork::parse_name(&new_plan.network).map_err(|e| e.to_string())?;
        let owner = Hash384::from_hex(&new_plan.change_owner_hex).map_err(|e| e.to_string())?;
        let sender_address = encode_owner_address(network, &owner).map_err(|e| e.to_string())?;
        if let Some(new_tid) = res.txid.clone() {
            if !fresh_items.iter().any(|r| r.txid == new_tid) {
                let now_ms = unix_now_ms();
                let recs = new_plan.effective_recipients().unwrap_or_default();
                let sum_amt: u128 = recs.iter().fold(0u128, |a, r| a.saturating_add(u128::from(r.amount)));
                let label = if recs.len() == 1 {
                    recs[0].address.clone()
                } else if recs.is_empty() && new_plan.burn > 0 {
                    "Protocol Burn".into()
                } else {
                    format!("{} recipients", recs.len())
                };
                fresh_items.insert(
                    0,
                    TrackedTxRecord {
                        txid: new_tid,
                        account_id: Some(account_id.to_string()),
                        sender_address: Some(sender_address),
                        recipient: label,
                        amount_atomic: sum_amt.min(u128::from(u64::MAX)).to_string(),
                        fee_atomic: new_plan.fee.to_string(),
                        burn_atomic: new_plan.burn.to_string(),
                        submitted_at_height: Some(new_plan.spend_height.saturating_sub(1)),
                        submitted_at_unix: unix_now_secs(),
                        submitted_at_unix_ms: Some(now_ms),
                        node_accepted_unix_ms: Some(now_ms),
                        first_confirmed_unix_ms: None,
                        mempool_last_event: Some("admitted".into()),
                        mempool_last_reason: Some(res.message.clone()),
                        status: "pending".into(),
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
                        plan_json: serde_json::to_string(new_plan).ok(),
                        replaced_by_txid: None,
                        can_speed_up: true,
                        message: res.message.clone(),
                    },
                );
                fresh_items.truncate(MAX_TRACKED_TXS);
            }
        }
        // Single atomic write for BOTH old ("replaced") and new ("pending") records!
        save_tracked_txs(data_dir, &fresh_items)?;
    }
    Ok(res)
}

/// Replaces a pending transaction using Strict Fee-Bump Only RBF.
pub async fn speed_up_pending_transfer(
    data_dir: &Path,
    cfg: &ConnectionConfig,
    account_id: &str,
    txid: &str,
    optional_passphrase: Option<String>,
    bump_pct: Option<u64>,
) -> Result<SignedSubmitResultDto, String> {
    let (new_plan, ..) = build_rbf_speed_up_plan(data_dir, cfg, account_id, txid, bump_pct).await?;
    commit_rbf_replacement_plan(data_dir, cfg, account_id, txid, &new_plan, optional_passphrase).await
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
        can_speed_up: rec.status == "pending" && rec.plan_json.is_some(),
        replaced_by_txid: rec.replaced_by_txid.clone(),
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
    if !items.is_empty() {
        let current_block1 = fetch_active_header_block_id(cfg, 1).await;
        for rec in &items {
            let diff = is_record_from_different_branch(cfg, rec, current_block1.as_deref()).await;
            if diff
                || rec.branch_block1_id.is_none()
                || rec.status == "pending"
                || rec.status == "ambiguous_timeout"
            {
                let _ = check_tx_lifecycle_inner(data_dir, cfg, &rec.txid, current_block1.clone(), diff).await;
            }
        }
    }
    // Reconcile durable TxJournal against updated tracked records (R09).
    let now = unix_now_secs();
    let jpath = journal_path(data_dir);
    if let Ok(mut journal) = upow_wallet::TxJournal::load_strict(&jpath, now) {
        let refreshed = load_tracked_txs(data_dir);
        let mut confirmed: HashMap<String, (String, u64)> = HashMap::new();
        let mut in_mempool: HashSet<String> = HashSet::new();
        let mut detached: HashSet<String> = HashSet::new();
        for rec in &refreshed {
            let tl = rec.txid.to_ascii_lowercase();
            match rec.status.as_str() {
                "confirmed" => {
                    if let (Some(ref bid), Some(h)) = (&rec.confirmed_block_id, rec.confirmed_height) {
                        confirmed.insert(tl, (bid.clone(), h));
                    }
                }
                "pending" => {
                    in_mempool.insert(tl);
                }
                "reorg_reverted" => {
                    detached.insert(tl);
                }
                _ => {}
            }
        }
        let before = serde_json::to_vec(&journal).ok();
        journal.reconcile(&confirmed, &in_mempool, &detached, now);
        for e in &mut journal.entries {
            if e.state.is_terminal_released() {
                e.raw_tx_hex = None;
            }
        }
        if serde_json::to_vec(&journal).ok() != before {
            journal.prune_resolved_keeping_active(500);
            let _ = journal.save_atomic(&jpath);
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
                plan_json: None,
                replaced_by_txid: None,
                can_speed_up: false,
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

    #[test]
    fn signing_capability_distinguishes_passwordless_and_protected_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let backend = secure_store::available_backend();
        if backend == secure_store::SecureStoreBackend::Unavailable {
            return;
        }
        // Passwordless wallet seals into OS vault -> requires_passphrase == false
        let v1 = create_wallet_account(dir.path(), "Auto", None).unwrap();
        let auto_id = v1.active_account_id.clone();
        let cap_auto = get_account_signing_capability(dir.path(), Some(&auto_id)).unwrap();
        assert!(cap_auto.exists);
        assert!(cap_auto.auto_unlocked);
        assert!(!cap_auto.requires_passphrase);
        assert_eq!(cap_auto.next_action, "ready_auto_unlock");

        // Password-protected wallet does NOT seal into OS vault -> requires_passphrase == true
        let v2 = create_wallet_account(dir.path(), "Locked", Some("supersecret123".into())).unwrap();
        let locked_id = v2.active_account_id.clone();
        let cap_locked = get_account_signing_capability(dir.path(), Some(&locked_id)).unwrap();
        assert!(cap_locked.exists);
        assert!(!cap_locked.auto_unlocked);
        assert!(cap_locked.requires_passphrase);
        assert_eq!(cap_locked.next_action, "enter_passphrase");

        // Reorder wallet tabs persists cleanly
        let reordered = reorder_wallet_accounts(dir.path(), &[locked_id.clone(), auto_id.clone()]).unwrap();
        assert_eq!(reordered.accounts[0].id, locked_id);
        assert_eq!(reordered.accounts[1].id, auto_id);

        // R19: rename validation (1..=48 Unicode chars, control/BiDi rejected, inactive account preserved)
        assert!(rename_wallet_account(dir.path(), &auto_id, "   ").is_err());
        assert!(rename_wallet_account(dir.path(), &auto_id, &"a".repeat(49)).is_err());
        assert!(rename_wallet_account(dir.path(), &auto_id, "Bad\u{202E}Name").is_err());
        assert!(rename_wallet_account(dir.path(), &auto_id, "Bad\nName").is_err());
        let max48 = "é".repeat(48);
        let r1 = rename_wallet_account(dir.path(), &auto_id, "X").unwrap();
        assert_eq!(r1.accounts.iter().find(|a| a.id == auto_id).unwrap().label, "X");
        let r2 = rename_wallet_account(dir.path(), &auto_id, &max48).unwrap();
        assert_eq!(r2.accounts.iter().find(|a| a.id == auto_id).unwrap().label, max48);
        assert_eq!(r2.active_account_id, locked_id, "renaming inactive account must not switch active");
        let reloaded = list_wallet_accounts(dir.path()).unwrap();
        assert_eq!(reloaded.accounts.iter().find(|a| a.id == auto_id).unwrap().label, max48);
    }

    #[test]
    fn r09_idempotency_guard_allows_retry_after_rate_limit_or_timeout() {
        let mut g = SubmitIdempotencyGuard::default();
        assert!(g.try_begin("d1").is_ok());
        g.finish(
            "d1",
            SignedSubmitResultDto {
                status: "rate_limited".into(),
                txid: Some("aa".repeat(48)),
                witness_id: None,
                http_status: Some(429),
                retry_after_secs: Some(5),
                message: "429".into(),
            },
        );
        assert!(g.try_begin("d1").is_ok(), "rate_limited must remain manually retryable");
        g.finish(
            "d1",
            SignedSubmitResultDto {
                status: "ambiguous_timeout".into(),
                txid: Some("aa".repeat(48)),
                witness_id: None,
                http_status: Some(504),
                retry_after_secs: None,
                message: "504".into(),
            },
        );
        assert!(g.try_begin("d1").is_ok(), "ambiguous_timeout must remain manually retryable");
        g.finish(
            "d1",
            SignedSubmitResultDto {
                status: "mempool_accepted".into(),
                txid: Some("aa".repeat(48)),
                witness_id: None,
                http_status: Some(200),
                retry_after_secs: None,
                message: "ok".into(),
            },
        );
        assert!(matches!(g.try_begin("d1"), Err(Some(_))), "accepted tx must stay deduplicated");
    }

    #[tokio::test]
    async fn r09_filter_unreserved_and_retry_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let cid = upow_primitives::Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES).to_hex();
        let mut txid_b = [0u8; 48];
        txid_b[47] = 9;
        let op = upow_primitives::OutPoint {
            txid: Hash384(txid_b),
            output_index: 0,
        };
        let mut op2_b = [0u8; 48];
        op2_b[47] = 10;
        let op2 = upow_primitives::OutPoint {
            txid: Hash384(op2_b),
            output_index: 0,
        };
        let owner = Hash384([0x11; 48]);
        let utxos = vec![
            (
                op,
                upow_consensus::UtxoRecord {
                    amount: 500,
                    owner,
                    created_height: 1,
                    is_coinbase: false,
                },
            ),
            (
                op2,
                upow_consensus::UtxoRecord {
                    amount: 900,
                    owner,
                    created_height: 1,
                    is_coinbase: false,
                },
            ),
        ];
        let now = unix_now_secs();
        let mut j = upow_wallet::TxJournal::default();
        j.reserve(upow_wallet::JournalEntry {
            approval_key: "app-r09".into(),
            chain_id_hex: cid.clone(),
            account_id: "default".into(),
            intent: "send".into(),
            state: upow_wallet::JournalTxState::UncertainBroadcast,
            txid_hex: Some("bb".repeat(48)),
            reserved_inputs: vec![upow_wallet::ReservedOutpoint {
                chain_id_hex: cid.clone(),
                account_id: "default".into(),
                txid_hex: op.txid.to_hex(),
                output_index: 0,
            }],
            change_outpoint: None,
            recipient_summary: "ut21...".into(),
            amount_atomic: "500".into(),
            fee_atomic: "1".into(),
            burn_atomic: "0".into(),
            created_unix: now,
            updated_unix: now,
            block_id_hex: None,
            block_height: None,
            note: None,
            last_error: Some("rate limited".into()),
            witness_id_hex: None,
            replaces_txid: None,
            replaced_by_txid: None,
            last_http_status: Some(429),
            retry_after_unix: Some(now + 60),
            raw_tx_hex: Some("00".into()),
            retry_attempts: 0,
        })
        .unwrap();
        j.save_atomic(&journal_path(dir.path())).unwrap();

        let filtered = filter_unreserved_utxos(dir.path(), &cid, "default", utxos).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, op2);

        let dummy_cfg = ConnectionConfig {
            api_addr: "127.0.0.1:1".parse().unwrap(),
            bearer_token: None,
            miner_ctrl_endpoint: None,
            miner_ctrl_token: None,
        };
        let err = retry_journal_tx(dir.path(), &dummy_cfg, "app-r09")
            .await
            .unwrap_err();
        assert!(err.contains("Retry-After active"), "unexpected err: {err}");
    }
}
