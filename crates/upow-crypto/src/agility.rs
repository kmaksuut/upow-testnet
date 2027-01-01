//! NIST CSWP 39 (update 1) crypto-agility registry & durable policy floor store (PQ05).
//!
//! Covers strictly non-consensus cryptographic choices:
//! 1. Transport (`Transport`)
//! 2. Peer credentials (`PeerIdentity`)
//! 3. Release verification (`ReleaseManifest`)
//!
//! None of these choices may alter block validation, transaction encoding, or consensus ML-DSA-44.
//! Algorithms are strictly compiled-in and NEVER loaded dynamically from peer data, metadata,
//! database rows, or plugins.

use crate::mldsa87::{MlDsa87PublicKey, MlDsa87Signature};
use crate::sha3_384;
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha384};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use thiserror::Error;

pub const PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2: &str =
    "transport-tls13-secp384r1mlkem1024-mldsa87-v2";
pub const PROFILE_PEER_ID_MLDSA87_V2: &str = "peer-id-mldsa87-v2";
pub const PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1: &str =
    "release-manifest-mldsa87-sha384-v1";
pub const PROFILE_TRANSPORT_NOISE_XX_X25519_V1: &str = "transport-noise-xx-x25519-v1";

pub const KEY_AUTH_CONTEXT: &[u8] = b"UPOW-KEY-AUTHORIZATION-v1";
pub const KEY_REVOKE_CONTEXT: &[u8] = b"UPOW-KEY-REVOCATION-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoPurpose {
    Transport,
    PeerIdentity,
    ReleaseManifest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileLifecycle {
    Preferred,
    Supported,
    Retiring,
    Disabled,
}

impl ProfileLifecycle {
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Preferred | Self::Supported | Self::Retiring)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CryptoProfileSpec {
    pub id: &'static str,
    pub purpose: CryptoPurpose,
    pub protocol_version: u16,
    pub provider_requirements: &'static str,
    pub accepted_encodings: &'static [&'static str],
    pub max_credential_bytes: usize,
    pub max_signature_bytes: usize,
    pub lifecycle: ProfileLifecycle,
    pub security_floor_ok: bool,
}

/// Reviewed, compiled-in cryptographic profiles shipped with the binary.
pub const SHIPPED_PROFILES: &[CryptoProfileSpec] = &[
    CryptoProfileSpec {
        id: PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2,
        purpose: CryptoPurpose::Transport,
        protocol_version: 2,
        provider_requirements: "rustls 0.23.49 + aws-lc-rs 1.19.0: TLS 1.3 AES-256-GCM-SHA384, RFC 10024 SecP384r1MLKEM1024, mutual RFC 7250 ML-DSA-87",
        accepted_encodings: &["rfc7250-spki-der-mldsa87"],
        max_credential_bytes: 4096,
        max_signature_bytes: 4627,
        lifecycle: ProfileLifecycle::Preferred,
        security_floor_ok: true,
    },
    CryptoProfileSpec {
        id: PROFILE_PEER_ID_MLDSA87_V2,
        purpose: CryptoPurpose::PeerIdentity,
        protocol_version: 2,
        provider_requirements: "FIPS 204 ML-DSA-87 (aws-lc-rs / fips204 interoperable)",
        accepted_encodings: &["raw-mldsa87-pk-2592", "rfc7250-spki-der-mldsa87"],
        max_credential_bytes: 2614,
        max_signature_bytes: 4627,
        lifecycle: ProfileLifecycle::Preferred,
        security_floor_ok: true,
    },
    CryptoProfileSpec {
        id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1,
        purpose: CryptoPurpose::ReleaseManifest,
        protocol_version: 1,
        provider_requirements: "FIPS 204 ML-DSA-87 + FIPS 180-4 SHA-384",
        accepted_encodings: &["raw-mldsa87-sig-4627-hex", "sha384-hex"],
        max_credential_bytes: 2592,
        max_signature_bytes: 4627,
        lifecycle: ProfileLifecycle::Preferred,
        security_floor_ok: true,
    },
    CryptoProfileSpec {
        id: PROFILE_TRANSPORT_NOISE_XX_X25519_V1,
        purpose: CryptoPurpose::Transport,
        protocol_version: 1,
        provider_requirements: "LEGACY DISABLED (isolated compatibility tests only)",
        accepted_encodings: &["x25519-raw-32"],
        max_credential_bytes: 32,
        max_signature_bytes: 0,
        lifecycle: ProfileLifecycle::Disabled,
        security_floor_ok: false,
    },
];

