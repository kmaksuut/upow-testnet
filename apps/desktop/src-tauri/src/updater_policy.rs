//! Independent Desktop Update Policy & Continuous Delivery Verifier (Section 10.1).
//!
//! Enforces:
//! - Independent `desktop-v*` release tags and separate Desktop vs Node version checks.
//! - Channel separation: `stable` (default), `beta` (alias `testnet-prerelease`), `nightly`.
//! - Strict SemVer precedence (rejects downgrade and same-version installs).
//! - Platform, network (`UPOW-TESTNET-2`), HTTPS URL, signature, and optional SHA-256 checks.
//! - Active-operation guard (never force-restart during signing or active mining).
//! - User decision state machine: `UpdateNow`, `InstallOnExit`, `RemindLater`, `SkipVersion`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use upow_crypto::agility::PolicyFloorState;
use upow_crypto::release_manifest::{
    commit_release_floor, sha384_file_hex, verify_artifact_file, verify_release_manifest,
    ReleaseArtifactEntry, ReleaseArtifactRole, ReleaseManifestV1, ReleaseVerifyRequest,
};
use upow_crypto::sha3_384;

pub const TRUSTED_RELEASE_ORIGIN: &str = "https://github.com/kmaksuut/upow-testnet";
pub const EXPECTED_UPDATE_NETWORK: &str = "UPOW-TESTNET-2";
pub const EXPECTED_UPDATE_PLATFORM: &str = "windows-x86_64";
pub const MAX_INSTALLER_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub const SFX_V4_MAGIC: &[u8; 16] = b"TCI_SFX_V4\0\x04\xfe\x20\x26\0";
pub const SFX_V4_FOOTER_SIZE: usize = 216;

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Nightly => "nightly",
        }
    }
}

pub fn update_policy_floor_path(data_dir: &Path) -> PathBuf {
    data_dir.join("update_policy_floor.json")
}

/// Checks whether a staged Windows installer carries a valid SFX V4 footer magic/boundary
/// (rejecting unsigned V1/V2 and classical-only V3 packages before handoff).
pub fn has_sfx_v4_footer(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return false;
    };
    if len < SFX_V4_FOOTER_SIZE as u64 {
        return false;
    }
    if f.seek(SeekFrom::End(-(SFX_V4_FOOTER_SIZE as i64))).is_err() {
        return false;
    }
    let mut footer = [0u8; SFX_V4_FOOTER_SIZE];
    if f.read_exact(&mut footer).is_err() {
        return false;
    }
    &footer[200..216] == SFX_V4_MAGIC
}

#[derive(Clone, Debug)]
pub struct VerifiedUpdateSession {
    pub manifest: ReleaseManifestV1,
    pub artifact: ReleaseArtifactEntry,
    pub manifest_raw_bytes: Vec<u8>,
    pub signature_hex: String,
    pub staged_path: Option<PathBuf>,
    pub verified_sha384_hex: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateStepStatusDto {
    pub stage: String, // "checked" | "downloaded" | "verified" | "installed" | "up_to_date" | "rejected"
    pub channel: String,
    pub version: Option<String>,
    pub asset_name: Option<String>,
    pub byte_size: Option<String>,
    pub sha384_hex: Option<String>,
    pub release_sequence: Option<String>,
    pub key_id_hex: Option<String>,
    pub mining_active: bool,
    pub sfx_v4_ok: bool,
    pub reason: String,
}

/// Rejects ANY caller/UI-supplied URL or digest override (K04).
pub fn reject_ui_supplied_override(url: Option<&str>, digest: Option<&str>) -> Result<(), String> {
    if url.is_some_and(|s| !s.trim().is_empty()) {
        return Err("UI-supplied update URL is forbidden; updates must come from a verified ML-DSA-87 manifest".into());
    }
    if digest.is_some_and(|s| !s.trim().is_empty()) {
        return Err("UI-supplied update digest is forbidden; digests must come from a verified ML-DSA-87 manifest".into());
    }
    Ok(())
}

/// Parses pinned ML-DSA-87 release root public keys compiled into the binary (or empty when none pinned).
/// Fail-closed: if no trusted root key is configured, manifest verification ALWAYS rejects!
pub fn compiled_pinned_release_roots() -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    if let Some(hex_pk) = option_env!("UPOW_RELEASE_ROOT_MLDSA87_PK_HEX") {
        let clean = hex_pk.trim();
        if let Ok(raw) = hex::decode(clean) {
            if let Ok(pk) = upow_crypto::mldsa87::MlDsa87PublicKey::from_bytes(&raw) {
                map.insert(pk.key_id_hex(), pk.as_bytes().to_vec());
            }
        }
    }
    map
}

