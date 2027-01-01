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
    commit_release_floor_with_digest, parse_semver as strict_parse_semver, sha384_bytes_hex,
    sha384_file_hex, strip_release_tag_prefix, verify_artifact_file, verify_release_manifest,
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
    pub session_id: u64,
    pub manifest: ReleaseManifestV1,
    pub artifact: ReleaseArtifactEntry,
    pub manifest_raw_bytes: Vec<u8>,
    pub signature_hex: String,
    pub staged_path: Option<PathBuf>,
    pub verified_sha384_hex: Option<String>,
}

/// Separate pending-handoff record written before launching the external installer (never equated with installed!).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingUpdateHandoff {
    pub session_id: u64,
    pub version: String,
    pub release_sequence: u64,
    pub asset_name: String,
    pub sha384_hex: String,
    pub launched_at_unix: u64,
    pub status: String, // "launched_pending_confirmation"
}

pub fn pending_handoff_path(data_dir: &Path) -> PathBuf {
    data_dir.join("pending_update_handoff.json")
}

pub fn write_pending_handoff(data_dir: &Path, rec: &PendingUpdateHandoff) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("create data dir: {e}"))?;
    let p = pending_handoff_path(data_dir);
    let json = serde_json::to_vec_pretty(rec).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(data_dir).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut tmp, &json).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(&p).map_err(|e| e.error.to_string())?;
    Ok(())
}

/// Typed discovery outcome distinguishing missing metadata from empty/incomplete feeds (R05).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscoveryResult {
    Found(ParsedManifestRelease),
    UpToDate,
    MissingMetadataPair { tag_name: String, version: String },
    IncompleteSearch,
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

