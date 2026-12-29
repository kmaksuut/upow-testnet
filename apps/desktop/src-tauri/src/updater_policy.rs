//! Release-based desktop update policy verifier (Section 10).
//! Enforces explicit SemVer precedence, channel separation (`testnet-prerelease` vs `stable`),
//! network identity (`UPOW-TESTNET-2`), OS/arch matching, and signature presence before any install.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateChannel {
    TestnetPrerelease,
    Stable,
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
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateCheckOutcome {
    pub eligible: bool,
    pub reason: String,
    pub version: String,
    pub channel: UpdateChannel,
}

pub fn parse_semver(s: &str) -> Result<(u64, u64, u64, Option<String>), String> {
    let trimmed = s.trim().trim_start_matches('v');
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (trimmed, None),
    };
    let mut parts = core.split('.');
    let maj = parts.next().ok_or("missing major")?.parse::<u64>().map_err(|_| "bad major")?;
    let min = parts.next().ok_or("missing minor")?.parse::<u64>().map_err(|_| "bad minor")?;
    let pat = parts.next().ok_or("missing patch")?.parse::<u64>().map_err(|_| "bad patch")?;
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
            (Some(_), None) => Ok(true), // release beats pre-release of same core
            (None, Some(_)) => Ok(false),
            (Some(a), Some(b)) => Ok(b > a),
            (None, None) => Ok(false),
        },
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
    let reject = |reason: &str| UpdateCheckOutcome {
        eligible: false,
        reason: reason.to_string(),
        version: cand.version.clone(),
        channel: cand.channel,
    };

    if cand.draft {
        return reject("draft_release_rejected");
    }
    if cand.channel != active_channel {
        return reject("channel_mismatch");
    }
    if active_channel == UpdateChannel::Stable && cand.prerelease {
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
    match is_newer_version(current_version, &cand.version) {
        Ok(true) => {}
        Ok(false) => return reject("not_newer_than_current"),
        Err(_) => return reject("invalid_semver"),
    }
    if active_operations_busy {
        return reject("active_operations_must_finish_first");
    }
    UpdateCheckOutcome {
        eligible: true,
        reason: "ready_for_user_approval".into(),
        version: cand.version.clone(),
        channel: cand.channel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> UpdateManifestCandidate {
        UpdateManifestCandidate {
            version: "1.0.4".into(),
            channel: UpdateChannel::TestnetPrerelease,
            network: "UPOW-TESTNET-2".into(),
            platform: "windows-x86_64".into(),
            draft: false,
            prerelease: true,
            download_url: "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.4/setup.exe".into(),
            signature: "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHNpZ25hdHVyZQ==".into(),
            sha256: Some("0".repeat(64)),
            notes: Some("Test build B".into()),
        }
    }

    #[test]
    fn updater_policy_build_a_to_b_and_all_rejections() {
        let base = sample();
        assert!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &base, false).eligible);
        // Active work/signing blocks immediate install
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &base, true).reason, "active_operations_must_finish_first");
        // Reject downgrade & same version
        assert_eq!(evaluate_update_candidate("1.0.4", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &base, false).reason, "not_newer_than_current");
        assert_eq!(evaluate_update_candidate("1.0.5", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &base, false).reason, "not_newer_than_current");
        // Reject wrong channel, wrong network, wrong arch, draft, unsigned, insecure HTTP
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::Stable, "UPOW-TESTNET-2", "windows-x86_64", &base, false).reason, "channel_mismatch");
        let mut bad = base.clone(); bad.network = "UPOW-TESTNET-1".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "network_mismatch");
        let mut bad = base.clone(); bad.platform = "linux-x86_64".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "platform_mismatch");
        let mut bad = base.clone(); bad.draft = true;
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "draft_release_rejected");
        let mut bad = base.clone(); bad.signature = String::new();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "missing_or_invalid_signature");
        let mut bad = base.clone(); bad.download_url = "http://insecure.example/x.exe".into();
        assert_eq!(evaluate_update_candidate("1.0.3", UpdateChannel::TestnetPrerelease, "UPOW-TESTNET-2", "windows-x86_64", &bad, false).reason, "insecure_download_url");
    }
}
