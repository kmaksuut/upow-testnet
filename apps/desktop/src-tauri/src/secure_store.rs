//! OS-user-scoped secure secret storage for desktop wallet auto-unlock.
//!
//! - Windows: user-scoped DPAPI (`CryptProtectData` / `CryptUnprotectData`) stored in
//!   `<data_dir>/wallets/wallet.key.dpapi`. Cannot be decrypted by other OS users.
//! - Unix: probes `secret-tool` (libsecret user keyring); if unavailable, cleanly reports
//!   `SecureStoreAvailability::Unavailable` so the UI asks the user for a one-time passphrase
//!   without blocking node startup or network sync.
//! - Passphrase bytes are always wrapped in `zeroize::Zeroizing`. Never logged or returned to WebView.

use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{compiler_fence, Ordering};

/// Volatile-wipes a mutable byte slice on drop or explicit call without external crates.
pub fn wipe_slice(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Owned byte buffer whose contents are volatile-zeroed when dropped.
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[cfg(test)]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for SecretBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for SecretBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        wipe_slice(&mut self.0);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SecureStoreBackend {
    WindowsDpapi,
    LinuxSecretService,
    Unavailable,
}

impl SecureStoreBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::WindowsDpapi => "windows_dpapi",
            Self::LinuxSecretService => "linux_secret_service",
            Self::Unavailable => "unavailable",
        }
    }
}

pub fn available_backend() -> SecureStoreBackend {
    #[cfg(windows)]
    {
        SecureStoreBackend::WindowsDpapi
    }
    #[cfg(not(windows))]
    {
        if std::process::Command::new("secret-tool")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            SecureStoreBackend::LinuxSecretService
        } else {
            SecureStoreBackend::Unavailable
        }
    }
}

#[cfg(windows)]
mod win_dpapi {
    use std::ffi::c_void;
    use std::ptr;

    use super::{wipe_slice, SecretBytes};

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let len = u32::try_from(plain.len()).map_err(|_| "secret too large".to_string())?;
        let in_blob = DataBlob {
            cb_data: len,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("DPAPI CryptProtectData failed".into());
        }
        let result = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let copied = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut c_void);
            copied
        };
        Ok(result)
    }

    pub fn unprotect(cipher: &[u8]) -> Result<SecretBytes, String> {
        let len = u32::try_from(cipher.len()).map_err(|_| "blob too large".to_string())?;
        let in_blob = DataBlob {
            cb_data: len,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return Err("DPAPI CryptUnprotectData failed".into());
        }
        let result = unsafe {
            let slice =
                std::slice::from_raw_parts_mut(out_blob.pb_data, out_blob.cb_data as usize);
            let copied = SecretBytes::new(slice.to_vec());
            wipe_slice(slice);
            LocalFree(out_blob.pb_data as *mut c_void);
            copied
        };
        Ok(result)
    }
}

pub fn dpapi_key_path(wallets_dir: &Path) -> std::path::PathBuf {
    wallets_dir.join("wallet.key.dpapi")
}

pub fn dpapi_account_key_path(wallets_dir: &Path, account_id: &str) -> std::path::PathBuf {
    if account_id == "default" {
        dpapi_key_path(wallets_dir)
    } else {
        wallets_dir.join(format!("acct_{account_id}.key.dpapi"))
    }
}

/// Seals a wallet passphrase into OS-user-scoped secure storage (no plaintext fallback!).
pub fn seal_passphrase(wallets_dir: &Path, passphrase: &[u8]) -> Result<SecureStoreBackend, String> {
    seal_account_passphrase(wallets_dir, "default", passphrase)
}