/// Default pinned ML-DSA-87 release manifest root public key (PQ03 / K04).
/// Key ID: `dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c`
pub const DEFAULT_PINNED_RELEASE_ROOT_MLDSA87_PK_HEX: &str = "f312a0fbc5f2c64c179fee073e0adb34de30a17fad28d34565f1a211bbe4bc99d3466f8280f0567bfbb658e762c61e6993a87040f9b995e9498bb91f4640fcb452e31462ea8240d24e0d3a37f3514ffd6ca2ed9e2e561ba4453f119f1e810a43575baa7835d6ca9959488ac2634f5cd2b39ec403e072359ab83743011fa3286d6ff636853c595fd08307f9097a716dbda3863b0bf0cc009925d024a8913f738d276a0c5211448081feb00585901cd9144f365e4d196862d4ff489f819a99c244d98671864f62546665503a6b115320c4c4e923c8cb54080f09ad6b4f5e9c805bc9f541fa5839e65a7eaf9bd2fe819b718ef620c98b39eaa4e5129b90f7db5c83568ba4e42d3bd40accce8dc37bc543f627ef90a0c6f6722955b89d795bede5123851bdd2ea7412b418b596904c0cf6ece93dadffd875be375a9923ec958cecd7edf859c1bea0e15079018f70c62ede2c15d2c431ee25dde5a09761b8321fc2eb83e01a5a4eda19735c1c6ecd53bcb2f98da395ebd89a3f42e9a2bfc10432591d462c1de59003e90c556ed736119f9d978ef2b05e6114ce1f512b33be0ce81a9fd0fc26a3ab7aff6938bc7848c1e1f43d8e1c8cd5625938ddb72f94f6efe4087ad97e5b215503bebc26a5f4cf88981cfd716a9b4d3d726333565deab3fefad1b2717e16e23ccd3ec283013f28f09e1f7ce123edaabb35f1866032814a822ed1169e6737823684d59ecf2c981793311b3c5161abed7a6582219175cd25ae81651b8b80e387cfbf651cc7ec3558f2c0efbbfff0b1378d4bc998e8ec04245a8b6203a15bedfea750d6e348ba4880e641aeb2460f49160af3d7b630d6d1c4c659ed31fd23577b5df9e30920192c41e5e911428bc1615a5a6ef859e865e8657e7095fa5150af21148082be55e6bfbb89646970b24743c1bf19de263ad27ea39c2fb7c0cdafb31d0a607e826f3bc7d4a1f47061176070f3dd09a4d5606fd8ff2cbe3ff4e19961cad2630853050c22eb37e51aa7cd8d6ce782e7133f3aaa9295dbfeaee1e844ece4e2f78f5405534227c76a0f62ab8f3a5bda674ee1372b906d6acaea9fbdf181d6033635eff836b55684c1a40e9d54d38352e286c113878cedc26ce991bfcb290b638f528bfdfa2e52608e8a8324051a6a029107dee462446c807e7d5d001155f17956efcaaa5a417a65ddb04cdcb7ef840c2fa4466a5f278f3ca44855d071cb58f1bed30289187c011bfe7f722351859a6d47bc3b8b872db5b4984e4960af1c02516952287e748577c4cc3e9e7513fc23aac07ccb22ee0a63107fc5d7c57999043c0dcac0d6e36825cbc9ace96a8464af196b4e11a8e10fdde52a0f2961b6acea41d871252bb3207331c1a2295f9939d7efb197e5af662f4a3e5a43b80a9e1e5798e2f42e1a9472a3ea7ed6dfdc9f69f821c29c4cf475a04522971d4f880e2f8724b53f32327e10bf4c356583903103dc0b3c65ff2add6fd8a5e05db35b98caf4dd50f1ee6a4a414ab93e19808bcdcbc216164f9c96dadeb79994ea8669d770905002e1cda2ed496d84ec3956b009027b4cc99ad8026fc09fcb54a3d056f9aa7b1db7d41cb953e3aece68c9e3b1f71ae710819f2318fcdfcacd2086714c0919fbce42788268faf83568ff1b1b4af2080d0342b46e73e0d4e79ba4db9398829b190e2547166f8c35de50f6bd2b59fabd7a2cd9de2c1d500ae29c6a10db8dfa4c60299fd9c8b62b43b24b58fcff011e9c1fab18f904a57ff0f6feb0355327f4b691254be9d6a5d805bb065816152fd011e58ebcfdf765a238642c4b1b0eb3e990a4ba642352d0e5827705f2914fa81bdf383d94731c7f0313fec5eeb1977542d735db9a945732dd1018c0ec0ca4a7332b382e20ffdedf55a75caf70f9206af99b981e3c4ee493f25af1d31904b332505c594687b1eea412ec694f0b5c2cd0abb1e2dd6fee6299a828f32d85e818ec34c3a66000e30eaf6817bd0303f73f396114d037ca9e464ffb4d02cb28270623418eb45c4498a8ec257a2634f25622cd06131202e50bf38ddf15baa05737597b062c7e613b7f3870315065a264bc110e10a4ef06c77fa965afe027a33739377ec1c2478105dacd5c3fc467b75eb4c399fe6d215102880b057cd0f5df52d0a1b2822ac75f94e2a55052f6fe247d33333abc04f193994934a406838a67c00a7aced1d3ac10ae373bc2be80c629567c26dbe6a85a81cf1999f7eafc5c1dde6d1f2df9b18ad4b398ebb2fe94741d5ab659a8d592c99866b308270bfdc16da23dbfe4f92fa899feb5c4f05b113652f1c7a3266c6fef530c320ee4b570ff74c95d3a486af500b82ce2b4634c6ca67988a5493baab1cb0791a95c1c8bd4a0b9fa1476ef459a5faa47472d840835d2ab307eb5959380753f480f046e68858fc3a39be1278aba1cc71363e6c5f1f5b2f5f7fb3500939b5122f8340d84da92bdea8998147d293aaa32b0230ddaa14955cd2d094d48d2cb28faa883f818b97e0a57b2ad85d8bd45be6beba6aba27eb1cad79d5e473e811d0ff751e81746e552a979a5bf4a1231caf44fec0ff476faca45a87df72e9ec97d11832aa38cc6e5bd729b118ec63b3bb6f7b7274ef82f26859e64b3b52eb81323462f287db5f951dda85df39f7b225e6657295141d7f794baf20111c0bc84916d215da523a7eda384db8515ad2fe1d0c55c845a0ee7e5e04cf19421557310fcc40f40e01007f0f42bbe51415daa6b34da054930ae298607f0455569dcfd7eb18dbb6b335f699d788aaedbf569f8b1509c502fa396627647825d30dba62d74a8a49c04fb9c9a2a5de68c8afb70c7bd4dafeeeeee3b3d25b526e23a1b64e7157c8d9e4c9361afbe752e3aa7c694f6aa8dbeb83bae76df768baa3c80fbd1799671a50d495f0acb9d81362635c98e68f82a4acbcb67ffa4fa836eb42dc9575b5fe629f5ffa0721e6e0436c297876dfd01fa40d0ceaa92fc3a5d9147fa9abf27e9080a0d315aba3419a8c6d4583f48a7675a80e3793f8e7fdf19fcb994438a9034f390b7978a0a7623d71b443d1be5fff2174835b3dec3e9fa0e6a93331ddc1c82eb1bfcd36d4fa4663729583547dc9400b569f0ae85c7f0b83fdf01f661502d29e3c4e09ba66a1d5eae7de9dac94f85717afe677bbfd75d77b7ac5cc84611fd687d42d946e7eea24a72d7fa5b2c27d7ca836bf04d6650419e73647ee3626da30999428da4ef8d9309b21083609b6822089b5e0ffe49938ea94a06df7a36934290dfb9799a1db8affa957f9b93d760ef67c7bc8b06cc1f603623f7d8091ed3e80315e89c25dfa46c9a86bff16a28f71fbe8b5926658fa6c80691389b375e79615458856752fdef6d6394dba7f823f18e96d4097f9b7d455ad5cadd75cedf623f831b35c860169a3f3f864af43fefa964dc818649b38088a366e837b2d9bf1228a312ef51a96d700f96ce19135d4432781d73bf227c72e2440d97416e3c0c9159095dd220f8707fedf46880763076e9e14f3b9c6677a089c83660dea04fb8f5da6b8c43023ac291672870e99cdc9e3d73d5a376fc3a6a24a8d85ab34fabdb0438f7c380a5045f58655bac810aeb019e1b0537e8f45adbbdb6ba8ad79be8f90869802def813788304578ad2a3d72dc39091c3921e2b7052c8cbf8d3b3cf126ae34";