#[derive(Debug, Error)]
pub enum AgilityError {
    #[error("unknown cryptographic profile: {0}")]
    UnknownProfile(String),
    #[error("profile '{id}' cannot be used for purpose {actual:?} (expected {expected:?})")]
    WrongPurpose {
        id: String,
        expected: CryptoPurpose,
        actual: CryptoPurpose,
    },
    #[error("profile '{0}' is disabled or below the required security floor")]
    ProfileDisabledOrWeak(String),
    #[error("no mutually enabled profile meeting security floor for {0:?}")]
    NoSharedProfile(CryptoPurpose),
    #[error("policy version rollback rejected: candidate {candidate} < persisted floor {floor}")]
    PolicyRollback { candidate: u64, floor: u64 },
    #[error("key '{0}' is revoked")]
    KeyRevoked(String),
    #[error("unauthorized key '{0}': not trusted and not signed by an existing trust root")]
    UnauthorizedKey(String),
    #[error("self-authorization rejected for key '{0}'")]
    SelfAuthorizationRejected(String),
    #[error("invalid key authorization or revocation signature")]
    InvalidAuthorizationSignature,
    #[error("corrupt policy floor store: {0}")]
    CorruptStore(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn lookup_profile(
    id: &str,
    expected_purpose: CryptoPurpose,
) -> Result<&'static CryptoProfileSpec, AgilityError> {
    let spec = SHIPPED_PROFILES
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| AgilityError::UnknownProfile(id.to_string()))?;
    if spec.purpose != expected_purpose {
        return Err(AgilityError::WrongPurpose {
            id: id.to_string(),
            expected: expected_purpose,
            actual: spec.purpose,
        });
    }
    if !spec.lifecycle.is_enabled() || !spec.security_floor_ok {
        return Err(AgilityError::ProfileDisabledOrWeak(id.to_string()));
    }
    Ok(spec)
}

/// Returns locally enabled profiles for `purpose` ordered Preferred -> Supported -> Retiring.
pub fn enabled_profiles(purpose: CryptoPurpose) -> Vec<&'static CryptoProfileSpec> {
    let mut out: Vec<&'static CryptoProfileSpec> = SHIPPED_PROFILES
        .iter()
        .filter(|p| p.purpose == purpose && p.lifecycle.is_enabled() && p.security_floor_ok)
        .collect();
    out.sort_by_key(|p| match p.lifecycle {
        ProfileLifecycle::Preferred => 0,
        ProfileLifecycle::Supported => 1,
        ProfileLifecycle::Retiring => 2,
        ProfileLifecycle::Disabled => 3,
    });
    out
}

