//! Standalone Android wallet & remote solo-miner bridge for `UPOW-TESTNET-2` (v1.0.2).
//!
//! Safety guarantees:
//! - NO embedded validator, NO `chain.db`, NO `remove_dir_all` on user data.
//! - K13 single-writer lock file + atomic temp-file write + `sync_all()` + parent dir fsync
//!   across create, switch, backup, and restore.
//! - Active network strictly pinned to `UPOW-TESTNET-2` (`ut21...` addresses; retired `utn1` rejected).
//! - Remote solo mining reuses `upow_miner::remote` (`1 x 128 MiB` scratch, K08 decimal string nonces,
//!   K12 coinbase Merkle proof verification, monotonic `session_gen` cancel).

pub mod jni_bridge;
pub use upow_miner::remote as remote_miner;
pub mod wallet_chain;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use upow_consensus::ChainManifest;
use upow_ipc::generate_ipc_token;
use upow_wallet::{AddressNetwork, WalletKeystore};

pub const APP_VERSION: &str = "1.0.8";
const DEFAULT_PROFILE_NAME: &str = "UPOW-TESTNET-2";

static WALLET_PROCESS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn process_mutex() -> &'static Mutex<()> {
    WALLET_PROCESS_LOCK.get_or_init(|| Mutex::new(()))
}

/// Cross-process + in-process single-writer guard for wallet mutations (K13).
struct WalletDirGuard<'a> {
    _proc: std::sync::MutexGuard<'a, ()>,
    lock_path: PathBuf,
}