pub fn seal_account_passphrase(
    wallets_dir: &Path,
    account_id: &str,
    passphrase: &[u8],
) -> Result<SecureStoreBackend, String> {
    if passphrase.is_empty() {
        return Err("passphrase must not be empty".into());
    }
    if account_id.is_empty()
        || !account_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("invalid account_id".into());
    }
    #[cfg(windows)]
    {
        use std::io::Write;
        std::fs::create_dir_all(wallets_dir).map_err(|e| format!("create wallets dir: {e}"))?;
        let sealed = win_dpapi::protect(passphrase)?;
        let dst = dpapi_account_key_path(wallets_dir, account_id);
        let mut tmp = tempfile::Builder::new()
            .prefix("upow-dpapi-")
            .suffix(".tmp")
            .tempfile_in(wallets_dir)
            .map_err(|e| format!("tempfile failed: {e}"))?;
        tmp.as_file_mut()
            .write_all(&sealed)
            .map_err(|e| format!("write sealed key: {e}"))?;
        tmp.as_file_mut()
            .sync_all()
            .map_err(|e| format!("sync sealed key: {e}"))?;
        tmp.persist_noclobber(&dst)
            .map_err(|e| format!("persist sealed key: {}", e.error))?;
        Ok(SecureStoreBackend::WindowsDpapi)
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};
        if available_backend() != SecureStoreBackend::LinuxSecretService {
            return Err("OS secure keyring unavailable".into());
        }
        let account = if account_id == "default" {
            wallets_dir.to_string_lossy().to_string()
        } else {
            format!("{}#{}", wallets_dir.to_string_lossy(), account_id)
        };
        let mut child = Command::new("secret-tool")
            .args([
                "store",
                "--label=U-PoW Devnet Wallet",
                "service",
                "local.upow.devnet.desktop",
                "wallet_dir",
                &account,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("secret-tool spawn failed: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(passphrase)
                .map_err(|e| format!("secret-tool write failed: {e}"))?;
        }
        let status = child.wait().map_err(|e| format!("secret-tool wait failed: {e}"))?;
        if !status.success() {
            return Err("secret-tool store failed".into());
        }
        Ok(SecureStoreBackend::LinuxSecretService)
    }
}

/// Unseals a previously stored wallet passphrase into a `SecretBytes` buffer.
#[allow(dead_code)]
pub fn unseal_passphrase(wallets_dir: &Path) -> Result<SecretBytes, String> {
    unseal_account_passphrase(wallets_dir, "default")
}

pub fn unseal_account_passphrase(
    wallets_dir: &Path,
    account_id: &str,
) -> Result<SecretBytes, String> {
    if account_id.is_empty()
        || !account_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("invalid account_id".into());
    }
    #[cfg(windows)]
    {
        let p = dpapi_account_key_path(wallets_dir, account_id);
        let raw = std::fs::read(&p).map_err(|_| "sealed wallet key not found".to_string())?;
        if raw.is_empty() || raw.len() > 16 * 1024 {
            return Err("sealed wallet key size out of bounds".into());
        }
        win_dpapi::unprotect(&raw)
    }
    #[cfg(not(windows))]
    {
        use std::process::Command;
        if available_backend() != SecureStoreBackend::LinuxSecretService {
            return Err("OS secure keyring unavailable".into());
        }
        let account = if account_id == "default" {
            wallets_dir.to_string_lossy().to_string()
        } else {
            format!("{}#{}", wallets_dir.to_string_lossy(), account_id)
        };
        let out = Command::new("secret-tool")
            .args([
                "lookup",
                "service",
                "local.upow.devnet.desktop",
                "wallet_dir",
                &account,
            ])
            .output()
            .map_err(|e| format!("secret-tool lookup failed: {e}"))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err("sealed wallet key not found in keyring".into());
        }
        Ok(SecretBytes::new(out.stdout))
    }
}

pub fn has_sealed_passphrase(wallets_dir: &Path) -> bool {
    has_sealed_account_passphrase(wallets_dir, "default")
}

pub fn has_sealed_account_passphrase(wallets_dir: &Path, account_id: &str) -> bool {
    #[cfg(windows)]
    {
        dpapi_account_key_path(wallets_dir, account_id).is_file()
    }
    #[cfg(not(windows))]
    {
        unseal_account_passphrase(wallets_dir, account_id).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn dpapi_roundtrip_and_zeroize() {
        let dir = tempfile::tempdir().unwrap();
        let secret = b"upow-test-dpapi-passphrase-1234";
        let backend = seal_passphrase(dir.path(), secret).unwrap();
        assert_eq!(backend, SecureStoreBackend::WindowsDpapi);
        assert!(has_sealed_passphrase(dir.path()));
        let unsealed = unseal_passphrase(dir.path()).unwrap();
        assert_eq!(unsealed.as_slice(), secret);
        // Plaintext must NEVER appear on disk!
        let disk = std::fs::read(dpapi_key_path(dir.path())).unwrap();
        assert!(!disk.windows(secret.len()).any(|w| w == secret));
    }
}