/// Intersects local policy against offered remote profile IDs without accepting unknown/disabled IDs.
pub fn negotiate_profile(
    purpose: CryptoPurpose,
    remote_ids: &[&str],
) -> Result<&'static CryptoProfileSpec, AgilityError> {
    for local in enabled_profiles(purpose) {
        if remote_ids.contains(&local.id) {
            return Ok(local);
        }
    }
    Err(AgilityError::NoSharedProfile(purpose))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedKeyRecord {
    pub key_id: String,
    pub purpose: CryptoPurpose,
    pub profile_id: String,
    pub pubkey_hex: String,
    pub authorized_by_key_id: String,
    pub authorization_sig_hex: String,
    pub policy_version: u64,
    pub not_before_unix: u64,
    pub not_after_unix: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRevocationRecord {
    pub revoked_key_id: String,
    pub authorized_by_key_id: String,
    pub revocation_sig_hex: String,
    pub policy_version: u64,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyFloorState {
    pub schema_version: u32,
    pub min_policy_version: u64,
    /// Per `(network, platform, channel)` monotonic release floor.
    pub release_floors: BTreeMap<String, ReleaseFloorEntry>,
    pub revoked_key_ids: BTreeSet<String>,
    pub authorized_next_keys: BTreeMap<String, AuthorizedKeyRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseFloorEntry {
    pub release_sequence: u64,
    pub version: String,
    pub updated_at_unix: u64,
    /// Optional SHA-384 digest of the verified manifest bytes for same-sequence identity conflict detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha384_hex: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFloorEnvelope {
    payload_json: String,
    sha3_384_hex: String,
}

impl Default for PolicyFloorState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            min_policy_version: 1,
            release_floors: BTreeMap::new(),
            revoked_key_ids: BTreeSet::new(),
            authorized_next_keys: BTreeMap::new(),
        }
    }
}

pub fn key_authorization_message(
    new_key_id: &str,
    purpose: CryptoPurpose,
    profile_id: &str,
    policy_version: u64,
    not_before_unix: u64,
    not_after_unix: u64,
) -> Vec<u8> {
    let p_str = match purpose {
        CryptoPurpose::Transport => "transport",
        CryptoPurpose::PeerIdentity => "peer_identity",
        CryptoPurpose::ReleaseManifest => "release_manifest",
    };
    format!(
        "UPOW-KEY-AUTH|v1|{new_key_id}|{p_str}|{profile_id}|{policy_version}|{not_before_unix}|{not_after_unix}"
    )
    .into_bytes()
}

pub fn key_revocation_message(revoked_key_id: &str, policy_version: u64, reason: &str) -> Vec<u8> {
    format!("UPOW-KEY-REVOKE|v1|{revoked_key_id}|{policy_version}|{reason}").into_bytes()
}

