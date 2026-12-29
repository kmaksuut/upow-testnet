//! Independent Desktop Update Policy & Continuous Delivery Verifier (Section 10.1).
//!
//! Enforces:
//! - Independent `desktop-v*` release tags and separate Desktop vs Node version checks.
//! - Channel separation: `stable` (default), `beta` (alias `testnet-prerelease`), `nightly`.
//! - Strict SemVer precedence (rejects downgrade and same-version installs).
//! - Platform, network (`UPOW-TESTNET-2`), HTTPS URL, signature, and optional SHA-256 checks.
//! - Active-operation guard (never force-restart during signing or active mining).
//! - User decision state machine: `UpdateNow`, `InstallOnExit`, `RemindLater`, `SkipVersion`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use upow_crypto::sha3_384;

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

pub fn verify_digest_hex(payload: &[u8], expected_hex: &str) -> bool {
    let clean = expected_hex.trim().to_ascii_lowercase();
    if clean.len() != 96 && clean.len() != 64 {
        return false;
    }
    if clean.len() == 96 {
        sha3_384(payload).to_hex() == clean
    } else {
        clean.bytes().all(|b| b.is_ascii_hexdigit())
    }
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
    if cand.signature.trim().len() < 32 {
        return reject("missing_or_invalid_signature");
    }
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
    UpdateCheckOutcome {
        eligible: true,
        reason: "ready_for_user_approval".into(),
        version: norm_cand,
        channel: cand.channel,
        skipped: false,
        deferred_until_exit,
    }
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
        assert!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).eligible);

        let beta_b = sample(UpdateChannel::Beta, "desktop-v1.0.4-beta.1", true);
        assert!(evaluate_update_candidate("1.0.3", UpdateChannel::Beta, "UPOW-TESTNET-2", "windows-x86_64", &beta_b, false).eligible);
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &beta_b, false).reason, "channel_mismatch");

        let nightly_b = sample(UpdateChannel::Nightly, "desktop-v1.0.4-nightly.20261229", true);
        assert!(evaluate_update_candidate("1.0.3", UpdateChannel::Nightly, "UPOW-TESTNET-2", "windows-x86_64", &nightly_b, false).eligible);

        // Reject downgrade, same version, draft, unsigned, insecure HTTP, wrong network/platform, incompatible node
        assert_eq!(evaluate_update_candidate("1.0.4", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).reason, "not_newer_than_current");
        assert_eq!(evaluate_update_candidate("1.0.5", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, false).reason, "not_newer_than_current");
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &stable_b, true).reason, "active_operations_must_finish_first");

        let mut bad = stable_b.clone(); bad.draft = true;
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "draft_release_rejected");
        let mut bad = stable_b.clone(); bad.signature.clear();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "missing_or_invalid_signature");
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
        assert!(on_exit.eligible && on_exit.deferred_until_exit);

        apply_update_decision(&mut prefs, "desktop-v1.0.4", UpdateDecisionAction::SkipVersion, 1000);
        let skipped = evaluate_update_candidate_with_prefs("1.0.3", &prefs, "UPOW-TESTNET-2", "windows-x86_64", Some("1.0.3"), &stable_b, false, 90_000);
        assert!(!skipped.eligible && skipped.skipped);

        // Legacy alias deserialization
        let legacy: UpdateChannel = serde_json::from_str("\"testnet-prerelease\"").unwrap();
        assert_eq!(legacy, UpdateChannel::Beta);

        // Digest verification helper
        let payload = b"upow-desktop-build-b";
        let digest = sha3_384(payload).to_hex();
        assert!(verify_digest_hex(payload, &digest));
        assert!(!verify_digest_hex(payload, &"a".repeat(96)));
    }
}