/// Parses pinned ML-DSA-87 release root public keys compiled into the binary
/// (prefers `UPOW_RELEASE_ROOT_MLDSA87_PK_HEX` override, falls back to the pinned default key).
/// Fail-closed: if no valid trusted root key is configured, manifest verification ALWAYS rejects!
pub fn compiled_pinned_release_roots() -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    let hex_pk = option_env!("UPOW_RELEASE_ROOT_MLDSA87_PK_HEX")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PINNED_RELEASE_ROOT_MLDSA87_PK_HEX);
    if let Ok(raw) = hex::decode(hex_pk.trim()) {
        if let Ok(pk) = upow_crypto::mldsa87::MlDsa87PublicKey::from_bytes(&raw) {
            map.insert(pk.key_id_hex(), pk.as_bytes().to_vec());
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
    verify_manifest_for_desktop_with_session(
        1,
        manifest_raw,
        signature_hex,
        pinned_roots,
        floor_path,
        channel,
        current_version,
        now_unix,
        active_operations_busy,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn verify_manifest_for_desktop_with_session(
    session_id: u64,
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
            session_id,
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

/// Pre-handoff re-validation of staged file, clock, policy floor, and SFX V4 marker (R07).
/// Does NOT commit the floor prematurely — floor is committed ONLY after installer handoff succeeds!
pub fn pre_handoff_reverify_file(
    session: &VerifiedUpdateSession,
    floor_path: &Path,
    now_unix: u64,
    require_sfx_v4: bool,
) -> Result<PathBuf, String> {
    if session.manifest.issued_at_unix > now_unix
        || session.manifest.expires_at_unix <= now_unix
        || session.manifest.expires_at_unix <= session.manifest.issued_at_unix
    {
        return Err("manifest_expired_before_handoff".into());
    }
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
    // Validate durable policy floor is readable & does not forbid this release before stopping node.
    let floor = PolicyFloorState::load_or_default(floor_path)
        .map_err(|e| format!("policy_floor_corrupt: {e}"))?;
    let fk = upow_crypto::release_manifest::floor_key(
        &session.manifest.network,
        &session.manifest.platform,
        &session.manifest.channel,
    );
    if let Some(entry) = floor.release_floors.get(&fk) {
        if session.manifest.release_sequence < entry.release_sequence {
            return Err("rollback_rejected_at_handoff".into());
        }
    }
    Ok(path.clone())
}

/// Legacy wrapper kept for callers/tests; commits floor explicitly only after verification succeeds.
pub fn pre_handoff_reverify_and_commit_floor(
    session: &VerifiedUpdateSession,
    floor_path: &Path,
    now_unix: u64,
    require_sfx_v4: bool,
) -> Result<PathBuf, String> {
    let path = pre_handoff_reverify_file(session, floor_path, now_unix, require_sfx_v4)?;
    let mut floor = PolicyFloorState::load_or_default(floor_path)
        .map_err(|e| format!("policy_floor_corrupt: {e}"))?;
    commit_release_floor_with_digest(
        &mut floor,
        &session.manifest,
        now_unix,
        Some(sha384_bytes_hex(&session.manifest_raw_bytes)),
    );
    floor
        .save_atomic(floor_path)
        .map_err(|e| format!("policy_floor_save: {e}"))?;
    Ok(path)
}

/// Trait hooks for unified production & unit-test update orchestration (R07).
pub trait UpdateLifecycleHooks {
    fn stop_node(&mut self) -> crate::launcher::NodeStopOutcome;
    fn record_pending_handoff(&mut self, _rec: &PendingUpdateHandoff) -> Result<(), String> {
        Ok(())
    }
    fn launch_installer(&mut self, path: &Path) -> Result<(), String>;
}

/// Unified production & test orchestrator (R07):
/// 1. Blocks if wallet signing or mining is active/unavailable.
/// 2. Re-verifies manifest expiry, durable floor, regular file, SHA-384, and SFX V4 marker.
/// 3. Stops managed node via typed hook (NEVER kills external attached nodes; aborts on Failed/Unknown).
/// 4. Writes pending handoff record separately from confirmed installation.
/// 5. Launches installer.
/// 6. Commits anti-rollback floor ONLY after successful launch (preserving floor on any failure!).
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
    let verified_path = pre_handoff_reverify_file(session, floor_path, now_unix, require_sfx_v4)?;
    match hooks.stop_node() {
        crate::launcher::NodeStopOutcome::AlreadyStopped
        | crate::launcher::NodeStopOutcome::Stopped => {}
        crate::launcher::NodeStopOutcome::ExternalAttached => {
            return Err("external_node_attached_stop_manually_before_update".into());
        }
        crate::launcher::NodeStopOutcome::Failed(e) => {
            return Err(format!("managed_node_stop_failed: {e}"));
        }
        crate::launcher::NodeStopOutcome::Unknown(e) => {
            return Err(format!("managed_node_state_unknown: {e}"));
        }
    }
    let handoff = PendingUpdateHandoff {
        session_id: session.session_id,
        version: session.manifest.version.clone(),
        release_sequence: session.manifest.release_sequence,
        asset_name: session.artifact.name.clone(),
        sha384_hex: session
            .verified_sha384_hex
            .clone()
            .unwrap_or_else(|| session.artifact.sha384_hex.clone()),
        launched_at_unix: now_unix,
        status: "launched_pending_confirmation".into(),
    };
    hooks.record_pending_handoff(&handoff)?;
    hooks.launch_installer(&verified_path)?;

    // Commit durable floor ONLY after successful installer handoff launch.
    let mut floor = PolicyFloorState::load_or_default(floor_path)
        .map_err(|e| format!("policy_floor_corrupt: {e}"))?;
    commit_release_floor_with_digest(
        &mut floor,
        &session.manifest,
        now_unix,
        Some(sha384_bytes_hex(&session.manifest_raw_bytes)),
    );
    floor
        .save_atomic(floor_path)
        .map_err(|e| format!("policy_floor_save: {e}"))?;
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
        return DesktopUpdatePrefs {
            channel: if upow_primitives::PUBLIC_TESTNET {
                UpdateChannel::Beta
            } else {
                UpdateChannel::Stable
            },
            ..Default::default()
        };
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

/// Delegates to shared strict SemVer 2.0.0 parser in `upow-crypto` (R06).
pub fn parse_semver(s: &str) -> Result<(u64, u64, u64, Option<String>), String> {
    let (_, ver_part) = strip_release_tag_prefix(s);
    let sv = strict_parse_semver(ver_part)?;
    let pre = if sv.prerelease.is_empty() {
        None
    } else {
        let joined = sv
            .prerelease
            .iter()
            .map(|id| match id {
                upow_crypto::release_manifest::PrereleaseIdent::Numeric(n) => n.to_string(),
                upow_crypto::release_manifest::PrereleaseIdent::AlphaNum(a) => a.clone(),
            })
            .collect::<Vec<_>>()
            .join(".");
        Some(joined)
    };
    Ok((sv.major, sv.minor, sv.patch, pre))
}

/// Strict SemVer 2.0.0 precedence comparison (R06: `beta.2 < beta.10 < rc.1 < release`,
/// build metadata ignored so `+build.1 == +build.2` returns `Ok(false)`).
pub fn is_newer_version(current: &str, candidate: &str) -> Result<bool, String> {
    let (_, cur_part) = strip_release_tag_prefix(current);
    let (_, cand_part) = strip_release_tag_prefix(candidate);
    let cur = strict_parse_semver(cur_part)?;
    let cand = strict_parse_semver(cand_part)?;
    Ok(cand > cur)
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedManifestRelease {
    pub tag_name: String,
    pub version: String,
    pub manifest_url: Option<String>,
    pub sig_url: Option<String>,
}

/// Selects the highest-SemVer eligible GitHub release matching `channel` newer than
/// `current_version`, requiring a COMPLETE manifest + `.sig` pair for the same release and
/// basename BEFORE ranking candidates (R05).
pub fn discover_manifest_release_from_github_json(
    releases_json: &str,
    current_version: &str,
    channel: UpdateChannel,
) -> Result<DiscoveryResult, String> {
    let arr: Vec<serde_json::Value> =
        serde_json::from_str(releases_json).map_err(|e| format!("invalid releases json: {e}"))?;
    let ch_str = channel.as_str();
    let preferred_name = format!("release-manifest-{ch_str}-windows-x86_64.json");
    let preferred_sig = format!("{preferred_name}.sig");
    let legacy_name = "release-manifest-windows-x86_64.json";
    let legacy_sig = "release-manifest-windows-x86_64.json.sig";

    let mut best_complete: Option<ParsedManifestRelease> = None;
    let mut best_incomplete: Option<(String, String)> = None;

    for rel in arr {
        let is_draft = rel["draft"].as_bool().unwrap_or(true);
        let is_pre = rel["prerelease"].as_bool().unwrap_or(false);
        let tag = rel["tag_name"].as_str().unwrap_or("").trim();
        if is_draft {
            continue;
        }
        // Only allow `desktop-v*` or combined `v*` tag families (reject android-v*, node-v*, arbitrary tags).
        let (prefix, ver_str) = strip_release_tag_prefix(tag);
        if prefix != "desktop-v" && prefix != "v" {
            continue;
        }
        let Ok(cand_sv) = strict_parse_semver(ver_str) else {
            continue;
        };
        let is_nightly_tag = cand_sv.prerelease.iter().any(|id| match id {
            upow_crypto::release_manifest::PrereleaseIdent::AlphaNum(a) => {
                a.eq_ignore_ascii_case("nightly")
            }
            _ => false,
        });
        let channel_match = match channel {
            UpdateChannel::Stable => !is_pre && cand_sv.prerelease.is_empty(),
            UpdateChannel::Beta => is_pre && !is_nightly_tag,
            UpdateChannel::Nightly => is_pre && is_nightly_tag,
        };
        if !channel_match {
            continue;
        }
        if !matches!(is_newer_version(current_version, ver_str), Ok(true)) {
            continue;
        }
        let mut pref_mf: Option<String> = None;
        let mut pref_sig: Option<String> = None;
        let mut leg_mf: Option<String> = None;
        let mut leg_sig: Option<String> = None;
        if let Some(assets) = rel["assets"].as_array() {
            for a in assets {
                let name = a["name"].as_str().unwrap_or("").trim();
                let url = a["browser_download_url"].as_str().unwrap_or("").trim();
                if !is_safe_github_release_url(url) {
                    continue;
                }
                if name.eq_ignore_ascii_case(&preferred_name) {
                    pref_mf = Some(url.to_string());
                } else if name.eq_ignore_ascii_case(&preferred_sig) {
                    pref_sig = Some(url.to_string());
                } else if name.eq_ignore_ascii_case(legacy_name) {
                    leg_mf = Some(url.to_string());
                } else if name.eq_ignore_ascii_case(legacy_sig) {
                    leg_sig = Some(url.to_string());
                }
            }
        }
        // Require a COMPLETE pair for the SAME basename before considering candidate eligible!
        let pair = if let (Some(m), Some(s)) = (pref_mf.clone(), pref_sig.clone()) {
            Some((m, s))
        } else if let (Some(m), Some(s)) = (leg_mf.clone(), leg_sig.clone()) {
            Some((m, s))
        } else {
            None
        };
        if let Some((manifest_url, sig_url)) = pair {
            let candidate = ParsedManifestRelease {
                tag_name: tag.to_string(),
                version: ver_str.to_string(),
                manifest_url: Some(manifest_url),
                sig_url: Some(sig_url),
            };
            let replace = match &best_complete {
                None => true,
                Some(prev) => matches!(is_newer_version(&prev.version, &candidate.version), Ok(true)),
            };
            if replace {
                best_complete = Some(candidate);
            }
        } else if pref_mf.is_some() || pref_sig.is_some() || leg_mf.is_some() || leg_sig.is_some() {
            let replace_inc = match &best_incomplete {
                None => true,
                Some((_, pv)) => matches!(is_newer_version(pv, ver_str), Ok(true)),
            };
            if replace_inc {
                best_incomplete = Some((tag.to_string(), ver_str.to_string()));
            }
        }
    }
    if let Some(best) = best_complete {
        Ok(DiscoveryResult::Found(best))
    } else if let Some((tag_name, version)) = best_incomplete {
        Ok(DiscoveryResult::MissingMetadataPair { tag_name, version })
    } else {
        Ok(DiscoveryResult::UpToDate)
    }
}

/// Convenience wrapper preserving the Option return type for existing callers/tests.
pub fn select_manifest_release_from_github_json(
    releases_json: &str,
    current_version: &str,
    channel: UpdateChannel,
) -> Result<Option<ParsedManifestRelease>, String> {
    match discover_manifest_release_from_github_json(releases_json, current_version, channel)? {
        DiscoveryResult::Found(r) => Ok(Some(r)),
        DiscoveryResult::UpToDate
        | DiscoveryResult::MissingMetadataPair { .. }
        | DiscoveryResult::IncompleteSearch => Ok(None),
    }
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
        handoffs: usize,
        stop_result: crate::launcher::NodeStopOutcome,
        fail_launch: bool,
    }
    impl UpdateLifecycleHooks for RecordingHooks {
        fn stop_node(&mut self) -> crate::launcher::NodeStopOutcome {
            self.stops += 1;
            self.stop_result.clone()
        }
        fn record_pending_handoff(&mut self, _rec: &PendingUpdateHandoff) -> Result<(), String> {
            self.handoffs += 1;
            Ok(())
        }
        fn launch_installer(&mut self, _path: &Path) -> Result<(), String> {
            self.launches += 1;
            if self.fail_launch {
                Err("simulated_launch_failure".into())
            } else {
                Ok(())
            }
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
        let mut hooks = RecordingHooks {
            stops: 0,
            launches: 0,
            handoffs: 0,
            stop_result: crate::launcher::NodeStopOutcome::Stopped,
            fail_launch: false,
        };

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

        // 4b. External attached node -> NEVER launch, floor NOT committed!
        std::fs::write(&setup_path, &payload).unwrap();
        hooks.stop_result = crate::launcher::NodeStopOutcome::ExternalAttached;
        assert!(install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).is_err());
        assert_eq!(hooks.launches, 0);
        assert!(PolicyFloorState::load_or_default(&floor_path).unwrap().release_floors.is_empty());

        // 4c. Stop failure -> NEVER launch, floor NOT committed!
        hooks.stop_result = crate::launcher::NodeStopOutcome::Failed("refused".into());
        assert!(install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).is_err());
        assert_eq!(hooks.launches, 0);
        assert!(PolicyFloorState::load_or_default(&floor_path).unwrap().release_floors.is_empty());

        // 4d. Launch failure -> floor NOT committed so retry succeeds!
        hooks.stop_result = crate::launcher::NodeStopOutcome::Stopped;
        hooks.fail_launch = true;
        assert!(install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).is_err());
        assert!(PolicyFloorState::load_or_default(&floor_path).unwrap().release_floors.is_empty());

        // 5. Restore valid file & launch ok -> install succeeds, commits rollback floor = 10
        hooks.fail_launch = false;
        let prev_stops = hooks.stops;
        let prev_launches = hooks.launches;
        install_verified_session_with_hooks(&session, &floor_path, 2000, false, true, &mut hooks).unwrap();
        assert_eq!(hooks.stops, prev_stops + 1);
        assert_eq!(hooks.launches, prev_launches + 1);
        assert_eq!(hooks.handoffs, 2);

        // 6. Rollback attempt (seq 9 < persisted floor 10) -> Err, 0 additional stops/launches
        let (rb_raw, rb_sig) = make_signed_fixture(&kp, &payload, "1.0.8", 9, "beta");
        assert!(verify_manifest_for_desktop(&rb_raw, &rb_sig, &pinned, &floor_path, UpdateChannel::Beta, "1.0.7", 2100, false).is_err());
        assert_eq!(hooks.stops, prev_stops + 1);
        assert_eq!(hooks.launches, prev_launches + 1);
    }

    #[test]
    fn r05_mixed_feed_discovery_and_r06_semver_vectors() {
        // SemVer 2.0.0 shared vectors
        assert!(matches!(is_newer_version("1.0.9-beta.2", "1.0.9-beta.10"), Ok(true)));
        assert!(matches!(is_newer_version("1.0.9-beta.10", "1.0.9-rc.1"), Ok(true)));
        assert!(matches!(is_newer_version("1.0.9-rc.1", "1.0.9"), Ok(true)));
        assert!(matches!(is_newer_version("1.0.9+build.1", "1.0.9+build.2"), Ok(false)));
        assert!(is_newer_version("1.0.9-", "1.0.10").is_err());

        // Mixed feed: newer incomplete release must NOT shadow complete older eligible release;
        // node-only release & android-v* must be ignored; nightly must NOT match beta.
        let mixed = serde_json::json!([
            {
                "tag_name": "v1.0.11",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.11/release-manifest-beta-windows-x86_64.json"}
                ]
            },
            {
                "tag_name": "v1.0.12-nightly.1",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-nightly-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.12-nightly.1/release-manifest-nightly-windows-x86_64.json"},
                    {"name": "release-manifest-nightly-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.12-nightly.1/release-manifest-nightly-windows-x86_64.json.sig"}
                ]
            },
            {
                "tag_name": "android-v1.0.15",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/android-v1.0.15/release-manifest-beta-windows-x86_64.json"},
                    {"name": "release-manifest-beta-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/android-v1.0.15/release-manifest-beta-windows-x86_64.json.sig"}
                ]
            },
            {
                "tag_name": "desktop-v1.0.9-beta.2",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/desktop-v1.0.9-beta.2/release-manifest-beta-windows-x86_64.json"},
                    {"name": "release-manifest-beta-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/desktop-v1.0.9-beta.2/release-manifest-beta-windows-x86_64.json.sig"}
                ]
            },
            {
                "tag_name": "desktop-v1.0.9-beta.10",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/desktop-v1.0.9-beta.10/release-manifest-beta-windows-x86_64.json"},
                    {"name": "release-manifest-beta-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/desktop-v1.0.9-beta.10/release-manifest-beta-windows-x86_64.json.sig"}
                ]
            }
        ]).to_string();

        let beta = select_manifest_release_from_github_json(&mixed, "1.0.8", UpdateChannel::Beta).unwrap().unwrap();
        assert_eq!(beta.version, "1.0.9-beta.10");
        let nightly = select_manifest_release_from_github_json(&mixed, "1.0.8", UpdateChannel::Nightly).unwrap().unwrap();
        assert_eq!(nightly.version, "1.0.12-nightly.1");
    }

    #[test]
    fn select_manifest_release_respects_channel_and_semver() {
        let json = serde_json::json!([
            {
                "tag_name": "v1.0.9-draft",
                "draft": true,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.9-draft/release-manifest-beta-windows-x86_64.json"},
                    {"name": "release-manifest-beta-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.9-draft/release-manifest-beta-windows-x86_64.json.sig"}
                ]
            },
            {
                "tag_name": "v1.0.9",
                "draft": false,
                "prerelease": true,
                "assets": [
                    {"name": "release-manifest-beta-windows-x86_64.json", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.9/release-manifest-beta-windows-x86_64.json"},
                    {"name": "release-manifest-beta-windows-x86_64.json.sig", "browser_download_url": "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.9/release-manifest-beta-windows-x86_64.json.sig"}
                ]
            }
        ]).to_string();

        // Beta discovers pre-release v1.0.9 with detached manifest + sig
        let beta = select_manifest_release_from_github_json(&json, "1.0.8", UpdateChannel::Beta).unwrap().unwrap();
        assert_eq!(beta.version, "1.0.9");
        assert!(beta.manifest_url.is_some() && beta.sig_url.is_some());

        // Stable ignores pre-release
        assert!(select_manifest_release_from_github_json(&json, "1.0.8", UpdateChannel::Stable).unwrap().is_none());

        // Already up to date returns None
        assert!(select_manifest_release_from_github_json(&json, "1.0.9", UpdateChannel::Beta).unwrap().is_none());

        // Compiled default root key must be valid & match expected key_id
        let roots = compiled_pinned_release_roots();
        assert_eq!(roots.len(), 1);
        assert!(roots.contains_key("dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c"));
    }
}