pub fn sha384_hex(bytes: &[u8]) -> String {
    let mut h = Sha384::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

impl PolicyFloorState {
    pub fn load_or_default(path: &Path) -> Result<Self, AgilityError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read(path)?;
        if raw.len() > 1024 * 1024 {
            return Err(AgilityError::CorruptStore("policy floor file exceeds 1 MiB".into()));
        }
        let env: PolicyFloorEnvelope = serde_json::from_slice(&raw)
            .map_err(|e| AgilityError::CorruptStore(format!("envelope parse failed: {e}")))?;
        let computed = sha3_384(env.payload_json.as_bytes()).to_hex();
        if computed != env.sha3_384_hex {
            return Err(AgilityError::CorruptStore("checksum mismatch".into()));
        }
        let state: Self = serde_json::from_str(&env.payload_json)
            .map_err(|e| AgilityError::CorruptStore(format!("payload parse failed: {e}")))?;
        if state.schema_version != 1 {
            return Err(AgilityError::CorruptStore(format!(
                "unsupported schema_version {}",
                state.schema_version
            )));
        }
        Ok(state)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), AgilityError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let payload_json = serde_json::to_string_pretty(self)
            .map_err(|e| AgilityError::CorruptStore(e.to_string()))?;
        let sha3_384_hex = sha3_384(payload_json.as_bytes()).to_hex();
        let bytes = serde_json::to_vec_pretty(&PolicyFloorEnvelope {
            payload_json,
            sha3_384_hex,
        })
        .map_err(|e| AgilityError::CorruptStore(e.to_string()))?;

        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Authorizes a replacement key ONLY when signed by an existing non-revoked trust root.
    /// A proposed key can NEVER authorize itself.
    pub fn apply_key_authorization(
        &mut self,
        record: AuthorizedKeyRecord,
        pinned_roots: &BTreeMap<String, Vec<u8>>,
        now_unix: u64,
    ) -> Result<(), AgilityError> {
        if record.policy_version < self.min_policy_version {
            return Err(AgilityError::PolicyRollback {
                candidate: record.policy_version,
                floor: self.min_policy_version,
            });
        }
        lookup_profile(&record.profile_id, record.purpose)?;
        if record.key_id == record.authorized_by_key_id {
            return Err(AgilityError::SelfAuthorizationRejected(record.key_id));
        }
        if self.revoked_key_ids.contains(&record.authorized_by_key_id) {
            return Err(AgilityError::KeyRevoked(record.authorized_by_key_id));
        }
        if self.revoked_key_ids.contains(&record.key_id) {
            return Err(AgilityError::KeyRevoked(record.key_id));
        }
        if now_unix < record.not_before_unix || now_unix > record.not_after_unix {
            return Err(AgilityError::InvalidAuthorizationSignature);
        }
        let new_pk_bytes = hex::decode(&record.pubkey_hex)
            .map_err(|_| AgilityError::CorruptStore("bad new pubkey hex".into()))?;
        let new_pk = MlDsa87PublicKey::from_bytes(&new_pk_bytes)
            .map_err(|_| AgilityError::CorruptStore("bad new ML-DSA-87 pubkey".into()))?;
        if new_pk.key_id_hex() != record.key_id {
            return Err(AgilityError::CorruptStore("new key_id mismatch".into()));
        }
        let authorizer_bytes = self
            .resolve_trusted_pubkey(&record.authorized_by_key_id, pinned_roots)
            .ok_or_else(|| AgilityError::UnauthorizedKey(record.authorized_by_key_id.clone()))?;
        let authorizer_pk = MlDsa87PublicKey::from_bytes(&authorizer_bytes)
            .map_err(|_| AgilityError::CorruptStore("bad authorizer pubkey".into()))?;
        let sig_bytes = hex::decode(&record.authorization_sig_hex)
            .map_err(|_| AgilityError::InvalidAuthorizationSignature)?;
        let sig = MlDsa87Signature::from_bytes(&sig_bytes)
            .map_err(|_| AgilityError::InvalidAuthorizationSignature)?;
        let msg = key_authorization_message(
            &record.key_id,
            record.purpose,
            &record.profile_id,
            record.policy_version,
            record.not_before_unix,
            record.not_after_unix,
        );
        if !authorizer_pk.verify_with_ctx(&msg, &sig, KEY_AUTH_CONTEXT) {
            return Err(AgilityError::InvalidAuthorizationSignature);
        }
        self.min_policy_version = self.min_policy_version.max(record.policy_version);
        self.authorized_next_keys
            .insert(record.key_id.clone(), record);
        Ok(())
    }

    pub fn apply_key_revocation(
        &mut self,
        rev: KeyRevocationRecord,
        pinned_roots: &BTreeMap<String, Vec<u8>>,
    ) -> Result<(), AgilityError> {
        if rev.policy_version < self.min_policy_version {
            return Err(AgilityError::PolicyRollback {
                candidate: rev.policy_version,
                floor: self.min_policy_version,
            });
        }
        if self.revoked_key_ids.contains(&rev.authorized_by_key_id) {
            return Err(AgilityError::KeyRevoked(rev.authorized_by_key_id));
        }
        let authorizer_bytes = self
            .resolve_trusted_pubkey(&rev.authorized_by_key_id, pinned_roots)
            .ok_or_else(|| AgilityError::UnauthorizedKey(rev.authorized_by_key_id.clone()))?;
        let authorizer_pk = MlDsa87PublicKey::from_bytes(&authorizer_bytes)
            .map_err(|_| AgilityError::CorruptStore("bad authorizer pubkey".into()))?;
        let sig_bytes = hex::decode(&rev.revocation_sig_hex)
            .map_err(|_| AgilityError::InvalidAuthorizationSignature)?;
        let sig = MlDsa87Signature::from_bytes(&sig_bytes)
            .map_err(|_| AgilityError::InvalidAuthorizationSignature)?;
        let msg = key_revocation_message(&rev.revoked_key_id, rev.policy_version, &rev.reason);
        if !authorizer_pk.verify_with_ctx(&msg, &sig, KEY_REVOKE_CONTEXT) {
            return Err(AgilityError::InvalidAuthorizationSignature);
        }
        self.min_policy_version = self.min_policy_version.max(rev.policy_version);
        self.revoked_key_ids.insert(rev.revoked_key_id.clone());
        self.authorized_next_keys.remove(&rev.revoked_key_id);
        Ok(())
    }

    pub fn resolve_trusted_pubkey(
        &self,
        key_id: &str,
        pinned_roots: &BTreeMap<String, Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if self.revoked_key_ids.contains(key_id) {
            return None;
        }
        if let Some(pk) = pinned_roots.get(key_id) {
            return Some(pk.clone());
        }
        let rec = self.authorized_next_keys.get(key_id)?;
        hex::decode(&rec.pubkey_hex).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mldsa87::MlDsa87KeyPair;

    #[test]
    fn profile_lookup_and_negotiation_reject_disabled_unknown_and_wrong_purpose() {
        assert!(lookup_profile(
            PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2,
            CryptoPurpose::Transport
        )
        .is_ok());
        assert!(matches!(
            lookup_profile(
                PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2,
                CryptoPurpose::ReleaseManifest
            ),
            Err(AgilityError::WrongPurpose { .. })
        ));
        assert!(matches!(
            lookup_profile("unknown-profile-v99", CryptoPurpose::Transport),
            Err(AgilityError::UnknownProfile(_))
        ));
        assert!(matches!(
            lookup_profile(PROFILE_TRANSPORT_NOISE_XX_X25519_V1, CryptoPurpose::Transport),
            Err(AgilityError::ProfileDisabledOrWeak(_))
        ));
        // Negotiation never selects disabled legacy Noise
        assert!(matches!(
            negotiate_profile(
                CryptoPurpose::Transport,
                &[PROFILE_TRANSPORT_NOISE_XX_X25519_V1]
            ),
            Err(AgilityError::NoSharedProfile(CryptoPurpose::Transport))
        ));
        let chosen = negotiate_profile(
            CryptoPurpose::Transport,
            &[
                PROFILE_TRANSPORT_NOISE_XX_X25519_V1,
                PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2,
            ],
        )
        .unwrap();
        assert_eq!(chosen.id, PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2);
    }

    #[test]
    fn pq05_overlap_key_rotation_self_auth_rejection_revocation_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("policy-floor.json");

        let root_a = MlDsa87KeyPair::generate().unwrap();
        let next_b = MlDsa87KeyPair::generate().unwrap();
        let mut pinned = BTreeMap::new();
        pinned.insert(root_a.pk.key_id_hex(), root_a.pk.as_bytes().to_vec());

        let mut state = PolicyFloorState::load_or_default(&store_path).unwrap();

        // 1. Self-authorization MUST fail
        let self_msg = key_authorization_message(
            &next_b.pk.key_id_hex(),
            CryptoPurpose::ReleaseManifest,
            PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1,
            2,
            100,
            2000,
        );
        let self_sig = next_b.sign_with_ctx(&self_msg, KEY_AUTH_CONTEXT).unwrap();
        let self_rec = AuthorizedKeyRecord {
            key_id: next_b.pk.key_id_hex(),
            purpose: CryptoPurpose::ReleaseManifest,
            profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
            pubkey_hex: hex::encode(next_b.pk.as_bytes()),
            authorized_by_key_id: next_b.pk.key_id_hex(),
            authorization_sig_hex: hex::encode(self_sig.as_bytes()),
            policy_version: 2,
            not_before_unix: 100,
            not_after_unix: 2000,
        };
        assert!(matches!(
            state.apply_key_authorization(self_rec, &pinned, 500),
            Err(AgilityError::SelfAuthorizationRejected(_))
        ));

        // 2. Authorized overlap rotation: root_a authorizes next_b (policy v2)
        let auth_sig = root_a.sign_with_ctx(&self_msg, KEY_AUTH_CONTEXT).unwrap();
        let valid_rec = AuthorizedKeyRecord {
            key_id: next_b.pk.key_id_hex(),
            purpose: CryptoPurpose::ReleaseManifest,
            profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
            pubkey_hex: hex::encode(next_b.pk.as_bytes()),
            authorized_by_key_id: root_a.pk.key_id_hex(),
            authorization_sig_hex: hex::encode(auth_sig.as_bytes()),
            policy_version: 2,
            not_before_unix: 100,
            not_after_unix: 2000,
        };
        state.apply_key_authorization(valid_rec, &pinned, 500).unwrap();
        state.save_atomic(&store_path).unwrap();

        // Reload survives restart
        let mut reloaded = PolicyFloorState::load_or_default(&store_path).unwrap();
        assert_eq!(reloaded.min_policy_version, 2);
        assert!(reloaded.resolve_trusted_pubkey(&next_b.pk.key_id_hex(), &pinned).is_some());

        // 3. Stale policy v1 rollback MUST fail
        let rev_msg_old = key_revocation_message(&root_a.pk.key_id_hex(), 1, "rollback");
        let rev_sig_old = next_b.sign_with_ctx(&rev_msg_old, KEY_REVOKE_CONTEXT).unwrap();
        assert!(matches!(
            reloaded.apply_key_revocation(
                KeyRevocationRecord {
                    revoked_key_id: root_a.pk.key_id_hex(),
                    authorized_by_key_id: next_b.pk.key_id_hex(),
                    revocation_sig_hex: hex::encode(rev_sig_old.as_bytes()),
                    policy_version: 1,
                    reason: "rollback".into(),
                },
                &pinned
            ),
            Err(AgilityError::PolicyRollback { candidate: 1, floor: 2 })
        ));

        // 4. Retire old root_a at policy v3, persist, verify revocation survives restart
        let rev_msg = key_revocation_message(&root_a.pk.key_id_hex(), 3, "scheduled_rotation");
        let rev_sig = next_b.sign_with_ctx(&rev_msg, KEY_REVOKE_CONTEXT).unwrap();
        reloaded
            .apply_key_revocation(
                KeyRevocationRecord {
                    revoked_key_id: root_a.pk.key_id_hex(),
                    authorized_by_key_id: next_b.pk.key_id_hex(),
                    revocation_sig_hex: hex::encode(rev_sig.as_bytes()),
                    policy_version: 3,
                    reason: "scheduled_rotation".into(),
                },
                &pinned,
            )
            .unwrap();
        reloaded.save_atomic(&store_path).unwrap();

        let after_restart = PolicyFloorState::load_or_default(&store_path).unwrap();
        assert_eq!(after_restart.min_policy_version, 3);
        assert!(after_restart.resolve_trusted_pubkey(&root_a.pk.key_id_hex(), &pinned).is_none());
        assert!(after_restart.resolve_trusted_pubkey(&next_b.pk.key_id_hex(), &pinned).is_some());

        // 5. Simulate interrupted temp file write: committed state remains intact
        std::fs::write(store_path.with_extension("json.tmp"), b"{truncated").unwrap();
        let intact = PolicyFloorState::load_or_default(&store_path).unwrap();
        assert_eq!(intact.min_policy_version, 3);
    }

    #[test]
    fn pq05_future_profile_transition_test_double_is_explicitly_blocked_without_software_upgrade() {
        // TEST DOUBLE ONLY: simulates a peer advertising a hypothetical future profile ID.
        // Without a reviewed software update adding it to SHIPPED_PROFILES, negotiation rejects it.
        const TEST_DOUBLE_FUTURE_PROFILE: &str = "test-double-future-transport-v99";
        assert!(matches!(
            negotiate_profile(CryptoPurpose::Transport, &[TEST_DOUBLE_FUTURE_PROFILE]),
            Err(AgilityError::NoSharedProfile(CryptoPurpose::Transport))
        ));
    }
}