/// Real detached ML-DSA-87 manifest verification + rollback floor check (K04, PQ03).
#[allow(clippy::too_many_arguments)]
pub fn verify_manifest_for_desktop(
    manifest_raw: &[u8],
    signature_hex: &str,
    pinned_roots: &BTreeMap<String, Vec<u8>>,
    floor_path: &Path,
    channel: UpdateChannel,
    current_version: &str,
    now_unix: u64,
    active_operations_busy: bool,
) -> Result<(VerifiedUpdateSession, UpdateCheckOutcome), String> {
    if active_operations_busy {
        return Err("active_operations_must_finish_first".into());
    }
    if pinned_roots.is_empty() {
        return Err("missing_pinned_release_root_key".into());
    }
    if manifest_raw.is_empty() {
        return Err("missing_manifest".into());
    }
    if signature_hex.trim().is_empty() {
        return Err("missing_manifest_signature".into());
    }
    let mut floor = PolicyFloorState::load_or_default(floor_path)
        .map_err(|e| format!("policy_floor_corrupt: {e}"))?;
    let req = ReleaseVerifyRequest {
        expected_network: EXPECTED_UPDATE_NETWORK,
        expected_channel: channel.as_str(),
        expected_platform: EXPECTED_UPDATE_PLATFORM,
        expected_source_origin: TRUSTED_RELEASE_ORIGIN,
        now_unix,
        current_version: Some(current_version),
    };
    let manifest = verify_release_manifest(manifest_raw, signature_hex, pinned_roots, &mut floor, &req)
        .map_err(|e| e.to_string())?;
    if !matches!(is_newer_version(current_version, &manifest.version), Ok(true)) {
        return Err("not_newer_than_current".into());
    }
    let artifact = manifest
        .artifacts
        .iter()
        .find(|a| a.role == ReleaseArtifactRole::Installer && is_safe_windows_setup_name(&a.name))
        .cloned()
        .ok_or_else(|| "manifest_missing_windows_installer_artifact".to_string())?;
    if !is_safe_github_release_url(&artifact.url) {
        return Err("artifact_url_not_allowlisted".into());
    }
    if artifact.byte_size > MAX_INSTALLER_DOWNLOAD_BYTES {
        return Err("artifact_exceeds_max_size".into());
    }
    let outcome = UpdateCheckOutcome {
        eligible: true,
        reason: "manifest_verified_mldsa87".into(),
        version: manifest.version.clone(),
        channel,
        skipped: false,
        deferred_until_exit: false,
    };
    Ok((
        VerifiedUpdateSession {
            manifest,
            artifact,
            manifest_raw_bytes: manifest_raw.to_vec(),
            signature_hex: signature_hex.trim().to_string(),
            staged_path: None,
            verified_sha384_hex: None,
        },
        outcome,
    ))
}

/// Verifies the downloaded artifact file against the verified manifest entry AND checks SFX V4 footer.
pub fn verify_staged_installer_file(
    session: &mut VerifiedUpdateSession,
    staged_path: &Path,
    require_sfx_v4: bool,
) -> Result<(), String> {
    verify_artifact_file(staged_path, &session.artifact).map_err(|e| e.to_string())?;
    if require_sfx_v4 && !has_sfx_v4_footer(staged_path) {
        return Err("installer_missing_sfx_v4_footer".into());
    }
    let (_sz, sha384) = sha384_file_hex(staged_path).map_err(|e| e.to_string())?;
    session.staged_path = Some(staged_path.to_path_buf());
    session.verified_sha384_hex = Some(sha384);
    Ok(())
}