impl<'a> WalletDirGuard<'a> {
    fn acquire(wallets_dir: &Path) -> Result<Self, String> {
        let proc_guard = process_mutex()
            .lock()
            .map_err(|_| "wallet mutex poisoned".to_string())?;
        std::fs::create_dir_all(wallets_dir).map_err(|e| format!("create wallets dir: {e}"))?;
        let lock_path = wallets_dir.join(".wallets.lock");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "pid={} ts={}", std::process::id(), unix_now_secs());
                    let _ = f.sync_all();
                    return Ok(Self {
                        _proc: proc_guard,
                        lock_path,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Recover stale lock file left behind by a hard crash (>30s old).
                    if let Ok(meta) = std::fs::metadata(&lock_path) {
                        if let Ok(mod_t) = meta.modified() {
                            if SystemTime::now()
                                .duration_since(mod_t)
                                .unwrap_or_default()
                                > Duration::from_secs(30)
                            {
                                let _ = std::fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err("wallet directory is busy; try again in a moment".into());
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => return Err(format!("acquire wallet lock: {e}")),
            }
        }
    }
}

impl Drop for WalletDirGuard<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

fn sync_parent_dir(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

pub fn network_manifest_json() -> String {
    let m = ChainManifest::active_network();
    serde_json::json!({
        "ok": true,
        "version": APP_VERSION,
        "network": m.network_name,
        "chain_id": m.chain_id.to_hex(),
        "genesis_id": m.genesis_id.to_hex(),
        "genesis_timestamp": m.genesis_timestamp,
        "hrp": AddressNetwork::active().hrp_str(),
        "target_spacing_secs": upow_primitives::TARGET_BLOCK_SPACING_SECS,
        "daa_half_life_secs": upow_primitives::DAA_HALF_LIFE_SECS,
        "coinbase_maturity": upow_primitives::COINBASE_MATURITY,
    })
    .to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PilotProfileV1 {
    pub schema_version: String,
    pub pilot_name: String,
    pub profile_version: u32,
    pub network_profile: String,
    pub expected_chain_id_hex: String,
    pub expected_genesis_id_hex: String,
    #[serde(default)]
    pub archive_peers: Vec<String>,
    #[serde(default)]
    pub archive_peer: Option<String>,
    #[serde(default)]
    pub gateway_https_url: Option<String>,
    #[serde(default)]
    pub gateway_https_urls: Vec<String>,
    #[serde(default)]
    pub vpn_mode: Option<String>,
    #[serde(default)]
    pub owner_label: Option<String>,
    #[serde(default)]
    pub profile_sha3_384: Option<String>,
}

pub fn validate_pilot_profile_json(raw_json: &str) -> Result<(PilotProfileV1, String), String> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("invalid profile JSON: {e}"))?;
    if let Some(obj) = val.as_object() {
        for forbidden in [
            "private_key",
            "secret_key",
            "passphrase",
            "password",
            "seed",
            "mnemonic",
            "bearer_token",
            "wg_private_key",
            "tailscale_auth_key",
            "gateway_token",
        ] {
            if obj.contains_key(forbidden) {
                return Err(format!(
                    "profile must not contain secret field '{forbidden}'"
                ));
            }
        }
    }
    let mut parsed: PilotProfileV1 =
        serde_json::from_value(val.clone()).map_err(|e| format!("invalid profile schema: {e}"))?;
    let manifest = ChainManifest::active_network();
    if parsed.schema_version != "upow-pilot-profile-v1" {
        return Err("unsupported schema_version".into());
    }
    if parsed.network_profile != DEFAULT_PROFILE_NAME {
        return Err("incompatible network_profile (expected UPOW-TESTNET-2)".into());
    }
    if parsed.expected_chain_id_hex.to_ascii_lowercase() != manifest.chain_id.to_hex() {
        return Err("chain_id mismatch".into());
    }
    if parsed.expected_genesis_id_hex.to_ascii_lowercase() != manifest.genesis_id.to_hex() {
        return Err("genesis_id mismatch".into());
    }
    if parsed.archive_peers.is_empty() {
        if let Some(single) = parsed
            .archive_peer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parsed.archive_peers.push(single.to_string());
        }
    }
    for p in &parsed.archive_peers {
        p.parse::<SocketAddr>()
            .map_err(|_| format!("invalid numeric peer address: {p}"))?;
    }
    let mut map = val.as_object().cloned().ok_or("profile must be object")?;
    map.remove("profile_sha3_384");
    let sorted: std::collections::BTreeMap<String, serde_json::Value> = map.into_iter().collect();
    let canon = serde_json::to_vec(&sorted).map_err(|e| e.to_string())?;
    let digest = upow_crypto::sha3_384(&canon).to_hex();
    if let Some(ref declared) = parsed.profile_sha3_384 {
        if !declared.is_empty() && declared.to_ascii_lowercase() != digest {
            return Err("profile_sha3_384 mismatch".into());
        }
    }
    Ok((parsed, digest))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AndroidWalletAccountMeta {
    pub id: String,
    pub label: String,
    pub address: String,
    pub owner_hex: String,
    pub keystore_file: String,
    pub created_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_op_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AndroidWalletRegistry {
    pub schema_version: u32,
    pub active_account_id: String,
    pub accounts: Vec<AndroidWalletAccountMeta>,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn registry_path(wallets_dir: &Path) -> PathBuf {
    wallets_dir.join("accounts.json")
}

pub(crate) fn load_wallet_registry(wallets_dir: &Path) -> Result<AndroidWalletRegistry, String> {
    let p = registry_path(wallets_dir);
    let mut reg = if p.is_file() {
        let raw = std::fs::read(&p).map_err(|e| format!("read accounts registry: {e}"))?;
        if raw.len() > 512 * 1024 {
            return Err("accounts registry exceeds size limit".into());
        }
        serde_json::from_slice::<AndroidWalletRegistry>(&raw)
            .map_err(|e| format!("invalid accounts registry: {e}"))?
    } else {
        AndroidWalletRegistry {
            schema_version: 2,
            active_account_id: String::new(),
            accounts: Vec::new(),
        }
    };
    if !reg.accounts.is_empty() && !reg.accounts.iter().any(|a| a.id == reg.active_account_id) {
        reg.active_account_id = reg.accounts[0].id.clone();
    }
    Ok(reg)
}

fn save_wallet_registry_atomic(
    wallets_dir: &Path,
    reg: &AndroidWalletRegistry,
) -> Result<(), String> {
    std::fs::create_dir_all(wallets_dir).map_err(|e| format!("create wallets dir: {e}"))?;
    let json = serde_json::to_vec_pretty(reg).map_err(|e| e.to_string())?;
    let final_path = registry_path(wallets_dir);
    let nonce: String = generate_ipc_token().chars().take(8).collect();
    let tmp_path = wallets_dir.join(format!("accounts.json.{nonce}.tmp"));
    {
        let mut f = File::create(&tmp_path).map_err(|e| format!("create accounts temp: {e}"))?;
        if let Err(e) = f.write_all(&json).and_then(|_| f.flush()).and_then(|_| f.sync_all()) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("write accounts temp: {e}"));
        }
    }
    if let Err(e) = std::fs::rename(&tmp_path, &final_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("commit accounts registry: {e}"));
    }
    sync_parent_dir(wallets_dir);
    Ok(())
}

pub fn list_wallet_accounts(wallets_dir: &str) -> Result<String, String> {
    let dir = PathBuf::from(wallets_dir.trim());
    if wallets_dir.trim().is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let reg = load_wallet_registry(&dir)?;
    Ok(serde_json::json!({
        "ok": true,
        "network": DEFAULT_PROFILE_NAME,
        "hrp": AddressNetwork::active().hrp_str(),
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

pub fn create_wallet_account(
    wallets_dir: &str,
    label: &str,
    passphrase: &str,
) -> Result<String, String> {
    create_wallet_account_with_op(wallets_dir, label, passphrase, "")
}

pub fn create_wallet_account_with_op(
    wallets_dir: &str,
    label: &str,
    passphrase: &str,
    op_id: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    if passphrase.len() < 8 {
        return Err("password must contain at least 8 characters".into());
    }
    let clean_op_id = op_id.trim();
    let dir = PathBuf::from(dir_str);
    let _guard = WalletDirGuard::acquire(&dir)?;
    let mut reg = load_wallet_registry(&dir)?;
    if !clean_op_id.is_empty() {
        if let Some(existing) = reg
            .accounts
            .iter()
            .find(|a| a.pending_op_id.as_deref() == Some(clean_op_id))
            .cloned()
        {
            return Ok(serde_json::json!({
                "ok": true,
                "already_existed": true,
                "created": existing,
                "active_account_id": reg.active_account_id,
                "accounts": reg.accounts,
            })
            .to_string());
        }
    }
    let trimmed_label = label.trim();
    let clean_label = if trimmed_label.is_empty() {
        format!("Account {}", reg.accounts.len() + 1)
    } else if trimmed_label.chars().count() > 48 {
        return Err("account label cannot exceed 48 characters".into());
    } else {
        trimmed_label.to_string()
    };

    let (id, ks_name) = if reg.accounts.is_empty() && !dir.join("default.wallet.json").exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let mut aid: String = generate_ipc_token().chars().take(12).collect();
        while reg.accounts.iter().any(|a| a.id == aid)
            || dir.join(format!("acct_{aid}.wallet.json")).exists()
        {
            aid = generate_ipc_token().chars().take(12).collect();
        }
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };

    let wpath = dir.join(&ks_name);
    let ks = WalletKeystore::generate(AddressNetwork::active())
        .map_err(|e| format!("could not create wallet: {e}"))?;
    ks.save_encrypted_noclobber(&wpath, passphrase.as_bytes())
        .map_err(|e| format!("could not encrypt and save wallet: {e}"))?;
    sync_parent_dir(&dir);

    let meta = AndroidWalletAccountMeta {
        id: id.clone(),
        label: clean_label,
        address: ks.address.clone(),
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
        pending_op_id: if clean_op_id.is_empty() {
            None
        } else {
            Some(clean_op_id.to_string())
        },
    };
    reg.accounts.push(meta.clone());
    reg.active_account_id = id;
    if let Err(e) = save_wallet_registry_atomic(&dir, &reg) {
        let _ = std::fs::remove_file(&wpath);
        sync_parent_dir(&dir);
        return Err(e);
    }

    Ok(serde_json::json!({
        "ok": true,
        "created": meta,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

pub fn set_active_wallet_account(wallets_dir: &str, account_id: &str) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let id = account_id.trim();
    let dir = PathBuf::from(dir_str);
    let _guard = WalletDirGuard::acquire(&dir)?;
    let mut reg = load_wallet_registry(&dir)?;
    if !reg.accounts.iter().any(|a| a.id == id) {
        return Err("selected account not found".into());
    }
    reg.active_account_id = id.to_string();
    save_wallet_registry_atomic(&dir, &reg)?;
    Ok(serde_json::json!({
        "ok": true,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

pub fn export_wallet_recovery(
    wallets_dir: &str,
    account_id: &str,
    current_passphrase: &str,
    backup_passphrase: &str,
) -> Result<String, String> {
    if backup_passphrase.len() < 8 {
        return Err("backup password requires at least 8 characters".into());
    }
    let dir = PathBuf::from(wallets_dir.trim());
    let _guard = WalletDirGuard::acquire(&dir)?;
    let reg = load_wallet_registry(&dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id.trim())
        .ok_or_else(|| "selected account not found".to_string())?;
    let name = Path::new(&acct.keystore_file);
    if name.file_name() != Some(name.as_os_str()) {
        return Err("invalid wallet filename".into());
    }
    let ks = WalletKeystore::load_encrypted(&dir.join(name), current_passphrase.as_bytes())
        .map_err(|e| format!("could not open account: {e}"))?;
    let json = ks
        .export_encrypted_json(backup_passphrase.as_bytes())
        .map_err(|e| format!("backup failed: {e}"))?;
    let code = ks
        .export_recovery_code(backup_passphrase.as_bytes())
        .map_err(|e| format!("could not generate recovery code: {e}"))?;
    Ok(serde_json::json!({
        "ok": true,
        "account_id": acct.id,
        "label": acct.label,
        "address": ks.address,
        "recovery_code": code,
        "keystore_json": json,
    })
    .to_string())
}

pub fn import_wallet_recovery(
    wallets_dir: &str,
    code_or_json: &str,
    recovery_passphrase: &str,
    label: &str,
    local_seal_passphrase: &str,
) -> Result<String, String> {
    import_wallet_recovery_with_op(
        wallets_dir,
        code_or_json,
        recovery_passphrase,
        label,
        local_seal_passphrase,
        "",
    )
}

pub fn import_wallet_recovery_with_op(
    wallets_dir: &str,
    code_or_json: &str,
    recovery_passphrase: &str,
    label: &str,
    local_seal_passphrase: &str,
    op_id: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    if local_seal_passphrase.len() < 8 {
        return Err("local password requires at least 8 characters".into());
    }
    let clean_op_id = op_id.trim();
    let ks = WalletKeystore::from_recovery_code(code_or_json, recovery_passphrase.as_bytes())
        .map_err(|e| format!("recovery verification failed: {e}"))?;
    if ks.network != AddressNetwork::active() {
        return Err(format!(
            "network mismatch: only {} ({}1) accounts can be imported",
            DEFAULT_PROFILE_NAME,
            AddressNetwork::active().hrp_str()
        ));
    }
    let dir = PathBuf::from(dir_str);
    let _guard = WalletDirGuard::acquire(&dir)?;
    let mut reg = load_wallet_registry(&dir)?;
    if !clean_op_id.is_empty() {
        if let Some(existing) = reg
            .accounts
            .iter()
            .find(|a| a.pending_op_id.as_deref() == Some(clean_op_id))
            .cloned()
        {
            return Ok(serde_json::json!({
                "ok": true,
                "already_existed": true,
                "created": existing,
                "active_account_id": reg.active_account_id,
                "accounts": reg.accounts,
            })
            .to_string());
        }
    }
    if reg
        .accounts
        .iter()
        .any(|a| a.address == ks.address || a.owner_hex == ks.owner.to_hex())
    {
        return Err("account already exists (duplicate import blocked)".into());
    }
    let trimmed_label = label.trim();
    let clean_label = if trimmed_label.is_empty() {
        format!("Restored {}", reg.accounts.len() + 1)
    } else if trimmed_label.chars().count() > 48 {
        return Err("account label cannot exceed 48 characters".into());
    } else {
        trimmed_label.to_string()
    };
    let (id, ks_name) = if reg.accounts.is_empty() && !dir.join("default.wallet.json").exists() {
        ("default".to_string(), "default.wallet.json".to_string())
    } else {
        let mut aid: String = generate_ipc_token().chars().take(12).collect();
        while reg.accounts.iter().any(|a| a.id == aid)
            || dir.join(format!("acct_{aid}.wallet.json")).exists()
        {
            aid = generate_ipc_token().chars().take(12).collect();
        }
        (aid.clone(), format!("acct_{aid}.wallet.json"))
    };
    let wpath = dir.join(&ks_name);
    ks.save_encrypted_noclobber(&wpath, local_seal_passphrase.as_bytes())
        .map_err(|e| format!("could not save restored account: {e}"))?;
    sync_parent_dir(&dir);
    let meta = AndroidWalletAccountMeta {
        id: id.clone(),
        label: clean_label,
        address: ks.address.clone(),
        owner_hex: ks.owner.to_hex(),
        keystore_file: ks_name,
        created_at_unix: unix_now_secs(),
        pending_op_id: if clean_op_id.is_empty() {
            None
        } else {
            Some(clean_op_id.to_string())
        },
    };
    reg.accounts.push(meta.clone());
    reg.active_account_id = id;
    if let Err(e) = save_wallet_registry_atomic(&dir, &reg) {
        let _ = std::fs::remove_file(&wpath);
        sync_parent_dir(&dir);
        return Err(e);
    }
    Ok(serde_json::json!({
        "ok": true,
        "created": meta,
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

/// K07: Re-opens an encrypted keystore file and verifies owner/address match before finalization.
pub fn verify_wallet_reopen(
    wallets_dir: &str,
    account_id: &str,
    passphrase: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let dir = PathBuf::from(dir_str);
    let reg = load_wallet_registry(&dir)?;
    let acct = reg
        .accounts
        .iter()
        .find(|a| a.id == account_id.trim())
        .ok_or_else(|| "selected account not found".to_string())?;
    let name = Path::new(&acct.keystore_file);
    if name.file_name() != Some(name.as_os_str()) {
        return Err("invalid wallet filename".into());
    }
    let ks = WalletKeystore::load_encrypted(&dir.join(name), passphrase.as_bytes())
        .map_err(|e| format!("wallet reopen verification failed: {e}"))?;
    if ks.owner.to_hex() != acct.owner_hex || ks.address != acct.address {
        return Err("wallet reopen mismatch: key does not match account metadata".into());
    }
    Ok(serde_json::json!({
        "ok": true,
        "account_id": acct.id,
        "address": ks.address,
        "owner_hex": ks.owner.to_hex(),
        "pending_op_id": acct.pending_op_id,
    })
    .to_string())
}

/// K07: Clears `pending_op_id` atomically after reopen verification and AndroidKeyStore binding succeed.
pub fn finalize_wallet_account(
    wallets_dir: &str,
    account_id: &str,
    op_id: &str,
) -> Result<String, String> {
    let dir_str = wallets_dir.trim();
    if dir_str.is_empty() {
        return Err("wallet directory cannot be empty".into());
    }
    let clean_op = op_id.trim();
    let dir = PathBuf::from(dir_str);
    let _guard = WalletDirGuard::acquire(&dir)?;
    let mut reg = load_wallet_registry(&dir)?;
    let acct = reg
        .accounts
        .iter_mut()
        .find(|a| a.id == account_id.trim())
        .ok_or_else(|| "selected account not found".to_string())?;
    if let Some(ref existing_op) = acct.pending_op_id {
        if !clean_op.is_empty() && existing_op != clean_op {
            return Err(format!(
                "pending_op_id mismatch: account expects '{existing_op}', got '{clean_op}'"
            ));
        }
        acct.pending_op_id = None;
        let updated = acct.clone();
        save_wallet_registry_atomic(&dir, &reg)?;
        return Ok(serde_json::json!({
            "ok": true,
            "finalized": updated,
            "active_account_id": reg.active_account_id,
            "accounts": reg.accounts,
        })
        .to_string());
    }
    Ok(serde_json::json!({
        "ok": true,
        "already_finalized": true,
        "finalized": acct.clone(),
        "active_account_id": reg.active_account_id,
        "accounts": reg.accounts,
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_testnet2() {
        let v: serde_json::Value = serde_json::from_str(&network_manifest_json()).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["network"], "UPOW-TESTNET-2");
        assert_eq!(v["hrp"], "ut2");
        assert_eq!(v["version"], "1.0.8");
    }

    #[test]
    fn k07_pending_op_id_reopen_and_finalize() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let created: serde_json::Value = serde_json::from_str(
            &create_wallet_account_with_op(dir, "Staged", "password1234", "op-abc-123").unwrap(),
        )
        .unwrap();
        let id = created["created"]["id"].as_str().unwrap();
        assert_eq!(created["created"]["pending_op_id"], "op-abc-123");

        // Idempotent retry with same op_id returns existing account
        let retry: serde_json::Value = serde_json::from_str(
            &create_wallet_account_with_op(dir, "Staged", "password1234", "op-abc-123").unwrap(),
        )
        .unwrap();
        assert_eq!(retry["already_existed"], true);
        assert_eq!(retry["created"]["id"], id);

        // Wrong passphrase fails reopen verification
        assert!(verify_wallet_reopen(dir, id, "wrongpass99").is_err());

        // Correct passphrase verifies reopen
        let reop: serde_json::Value =
            serde_json::from_str(&verify_wallet_reopen(dir, id, "password1234").unwrap()).unwrap();
        assert_eq!(reop["ok"], true);
        assert_eq!(reop["pending_op_id"], "op-abc-123");

        // Mismatched op_id rejected on finalize
        assert!(finalize_wallet_account(dir, id, "op-wrong").is_err());

        // Matching op_id clears pending_op_id atomically
        let fin: serde_json::Value =
            serde_json::from_str(&finalize_wallet_account(dir, id, "op-abc-123").unwrap()).unwrap();
        assert_eq!(fin["ok"], true);
        assert!(fin["finalized"]["pending_op_id"].is_null());
    }

    #[test]
    fn k13_create_export_import_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_str().unwrap();
        let created: serde_json::Value =
            serde_json::from_str(&create_wallet_account(dir, "Primary", "password1234").unwrap())
                .unwrap();
        assert!(created["created"]["address"].as_str().unwrap().starts_with("ut21"));
        let id = created["created"]["id"].as_str().unwrap();
        let exp: serde_json::Value = serde_json::from_str(
            &export_wallet_recovery(dir, id, "password1234", "backup5678").unwrap(),
        )
        .unwrap();
        let code = exp["recovery_code"].as_str().unwrap();
        // Duplicate import blocked
        assert!(import_wallet_recovery(dir, code, "backup5678", "Dup", "localpass9").is_err());
        // Import into clean dir succeeds
        let tmp2 = tempfile::tempdir().unwrap();
        let imp: serde_json::Value = serde_json::from_str(
            &import_wallet_recovery(tmp2.path().to_str().unwrap(), code, "backup5678", "Restored", "localpass9").unwrap(),
        )
        .unwrap();
        assert_eq!(imp["created"]["address"], created["created"]["address"]);
    }
}