/// Pre-handoff re-hash + rollback floor commit right before stopping node and launching installer.
pub fn pre_handoff_reverify_and_commit_floor(
    session: &VerifiedUpdateSession,
    floor_path: &Path,
    now_unix: u64,
    require_sfx_v4: bool,
) -> Result<PathBuf, String> {
    let path = session
        .staged_path
        .as_ref()
        .ok_or_else(|| "no_staged_verified_installer".to_string())?;
    let expected_sha384 = session
        .verified_sha384_hex
        .as_deref()
        .ok_or_else(|| "missing_verified_sha384_state".to_string())?;
    // Verify file is not a symlink/reparse point and still matches exact manifest size & SHA-384.
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("stat staged installer: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("staged_installer_not_regular_file".into());
    }
    verify_artifact_file(path, &session.artifact).map_err(|e| e.to_string())?;
    let (_sz, live_sha384) = sha384_file_hex(path).map_err(|e| e.to_string())?;
    if live_sha384 != expected_sha384 {
        return Err("post_verification_file_swap_detected".into());
    }
    if require_sfx_v4 && !has_sfx_v4_footer(path) {
        return Err("installer_missing_sfx_v4_footer".into());
    }
    let mut floor = PolicyFloorState::load_or_default(floor_path)
        .map_err(|e| format!("policy_floor_corrupt: {e}"))?;
    commit_release_floor(&mut floor, &session.manifest, now_unix);
    floor.save_atomic(floor_path).map_err(|e| format!("policy_floor_save: {e}"))?;
    Ok(path.clone())
}

/// Trait hooks for unit-testing zero launches/stops on verification failures (K04, PQ03).
pub trait UpdateLifecycleHooks {
    fn stop_node(&mut self) -> Result<(), String>;
    fn launch_installer(&mut self, path: &Path) -> Result<(), String>;
}

/// Executes Install ONLY after pre-handoff re-hash, SFX V4 check, and durable floor commit succeed.
pub fn install_verified_session_with_hooks(
    session: &VerifiedUpdateSession,
    floor_path: &Path,
    now_unix: u64,
    active_operations_busy: bool,
    require_sfx_v4: bool,
    hooks: &mut dyn UpdateLifecycleHooks,
) -> Result<PathBuf, String> {
    if active_operations_busy {
        return Err("active_operations_must_finish_first".into());
    }
    let verified_path =
        pre_handoff_reverify_and_commit_floor(session, floor_path, now_unix, require_sfx_v4)?;
    hooks.stop_node()?;
    hooks.launch_installer(&verified_path)?;
    Ok(verified_path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    #[serde(alias = "testnet-prerelease")]
    Beta,
    Nightly,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DesktopUpdatePrefs {
    #[serde(default)]
    pub channel: UpdateChannel,
    #[serde(default)]
    pub auto_download: bool,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub install_on_exit_version: Option<String>,
    #[serde(default)]
    pub remind_later_until_unix: Option<u64>,
}

impl Default for DesktopUpdatePrefs {
    fn default() -> Self {
        Self {
            channel: UpdateChannel::Stable,
            auto_download: false,
            skipped_version: None,
            install_on_exit_version: None,
            remind_later_until_unix: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateDecisionAction {
    UpdateNow,
    InstallOnExit,
    RemindLater,
    SkipVersion,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateManifestCandidate {
    pub version: String,
    pub channel: UpdateChannel,
    pub network: String,
    pub platform: String,
    pub draft: bool,
    pub prerelease: bool,
    pub download_url: String,
    pub signature: String,
    pub sha256: Option<String>,
    #[serde(default)]
    pub min_node_version: Option<String>,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCheckOutcome {
    pub eligible: bool,
    pub reason: String,
    pub version: String,
    pub channel: UpdateChannel,
    pub skipped: bool,
    pub deferred_until_exit: bool,
}

pub fn update_prefs_path(data_dir: &Path) -> PathBuf {
    data_dir.join("desktop_update_prefs.json")
}

pub fn load_update_prefs(data_dir: &Path) -> DesktopUpdatePrefs {
    let p = update_prefs_path(data_dir);
    if !p.is_file() {
        return DesktopUpdatePrefs::default();
    }
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<DesktopUpdatePrefs>(&s).ok())
        .unwrap_or_default()
}

pub fn save_update_prefs(data_dir: &Path, prefs: &DesktopUpdatePrefs) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("create data dir: {e}"))?;
    let p = update_prefs_path(data_dir);
    let json = serde_json::to_vec_pretty(prefs).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(data_dir).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut tmp, &json).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(&p).map_err(|e| e.error.to_string())?;
    Ok(())
}

pub fn apply_update_decision(
    prefs: &mut DesktopUpdatePrefs,
    candidate_version: &str,
    action: UpdateDecisionAction,
    now_unix: u64,
) {
    let norm = candidate_version
        .trim()
        .trim_start_matches("desktop-v")
        .trim_start_matches('v')
        .to_string();
    match action {
        UpdateDecisionAction::SkipVersion => {
            prefs.skipped_version = Some(norm);
        }
        UpdateDecisionAction::InstallOnExit => {
            prefs.install_on_exit_version = Some(norm);
        }
        UpdateDecisionAction::RemindLater => {
            prefs.remind_later_until_unix = Some(now_unix.saturating_add(86_400));
        }
        UpdateDecisionAction::UpdateNow => {
            prefs.install_on_exit_version = None;
            prefs.remind_later_until_unix = None;
        }
    }
}

pub fn parse_semver(s: &str) -> Result<(u64, u64, u64, Option<String>), String> {
    let trimmed = s
        .trim()
        .trim_start_matches("desktop-v")
        .trim_start_matches('v');
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let maj = parts
        .next()
        .ok_or("missing major")?
        .parse::<u64>()
        .map_err(|_| "bad major")?;
    let min = parts
        .next()
        .ok_or("missing minor")?
        .parse::<u64>()
        .map_err(|_| "bad minor")?;
    let pat = parts
        .next()
        .ok_or("missing patch")?
        .parse::<u64>()
        .map_err(|_| "bad patch")?;
    if parts.next().is_some() {
        return Err("too many version components".into());
    }
    Ok((maj, min, pat, pre))
}

pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool, String> {
    let (cmaj, cmin, cpat, cpre) = parse_semver(current)?;
    let (nmaj, nmin, npat, npre) = parse_semver(candidate)?;
    match (nmaj, nmin, npat).cmp(&(cmaj, cmin, cpat)) {
        std::cmp::Ordering::Greater => Ok(true),
        std::cmp::Ordering::Less => Ok(false),
        std::cmp::Ordering::Equal => match (cpre, npre) {
            (Some(_), None) => Ok(true),
            (None, Some(_)) => Ok(false),
            (Some(a), Some(b)) => Ok(b > a),
            (None, None) => Ok(false),
        },
    }
}

/// Pure Rust FIPS 180-4 SHA-256 (zero external crate dependency).
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buf = Vec::with_capacity(data.len() + 72);
    buf.extend_from_slice(data);
    buf.push(0x80);
    while (buf.len() % 64) != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

pub fn verify_digest_hex(payload: &[u8], expected_hex: &str) -> bool {
    let clean = expected_hex.trim().to_ascii_lowercase();
    if clean.len() == 96 {
        sha3_384(payload).to_hex() == clean
    } else if clean.len() == 64 {
        sha256_hex(payload) == clean
    } else {
        false
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrereleaseUpdateCheckDto {
    pub available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_tag: Option<String>,
    pub asset_name: Option<String>,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub release_notes: Option<String>,
    pub mining_active: bool,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPrereleaseAsset {
    pub tag_name: String,
    pub version: String,
    pub asset_name: String,
    pub download_url: String,
    pub sha256sums_url: Option<String>,
    pub notes: String,
}

pub fn is_safe_github_release_url(url: &str) -> bool {
    url.starts_with("https://github.com/kmaksuut/upow-testnet/releases/download/")
        && !url.contains("..")
        && !url.contains(' ')
}

pub fn is_safe_windows_setup_name(name: &str) -> bool {
    let n = name.trim();
    n.starts_with("upow-desktop-")
        && n.ends_with("-x64-setup.exe")
        && !n.contains('/')
        && !n.contains('\\')
        && !n.contains("..")
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

pub fn parse_sha256sums_entry(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?.to_ascii_lowercase();
        let file = parts.next()?.trim_start_matches('*');
        if file == asset_name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash);
        }
    }
    None
}

/// Strictly selects the highest-SemVer published GitHub pre-release newer than `current_version`.
pub fn parse_github_prerelease_windows(
    releases_json: &str,
    current_version: &str,
) -> Result<Option<ParsedPrereleaseAsset>, String> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(releases_json).map_err(|e| format!("invalid releases json: {e}"))?;
    let mut best: Option<ParsedPrereleaseAsset> = None;
    for rel in arr {
        let is_draft = rel["draft"].as_bool().unwrap_or(true);
        let is_pre = rel["prerelease"].as_bool().unwrap_or(false);
        if is_draft || !is_pre {
            continue;
        }
        let tag = rel["tag_name"].as_str().unwrap_or("").trim();
        let ver = tag
            .trim_start_matches("desktop-v")
            .trim_start_matches('v')
            .to_string();
        if parse_semver(&ver).is_err() {
            continue;
        }
        if !matches!(is_newer_version(current_version, &ver), Ok(true)) {
            continue;
        }
        let Some(assets) = rel["assets"].as_array() else {
            continue;
        };
        let mut setup_asset: Option<(String, String)> = None;
        let mut sums_url: Option<String> = None;
        for a in assets {
            let name = a["name"].as_str().unwrap_or("").trim();
            let url = a["browser_download_url"].as_str().unwrap_or("").trim();
            if !is_safe_github_release_url(url) {
                continue;
            }
            if is_safe_windows_setup_name(name) {
                setup_asset = Some((name.to_string(), url.to_string()));
            } else if name.eq_ignore_ascii_case("SHA256SUMS.txt") || name.eq_ignore_ascii_case("SHA256SUMS") {
                sums_url = Some(url.to_string());
            }
        }
        let Some((asset_name, download_url)) = setup_asset else {
            continue;
        };
        let notes = rel["body"].as_str().unwrap_or("").trim().chars().take(1200).collect();
        let candidate = ParsedPrereleaseAsset {
            tag_name: tag.to_string(),
            version: ver,
            asset_name,
            download_url,
            sha256sums_url: sums_url,
            notes,
        };
        let replace = match &best {
            None => true,
            Some(prev) => matches!(is_newer_version(&prev.version, &candidate.version), Ok(true)),
        };
        if replace {
            best = Some(candidate);
        }
    }
    Ok(best)
}

pub fn evaluate_update_candidate(
    current_version: &str,
    active_channel: UpdateChannel,
    expected_network: &str,
    expected_platform: &str,
    cand: &UpdateManifestCandidate,
    active_operations_busy: bool,
) -> UpdateCheckOutcome {
    evaluate_update_candidate_with_prefs(
        current_version,
        &DesktopUpdatePrefs {
            channel: active_channel,
            ..Default::default()
        },
        expected_network,
        expected_platform,
        None,
        cand,
        active_operations_busy,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_update_candidate_with_prefs(
    current_version: &str,
    prefs: &DesktopUpdatePrefs,
    expected_network: &str,
    expected_platform: &str,
    current_node_version: Option<&str>,
    cand: &UpdateManifestCandidate,
    active_operations_busy: bool,
    now_unix: u64,
) -> UpdateCheckOutcome {
    let norm_cand = cand
        .version
        .trim()
        .trim_start_matches("desktop-v")
        .trim_start_matches('v')
        .to_string();
    let reject = |reason: &str| UpdateCheckOutcome {
        eligible: false,
        reason: reason.to_string(),
        version: norm_cand.clone(),
        channel: cand.channel,
        skipped: false,
        deferred_until_exit: false,
    };

    if cand.draft {
        return reject("draft_release_rejected");
    }
    if cand.channel != prefs.channel {
        return reject("channel_mismatch");
    }
    if prefs.channel == UpdateChannel::Stable && cand.prerelease {
        return reject("prerelease_on_stable_channel_rejected");
    }
    if cand.network != expected_network {
        return reject("network_mismatch");
    }
    if cand.platform != expected_platform {
        return reject("platform_mismatch");
    }
    if !cand.download_url.starts_with("https://") {
        return reject("insecure_download_url");
    }
    // K04/PQ03: legacy candidate evaluation strictly fails closed unless routed through
    // `verify_manifest_for_desktop` with a real detached ML-DSA-87 signature and pinned root.
    let _ = cand.signature.len();
    if let Some(ref min_node) = cand.min_node_version {
        if let Some(cur_node) = current_node_version {
            if let Ok(true) = is_newer_version(cur_node, min_node) {
                return reject("node_version_incompatible");
            }
        }
    }
    match is_newer_version(current_version, &cand.version) {
        Ok(true) => {}
        Ok(false) => return reject("not_newer_than_current"),
        Err(_) => return reject("invalid_semver"),
    }
    if prefs.skipped_version.as_deref() == Some(norm_cand.as_str()) {
        return UpdateCheckOutcome {
            eligible: false,
            reason: "version_skipped_by_user".into(),
            version: norm_cand,
            channel: cand.channel,
            skipped: true,
            deferred_until_exit: false,
        };
    }
    if let Some(until) = prefs.remind_later_until_unix {
        if now_unix > 0 && now_unix < until {
            return reject("snoozed_remind_later");
        }
    }
    let deferred_until_exit = prefs.install_on_exit_version.as_deref() == Some(norm_cand.as_str());
    if active_operations_busy {
        return UpdateCheckOutcome {
            eligible: false,
            reason: "active_operations_must_finish_first".into(),
            version: norm_cand,
            channel: cand.channel,
            skipped: false,
            deferred_until_exit,
        };
    }
    reject("mldsa87_manifest_required")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(channel: UpdateChannel, version: &str, prerelease: bool) -> UpdateManifestCandidate {
        UpdateManifestCandidate {
            version: version.into(),
            channel,
            network: "UPOW-TESTNET-2".into(),
            platform: "windows-x86_64".into(),
            draft: false,
            prerelease,
            download_url: "https://github.com/kmaksuut/upow-testnet/releases/download/desktop-v1.0.4/setup.exe".into(),
            signature: "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHNpZ25hdHVyZQ==".into(),
            sha256: Some("0".repeat(64)),
            min_node_version: Some("1.0.3".into()),
            notes: Some("Independent desktop Build B".into()),
        }
    }

    #[test]
    fn updater_policy_build_a_to_b_across_channels_and_decisions() {
        let stable_b = sample(UpdateChannel::Stable, "desktop-v1.0.4", false);
        // Legacy unverified struct MUST fail closed demanding real ML-DSA-87 manifest verification.
        assert_eq!(
            evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).reason,
            "mldsa87_manifest_required"
        );

        let beta_b = sample(UpdateChannel::Beta, "desktop-v1.0.4-beta.1", true);
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &beta_b, false).reason, "channel_mismatch");

        // Reject downgrade, same version, draft, insecure HTTP, wrong network/platform, incompatible node
        assert_eq!(evaluate_update_candidate("1.0.4", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).reason, "not_newer_than_current");
        assert_eq!(evaluate_update_candidate("1.0.5", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).reason, "not_newer_than_current");
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, true).reason, "active_operations_must_finish_first");

        let mut bad = stable_b.clone(); bad.draft = true;
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "draft_release_rejected");
        let mut bad = stable_b.clone(); bad.download_url = "http://insecure.example/x.exe".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "insecure_download_url");
        let mut bad = stable_b.clone(); bad.network = "UPOW-TESTNET-1".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "network_mismatch");
        let mut bad = stable_b.clone(); bad.platform = "linux-x86_64".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "platform_mismatch");
        let mut bad = stable_b.clone(); bad.prerelease = true;
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "prerelease_on_stable_channel_rejected");

        let mut prefs = DesktopUpdatePrefs::default();
        let node_old = evaluate_update_candidate_with_prefs("1.0.3", &prefs, "UPOW-TESTNET-2", "windows-x86_64", Some("1.0.2"), &stable_b, false, 1000);
        assert_eq!(node_old.reason, "node_version_incompatible");

        apply_update_decision(&mut prefs, "desktop-v1.0.4", UpdateDecisionAction::RemindLater, 1000);
        assert_eq!(evaluate_update_candidate_with_prefs("1.0.3", &prefs, "UPOW-TESTNET-2", "windows-x86_64", Some("1.0.3"), &stable_b, false, 1500).reason, "snoozed_remind_later");

        apply_update_decision(&mut prefs, "desktop-v1.0.4", UpdateDecisionAction::InstallOnExit, 1000);
        let on_exit = evaluate_update_candidate_with_prefs("1.0.3", &prefs, "UPOW-TESTNET-2", "windows-x86_64", Some("1.0.3"), &stable_b, false, 90_000);
        assert!(!on_exit.eligible && on_exit.reason == "mldsa87_manifest_required");

        apply_update_decision(&mut prefs, "desktop-v1.0.4", UpdateDecisionAction::SkipVersion, 1000);
        let skipped = evaluate_update_candidate_with_prefs("1.0.3", &prefs, "UPOW-TESTNET-2", "windows-x86_64", Some("1.0.3"), &stable_b, false, 90_000);
        assert!(!skipped.eligible && skipped.skipped);

        // UI-supplied URL/digest overrides MUST always be rejected.
        assert!(reject_ui_supplied_override(Some("https://evil.example/a.exe"), None).is_err());
        assert!(reject_ui_supplied_override(None, Some(&"0".repeat(64))).is_err());
        assert!(reject_ui_supplied_override(None, None).is_ok());

        // Legacy alias deserialization
        let legacy: UpdateChannel = serde_json::from_str("\"testnet-prerelease\"").unwrap();
        assert_eq!(legacy, UpdateChannel::Beta);

        // Digest verification helper (SHA3-384 + real FIPS 180-4 SHA-256)
        let payload = b"upow-desktop-build-b";
        let digest = sha3_384(payload).to_hex();
        assert!(verify_digest_hex(payload, &digest));
        assert!(!verify_digest_hex(payload, &"a".repeat(96)));
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    struct RecordingHooks {
        stops: usize,
        launches: usize,
    }
    impl UpdateLifecycleHooks for RecordingHooks {
        fn stop_node(&mut self) -> Result<(), String> {
            self.stops += 1;
            Ok(())
        }
        fn launch_installer(&mut self, _path: &Path) -> Result<(), String> {
            self.launches += 1;
            Ok(())
        }
    }

    fn make_signed_fixture(
        kp: &upow_crypto::mldsa87::MlDsa87KeyPair,
        artifact_bytes: &[u8],
        version: &str,
        seq: u64,
        channel: &str,
    ) -> (Vec<u8>, String) {
        let sha384 = upow_crypto::release_manifest::sha384_bytes_hex(artifact_bytes);
        let sha256 = sha256_hex(artifact_bytes);
        let mf = ReleaseManifestV1 {
            schema_version: 1,
            profile_id: upow_crypto::agility::PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
            network: EXPECTED_UPDATE_NETWORK.into(),
            channel: channel.into(),
            platform: EXPECTED_UPDATE_PLATFORM.into(),
            version: version.into(),
            release_sequence: seq,
            key_id: kp.pk.key_id_hex(),
            issued_at_unix: 1000,
            expires_at_unix: 9000,
            digest_algorithm: upow_crypto::release_manifest::DIGEST_ALG_SHA384.into(),
            trusted_source_origin: TRUSTED_RELEASE_ORIGIN.into(),
            artifacts: vec![ReleaseArtifactEntry {
                name: format!("upow-desktop-{version}-x64-setup.exe"),
                role: ReleaseArtifactRole::Installer,
                url: format!("{TRUSTED_RELEASE_ORIGIN}/releases/download/v{version}/upow-desktop-{version}-x64-setup.exe"),
                byte_size: artifact_bytes.len() as u64,
                sha384_hex: sha384,
                sha256_hex: Some(sha256),
                android_package_id: None,
                android_version_code: None,
                android_abi: None,
                android_signer_sha256_lineage: None,
            }],
        };
        let raw = serde_json::to_vec_pretty(&mf).unwrap();
        let sig = upow_crypto::release_manifest::sign_manifest_bytes(&raw, kp).unwrap();
        (raw, sig)
    }

    #[test]
    fn k04_pq03_mldsa87_zero_launches_and_stops_on_all_failures() {
        let dir = tempfile::tempdir().unwrap();
        let floor_path = dir.path().join("update_policy_floor.json");
        let setup_path = dir.path().join("upow-desktop-1.0.8-x64-setup.exe");

        // Build synthetic installer payload ending with an SFX V4 footer magic (216 bytes).
        let mut payload = b"synthetic-v4-installer-body".to_vec();
        let mut footer = [0u8; SFX_V4_FOOTER_SIZE];
        footer[200..216].copy_from_slice(SFX_V4_MAGIC);
        payload.extend_from_slice(&footer);
        std::fs::write(&setup_path, &payload).unwrap();

        let kp = upow_crypto::mldsa87::MlDsa87KeyPair::generate().unwrap();
        let mut pinned = BTreeMap::new();
        pinned.insert(kp.pk.key_id_hex(), kp.pk.as_bytes().to_vec());

        let (raw, sig) = make_signed_fixture(&kp, &payload, "1.0.8", 10, "beta");
        let mut hooks = RecordingHooks { stops: 0, launches: 0 };

        // 1. Missing manifest -> Err, 0 stops/launches
        assert!(verify_manifest_for_desktop(b"", &sig, &pinned, &floor_path, UpdateChannel::Beta, "1.0.7", 2000, false).is_err());
        assert_eq!(hooks.stops + hooks.launches, 0);

        // 2. Bad ML-DSA-87 signature -> Err, 0 stops/launches
        let mut bad_sig_bytes = hex::decode(&sig).unwrap();
        bad_sig_bytes[0] ^= 0xff;
        assert!(verify_manifest_for_desktop(&raw, &hex::encode(bad_sig_bytes), &pinned, &floor_path, UpdateChannel::Beta, "1.0.7", 2000, false).is_err());
        assert_eq!(hooks.stops + hooks.launches, 0);

        // 3. Valid manifest + tampered artifact digest -> Err, 0 stops/launches
        let (mut session, outcome) = verify_manifest_for_desktop(&raw, &sig, &pinned, &floor_path, UpdateChannel::Beta, "1.0.7", 2000, false).unwrap();
        assert!(outcome.eligible);
        let bad_path = dir.path().join("bad-setup.exe");
        let mut bad_payload = payload.clone();
        bad_payload[0] ^= 0xAA;
        std::fs::write(&bad_path, &bad_payload).unwrap();
        assert!(verify_staged_installer_file(&mut session, &bad_path, true).is_err());
        assert!(install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).is_err());
        assert_eq!(hooks.stops, 0);
        assert_eq!(hooks.launches, 0);

        // 4. Valid artifact verified, then swapped BEFORE handoff -> pre-handoff re-hash blocks launch & stop!
        verify_staged_installer_file(&mut session, &setup_path, true).unwrap();
        std::fs::write(&setup_path, &bad_payload).unwrap();
        assert!(install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).is_err());
        assert_eq!(hooks.stops, 0);
        assert_eq!(hooks.launches, 0);

        // 5. Restore valid file -> install succeeds, commits rollback floor = 10
        std::fs::write(&setup_path, &payload).unwrap();
        install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).unwrap();
        assert_eq!(hooks.stops, 1);
        assert_eq!(hooks.launches, 1);

        // 6. Rollback attempt (seq 9 < persisted floor 10) -> Err, 0 additional stops/launches
        let (rb_raw, rb_sig) = make_signed_fixture(&kp, &payload, "1.0.8", 9, "beta");
        assert!(verify_manifest_for_desktop(&rb_raw, &rb_sig, &pinned, &floor_path, UpdateChannel::Beta, "1.0.7", 2100, false).is_err());
        assert_eq!(hooks.stops, 1);
        assert_eq!(hooks.launches, 1);
    }
}
