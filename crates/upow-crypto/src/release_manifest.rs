//! Versioned, detached ML-DSA-87 release manifest verification (K04, PQ03).
//!
//! Used identically across Desktop updater, Android JNI verifier, and standalone `upow-cli`.
//! Rejects duplicate JSON keys, unknown fields, unsupported versions, expired manifests,
//! untrusted roots, revoked keys, release sequence / version rollbacks, wrong channel/platform/
//! network, mismatched byte sizes, mismatched SHA-384 digests, and post-verification swaps.

use crate::agility::{sha384_hex, PolicyFloorState, PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1};
use crate::mldsa87::{MlDsa87KeyPair, MlDsa87PublicKey, MlDsa87Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest as Sha2Digest, Sha256, Sha384};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use thiserror::Error;

pub const RELEASE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const RELEASE_MANIFEST_SIGNING_CONTEXT: &[u8] = b"UPOW-RELEASE-MANIFEST-v1";
pub const MAX_RELEASE_MANIFEST_BYTES: usize = 256 * 1024;
pub const DIGEST_ALG_SHA384: &str = "sha-384";

pub const RELEASE_INVENTORY_SCHEMA_VERSION: u32 = 1;
pub const RELEASE_INVENTORY_SIGNING_CONTEXT: &[u8] = b"UPOW-RELEASE-INVENTORY-v1";

/// Release inventory artifact role covering all distributable payloads and metadata (R02).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseInventoryRole {
    Installer,
    PortableZip,
    Cli,
    Solo,
    Apk,
    Document,
    Checksums,
    PlatformManifest,
    PlatformSignature,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseInventoryEntry {
    pub filename: String,
    pub role: ReleaseInventoryRole,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    pub sha384: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseInventoryV1 {
    pub schema_version: u32,
    pub version: String,
    pub network: String,
    pub channel: String,
    pub release_sequence: u64,
    pub source_commit: String,
    pub key_id: String,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub entries: Vec<ReleaseInventoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseArtifactRole {
    Installer,
    PortableZip,
    Cli,
    Node,
    Solo,
    Apk,
    Wasm,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseArtifactEntry {
    pub name: String,
    pub role: ReleaseArtifactRole,
    pub url: String,
    pub byte_size: u64,
    pub sha384_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_package_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_version_code: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_abi: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_signer_sha256_lineage: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifestV1 {
    pub schema_version: u32,
    pub profile_id: String,
    pub network: String,
    pub channel: String,
    pub platform: String,
    pub version: String,
    pub release_sequence: u64,
    pub key_id: String,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub digest_algorithm: String,
    pub trusted_source_origin: String,
    pub artifacts: Vec<ReleaseArtifactEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseVerifyRequest<'a> {
    pub expected_network: &'a str,
    pub expected_channel: &'a str,
    pub expected_platform: &'a str,
    pub expected_source_origin: &'a str,
    pub now_unix: u64,
    pub current_version: Option<&'a str>,
}

#[derive(Debug, Error)]
pub enum ReleaseManifestError {
    #[error("manifest exceeds maximum size ({MAX_RELEASE_MANIFEST_BYTES} bytes)")]
    ManifestTooLarge,
    #[error("malformed manifest JSON: {0}")]
    MalformedJson(String),
    #[error("duplicate JSON key rejected: '{0}'")]
    DuplicateJsonKey(String),
    #[error("unsupported schema_version {0}")]
    UnsupportedSchemaVersion(u32),
    #[error("unsupported profile_id '{0}'")]
    UnsupportedProfile(String),
    #[error("unsupported digest_algorithm '{0}'")]
    UnsupportedDigestAlgorithm(String),
    #[error("invalid manifest signature encoding")]
    InvalidSignatureEncoding,
    #[error("untrusted signing key_id '{0}'")]
    UntrustedKey(String),
    #[error("signing key_id '{0}' is revoked")]
    RevokedKey(String),
    #[error("ML-DSA-87 manifest signature verification failed")]
    SignatureInvalid,
    #[error("network mismatch: got '{got}', expected '{expected}'")]
    NetworkMismatch { got: String, expected: String },
    #[error("channel mismatch: got '{got}', expected '{expected}'")]
    ChannelMismatch { got: String, expected: String },
    #[error("platform mismatch: got '{got}', expected '{expected}'")]
    PlatformMismatch { got: String, expected: String },
    #[error("untrusted source origin: got '{got}', expected '{expected}'")]
    UntrustedOrigin { got: String, expected: String },
    #[error("manifest validity window invalid or expired")]
    ExpiredOrNotYetValid,
    #[error("release rollback rejected: seq {candidate_seq} (v{candidate_ver}) < floor seq {floor_seq} (v{floor_ver})")]
    RollbackRejected {
        candidate_seq: u64,
        candidate_ver: String,
        floor_seq: u64,
        floor_ver: String,
    },
    #[error("invalid artifact entry '{0}': {1}")]
    InvalidArtifact(String, String),
    #[error("artifact '{name}' size mismatch: got {got}, expected {expected}")]
    ArtifactSizeMismatch { name: String, got: u64, expected: u64 },
    #[error("artifact '{name}' SHA-384 digest mismatch")]
    ArtifactSha384Mismatch { name: String },
    #[error("artifact '{name}' SHA-256 digest mismatch")]
    ArtifactSha256Mismatch { name: String },
    #[error("invalid version string '{0}': {1}")]
    InvalidVersion(String, String),
    #[error("conflicting release identity at sequence {sequence}: floor v{floor_ver}, candidate v{candidate_ver}")]
    ConflictingReleaseIdentity {
        sequence: u64,
        floor_ver: String,
        candidate_ver: String,
    },
    #[error("invalid release inventory: {0}")]
    InvalidInventory(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Checks raw JSON bytes for duplicate object keys at ANY nesting depth before deserialization.
pub fn reject_duplicate_json_keys(raw: &[u8]) -> Result<(), ReleaseManifestError> {
    let text = std::str::from_utf8(raw)
        .map_err(|e| ReleaseManifestError::MalformedJson(e.to_string()))?;
    let mut chars = text.chars().peekable();

    fn skip_ws(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
        while let Some(&c) = chars.peek() {
            if c.is_ascii_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
    }

    fn parse_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<String, ReleaseManifestError> {
        if chars.next() != Some('"') {
            return Err(ReleaseManifestError::MalformedJson("expected '\"'".into()));
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Ok(s),
                '\\' => {
                    let esc = chars.next().ok_or_else(|| {
                        ReleaseManifestError::MalformedJson("unterminated escape".into())
                    })?;
                    match esc {
                        '"' => s.push('"'),
                        '\\' => s.push('\\'),
                        '/' => s.push('/'),
                        'b' => s.push('\x08'),
                        'f' => s.push('\x0c'),
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        'u' => {
                            let mut hex_buf = String::with_capacity(4);
                            for _ in 0..4 {
                                hex_buf.push(chars.next().ok_or_else(|| {
                                    ReleaseManifestError::MalformedJson("short unicode escape".into())
                                })?);
                            }
                            let code = u32::from_str_radix(&hex_buf, 16).map_err(|_| {
                                ReleaseManifestError::MalformedJson("invalid unicode escape".into())
                            })?;
                            if let Some(ch) = char::from_u32(code) {
                                s.push(ch);
                            }
                        }
                        other => {
                            return Err(ReleaseManifestError::MalformedJson(format!(
                                "invalid escape \\{other}"
                            )));
                        }
                    }
                }
                ch => s.push(ch),
            }
        }
        Err(ReleaseManifestError::MalformedJson("unterminated string".into()))
    }

    fn scan_value(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Result<(), ReleaseManifestError> {
        skip_ws(chars);
        match chars.peek().copied() {
            Some('{') => {
                chars.next();
                let mut seen = BTreeSet::new();
                skip_ws(chars);
                if chars.peek() == Some(&'}') {
                    chars.next();
                    return Ok(());
                }
                loop {
                    skip_ws(chars);
                    let key = parse_string(chars)?;
                    if !seen.insert(key.clone()) {
                        return Err(ReleaseManifestError::DuplicateJsonKey(key));
                    }
                    skip_ws(chars);
                    if chars.next() != Some(':') {
                        return Err(ReleaseManifestError::MalformedJson("expected ':'".into()));
                    }
                    scan_value(chars)?;
                    skip_ws(chars);
                    match chars.next() {
                        Some(',') => continue,
                        Some('}') => return Ok(()),
                        _ => {
                            return Err(ReleaseManifestError::MalformedJson(
                                "expected ',' or '}'".into(),
                            ));
                        }
                    }
                }
            }
            Some('[') => {
                chars.next();
                skip_ws(chars);
                if chars.peek() == Some(&']') {
                    chars.next();
                    return Ok(());
                }
                loop {
                    scan_value(chars)?;
                    skip_ws(chars);
                    match chars.next() {
                        Some(',') => continue,
                        Some(']') => return Ok(()),
                        _ => {
                            return Err(ReleaseManifestError::MalformedJson(
                                "expected ',' or ']'".into(),
                            ));
                        }
                    }
                }
            }
            Some('"') => {
                let _ = parse_string(chars)?;
                Ok(())
            }
            Some(_) => {
                while let Some(&c) = chars.peek() {
                    if matches!(c, ',' | '}' | ']') || c.is_ascii_whitespace() {
                        break;
                    }
                    chars.next();
                }
                Ok(())
            }
            None => Err(ReleaseManifestError::MalformedJson("unexpected EOF".into())),
        }
    }

    scan_value(&mut chars)?;
    skip_ws(&mut chars);
    if chars.peek().is_some() {
        return Err(ReleaseManifestError::MalformedJson("trailing characters".into()));
    }
    Ok(())
}

/// Separates recognized release tag prefixes (`desktop-v`, `android-v`, `v`) from a version string.
/// Returns `(prefix, version_part)`.
pub fn strip_release_tag_prefix(raw: &str) -> (&str, &str) {
    let s = raw.trim();
    for pfx in ["desktop-v", "android-v", "v"] {
        if let Some(rest) = s.strip_prefix(pfx) {
            return (pfx, rest);
        }
    }
    ("", s)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrereleaseIdent {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => std::cmp::Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => std::cmp::Ordering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Strict SemVer 2.0.0 representation (build metadata validated and excluded from precedence).
#[derive(Clone, Debug, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PrereleaseIdent>,
    pub build: Option<String>,
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => {
                    for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                        let o = a.cmp(b);
                        if o != std::cmp::Ordering::Equal {
                            return o;
                        }
                    }
                    self.prerelease.len().cmp(&other.prerelease.len())
                }
            })
    }
}

fn parse_canonical_u64_ident(s: &str) -> Result<u64, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("non-numeric identifier '{s}'"));
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err(format!("leading zero not allowed in '{s}'"));
    }
    s.parse::<u64>()
        .map_err(|_| format!("integer out of range in '{s}'"))
}

/// Parses a strict SemVer 2.0.0 version (rejects tag prefixes, missing fields, empty prerelease,
/// leading zeros in numeric identifiers, and invalid build metadata characters).
pub fn parse_semver(raw: &str) -> Result<SemVer, String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 128 {
        return Err("version must be 1..=128 bytes".into());
    }
    if s.starts_with('v') || s.starts_with("desktop-v") || s.starts_with("android-v") {
        return Err("tag prefix is not valid inside a SemVer version".into());
    }
    let (without_build, build) = match s.split_once('+') {
        Some((main, b)) => {
            if b.is_empty() {
                return Err("empty build metadata".into());
            }
            for seg in b.split('.') {
                if seg.is_empty()
                    || !seg
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                {
                    return Err(format!("invalid build metadata identifier '{seg}'"));
                }
            }
            (main, Some(b.to_string()))
        }
        None => (s, None),
    };
    let (core, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => {
            if p.is_empty() {
                return Err("empty prerelease suffix".into());
            }
            (c, Some(p))
        }
        None => (without_build, None),
    };
    let core_parts: Vec<&str> = core.split('.').collect();
    if core_parts.len() != 3 {
        return Err("expected MAJOR.MINOR.PATCH".into());
    }
    let major = parse_canonical_u64_ident(core_parts[0])?;
    let minor = parse_canonical_u64_ident(core_parts[1])?;
    let patch = parse_canonical_u64_ident(core_parts[2])?;

    let mut prerelease = Vec::new();
    if let Some(ps) = pre_str {
        for seg in ps.split('.') {
            if seg.is_empty() {
                return Err("empty prerelease identifier".into());
            }
            if !seg
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
            {
                return Err(format!("invalid character in prerelease identifier '{seg}'"));
            }
            if seg.bytes().all(|ch| ch.is_ascii_digit()) {
                prerelease.push(PrereleaseIdent::Numeric(parse_canonical_u64_ident(seg)?));
            } else {
                prerelease.push(PrereleaseIdent::AlphaNum(seg.to_string()));
            }
        }
    }
    Ok(SemVer {
        major,
        minor,
        patch,
        prerelease,
        build,
    })
}

/// Legacy compatibility helper returning `(major, minor, patch, is_prerelease)`.
/// Prefer `parse_semver` for strict precedence comparisons.
pub fn parse_semver_tuple(v: &str) -> Option<(u64, u64, u64, bool)> {
    let (_, ver_part) = strip_release_tag_prefix(v);
    let sv = parse_semver(ver_part).ok()?;
    Some((sv.major, sv.minor, sv.patch, !sv.prerelease.is_empty()))
}

/// Compares two SemVer 2.0.0 strings (stripping recognized tag prefixes only when absent? No:
/// accepts exact SemVer; callers with release tags must call `strip_release_tag_prefix` first).
pub fn compare_semver(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let sa = parse_semver(a).ok()?;
    let sb = parse_semver(b).ok()?;
    Some(sa.cmp(&sb))
}

pub fn floor_key(network: &str, platform: &str, channel: &str) -> String {
    format!("{network}|{platform}|{channel}")
}

/// Signs the exact raw manifest JSON bytes with detached ML-DSA-87 under the release context.
pub fn sign_manifest_bytes(
    manifest_raw_bytes: &[u8],
    signing_key: &MlDsa87KeyPair,
) -> Result<String, ReleaseManifestError> {
    if manifest_raw_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(ReleaseManifestError::ManifestTooLarge);
    }
    let sig = signing_key
        .sign_with_ctx(manifest_raw_bytes, RELEASE_MANIFEST_SIGNING_CONTEXT)
        .map_err(|_| ReleaseManifestError::SignatureInvalid)?;
    Ok(hex::encode(sig.as_bytes()))
}

/// Verifies raw bounded manifest bytes, detached ML-DSA-87 signature, trust root, revocation,
/// policy bindings, validity window, and monotonic rollback protection.
pub fn verify_release_manifest(
    manifest_raw_bytes: &[u8],
    signature_hex: &str,
    pinned_roots: &BTreeMap<String, Vec<u8>>,
    policy_floor: &mut PolicyFloorState,
    req: &ReleaseVerifyRequest<'_>,
) -> Result<ReleaseManifestV1, ReleaseManifestError> {
    if manifest_raw_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(ReleaseManifestError::ManifestTooLarge);
    }
    reject_duplicate_json_keys(manifest_raw_bytes)?;
    let manifest: ReleaseManifestV1 = serde_json::from_slice(manifest_raw_bytes)
        .map_err(|e| ReleaseManifestError::MalformedJson(e.to_string()))?;

    if manifest.schema_version != RELEASE_MANIFEST_SCHEMA_VERSION {
        return Err(ReleaseManifestError::UnsupportedSchemaVersion(
            manifest.schema_version,
        ));
    }
    if manifest.profile_id != PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1 {
        return Err(ReleaseManifestError::UnsupportedProfile(
            manifest.profile_id.clone(),
        ));
    }
    if manifest.digest_algorithm != DIGEST_ALG_SHA384 {
        return Err(ReleaseManifestError::UnsupportedDigestAlgorithm(
            manifest.digest_algorithm.clone(),
        ));
    }

    if policy_floor.revoked_key_ids.contains(&manifest.key_id) {
        return Err(ReleaseManifestError::RevokedKey(manifest.key_id.clone()));
    }
    let pk_bytes = policy_floor
        .resolve_trusted_pubkey(&manifest.key_id, pinned_roots)
        .ok_or_else(|| ReleaseManifestError::UntrustedKey(manifest.key_id.clone()))?;
    let pk = MlDsa87PublicKey::from_bytes(&pk_bytes)
        .map_err(|_| ReleaseManifestError::UntrustedKey(manifest.key_id.clone()))?;
    if pk.key_id_hex() != manifest.key_id {
        return Err(ReleaseManifestError::UntrustedKey(manifest.key_id.clone()));
    }

    let sig_bytes = hex::decode(signature_hex.trim())
        .map_err(|_| ReleaseManifestError::InvalidSignatureEncoding)?;
    let sig = MlDsa87Signature::from_bytes(&sig_bytes)
        .map_err(|_| ReleaseManifestError::InvalidSignatureEncoding)?;
    if !pk.verify_with_ctx(manifest_raw_bytes, &sig, RELEASE_MANIFEST_SIGNING_CONTEXT) {
        return Err(ReleaseManifestError::SignatureInvalid);
    }

    if manifest.network != req.expected_network {
        return Err(ReleaseManifestError::NetworkMismatch {
            got: manifest.network,
            expected: req.expected_network.to_string(),
        });
    }
    if manifest.channel != req.expected_channel {
        return Err(ReleaseManifestError::ChannelMismatch {
            got: manifest.channel,
            expected: req.expected_channel.to_string(),
        });
    }
    if manifest.platform != req.expected_platform {
        return Err(ReleaseManifestError::PlatformMismatch {
            got: manifest.platform,
            expected: req.expected_platform.to_string(),
        });
    }
    if manifest.trusted_source_origin.trim_end_matches('/')
        != req.expected_source_origin.trim_end_matches('/')
    {
        return Err(ReleaseManifestError::UntrustedOrigin {
            got: manifest.trusted_source_origin,
            expected: req.expected_source_origin.to_string(),
        });
    }
    if manifest.issued_at_unix > req.now_unix
        || manifest.expires_at_unix <= req.now_unix
        || manifest.expires_at_unix <= manifest.issued_at_unix
    {
        return Err(ReleaseManifestError::ExpiredOrNotYetValid);
    }
    if manifest.artifacts.is_empty() {
        return Err(ReleaseManifestError::MalformedJson("artifacts list is empty".into()));
    }
    for art in &manifest.artifacts {
        if art.name.is_empty()
            || art.name.contains('/')
            || art.name.contains('\\')
            || art.name.contains("..")
        {
            return Err(ReleaseManifestError::InvalidArtifact(
                art.name.clone(),
                "invalid filename".into(),
            ));
        }
        if art.byte_size == 0 {
            return Err(ReleaseManifestError::InvalidArtifact(
                art.name.clone(),
                "byte_size must be positive".into(),
            ));
        }
        if art.sha384_hex.len() != 96 || !art.sha384_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ReleaseManifestError::InvalidArtifact(
                art.name.clone(),
                "sha384_hex must be 96 hex chars".into(),
            ));
        }
        if let Some(ref s256) = art.sha256_hex {
            if s256.len() != 64 || !s256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(ReleaseManifestError::InvalidArtifact(
                    art.name.clone(),
                    "sha256_hex must be 64 hex chars".into(),
                ));
            }
        }
        let origin_prefix = manifest.trusted_source_origin.trim_end_matches('/');
        if !art.url.starts_with("https://")
            || !art.url.starts_with(&format!("{origin_prefix}/"))
        {
            return Err(ReleaseManifestError::InvalidArtifact(
                art.name.clone(),
                "artifact URL must use HTTPS strictly on the trusted source origin".into(),
            ));
        }
    }

    let candidate_sv = parse_semver(&manifest.version)
        .map_err(|e| ReleaseManifestError::InvalidVersion(manifest.version.clone(), e))?;
    let candidate_manifest_sha384 = sha384_bytes_hex(manifest_raw_bytes);

    let fk = floor_key(&manifest.network, &manifest.platform, &manifest.channel);
    if let Some(floor) = policy_floor.release_floors.get(&fk) {
        let floor_sv = parse_semver(&floor.version)
            .map_err(|e| ReleaseManifestError::InvalidVersion(floor.version.clone(), e))?;
        if manifest.release_sequence < floor.release_sequence {
            return Err(ReleaseManifestError::RollbackRejected {
                candidate_seq: manifest.release_sequence,
                candidate_ver: manifest.version,
                floor_seq: floor.release_sequence,
                floor_ver: floor.version.clone(),
            });
        }
        if candidate_sv < floor_sv {
            return Err(ReleaseManifestError::RollbackRejected {
                candidate_seq: manifest.release_sequence,
                candidate_ver: manifest.version,
                floor_seq: floor.release_sequence,
                floor_ver: floor.version.clone(),
            });
        }
        if manifest.release_sequence == floor.release_sequence {
            if candidate_sv != floor_sv {
                return Err(ReleaseManifestError::ConflictingReleaseIdentity {
                    sequence: manifest.release_sequence,
                    floor_ver: floor.version.clone(),
                    candidate_ver: manifest.version,
                });
            }
            if let Some(ref floor_digest) = floor.manifest_sha384_hex {
                if !floor_digest.eq_ignore_ascii_case(&candidate_manifest_sha384) {
                    return Err(ReleaseManifestError::ConflictingReleaseIdentity {
                        sequence: manifest.release_sequence,
                        floor_ver: floor.version.clone(),
                        candidate_ver: manifest.version,
                    });
                }
            }
        }
    }
    if let Some(cur) = req.current_version {
        let (_, cur_ver) = strip_release_tag_prefix(cur);
        let cur_sv = parse_semver(cur_ver)
            .map_err(|e| ReleaseManifestError::InvalidVersion(cur.to_string(), e))?;
        if candidate_sv < cur_sv {
            return Err(ReleaseManifestError::RollbackRejected {
                candidate_seq: manifest.release_sequence,
                candidate_ver: manifest.version,
                floor_seq: manifest.release_sequence,
                floor_ver: cur.to_string(),
            });
        }
    }

    Ok(manifest)
}

/// Records the verified release as the new durable monotonic floor for `(network, platform, channel)`.
pub fn commit_release_floor(
    policy_floor: &mut PolicyFloorState,
    manifest: &ReleaseManifestV1,
    now_unix: u64,
) {
    commit_release_floor_with_digest(policy_floor, manifest, now_unix, None);
}

/// Records the verified release and optional manifest SHA-384 digest for same-sequence conflict detection.
pub fn commit_release_floor_with_digest(
    policy_floor: &mut PolicyFloorState,
    manifest: &ReleaseManifestV1,
    now_unix: u64,
    manifest_sha384_hex: Option<String>,
) {
    let fk = floor_key(&manifest.network, &manifest.platform, &manifest.channel);
    policy_floor.release_floors.insert(
        fk,
        crate::agility::ReleaseFloorEntry {
            release_sequence: manifest.release_sequence,
            version: manifest.version.clone(),
            updated_at_unix: now_unix,
            manifest_sha384_hex,
        },
    );
}

/// Signs raw `ReleaseInventoryV1` JSON bytes with detached ML-DSA-87 under `UPOW-RELEASE-INVENTORY-v1`.
pub fn sign_inventory_bytes(
    inventory_raw_bytes: &[u8],
    signing_key: &MlDsa87KeyPair,
) -> Result<String, ReleaseManifestError> {
    if inventory_raw_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(ReleaseManifestError::ManifestTooLarge);
    }
    let sig = signing_key
        .sign_with_ctx(inventory_raw_bytes, RELEASE_INVENTORY_SIGNING_CONTEXT)
        .map_err(|_| ReleaseManifestError::SignatureInvalid)?;
    Ok(hex::encode(sig.as_bytes()))
}

/// Verifies a signed `ReleaseInventoryV1` document and optionally reconciles a staging/release directory
/// (rejecting missing entries, mismatched digests/sizes, duplicate filenames, and unexpected leftovers
/// without requiring circular self-hashing of the inventory or its detached signature).
pub fn verify_release_inventory(
    inventory_raw_bytes: &[u8],
    signature_hex: &str,
    pinned_roots: &BTreeMap<String, Vec<u8>>,
    expected_network: &str,
    expected_channel: &str,
    now_unix: u64,
    check_dir: Option<(&Path, &str, &str)>,
) -> Result<ReleaseInventoryV1, ReleaseManifestError> {
    if inventory_raw_bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err(ReleaseManifestError::ManifestTooLarge);
    }
    reject_duplicate_json_keys(inventory_raw_bytes)?;
    let inv: ReleaseInventoryV1 = serde_json::from_slice(inventory_raw_bytes)
        .map_err(|e| ReleaseManifestError::MalformedJson(e.to_string()))?;

    if inv.schema_version != RELEASE_INVENTORY_SCHEMA_VERSION {
        return Err(ReleaseManifestError::UnsupportedSchemaVersion(
            inv.schema_version,
        ));
    }
    parse_semver(&inv.version)
        .map_err(|e| ReleaseManifestError::InvalidVersion(inv.version.clone(), e))?;
    if inv.source_commit.len() != 40 || !inv.source_commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ReleaseManifestError::InvalidInventory(
            "source_commit must be a 40-char hex git SHA".into(),
        ));
    }
    let pk_bytes = pinned_roots
        .get(&inv.key_id)
        .ok_or_else(|| ReleaseManifestError::UntrustedKey(inv.key_id.clone()))?;
    let pk = MlDsa87PublicKey::from_bytes(pk_bytes)
        .map_err(|_| ReleaseManifestError::UntrustedKey(inv.key_id.clone()))?;
    if pk.key_id_hex() != inv.key_id {
        return Err(ReleaseManifestError::UntrustedKey(inv.key_id.clone()));
    }
    let sig_bytes = hex::decode(signature_hex.trim())
        .map_err(|_| ReleaseManifestError::InvalidSignatureEncoding)?;
    let sig = MlDsa87Signature::from_bytes(&sig_bytes)
        .map_err(|_| ReleaseManifestError::InvalidSignatureEncoding)?;
    if !pk.verify_with_ctx(inventory_raw_bytes, &sig, RELEASE_INVENTORY_SIGNING_CONTEXT) {
        return Err(ReleaseManifestError::SignatureInvalid);
    }
    if inv.network != expected_network {
        return Err(ReleaseManifestError::NetworkMismatch {
            got: inv.network,
            expected: expected_network.to_string(),
        });
    }
    if inv.channel != expected_channel {
        return Err(ReleaseManifestError::ChannelMismatch {
            got: inv.channel,
            expected: expected_channel.to_string(),
        });
    }
    if inv.issued_at_unix > now_unix
        || inv.expires_at_unix <= now_unix
        || inv.expires_at_unix <= inv.issued_at_unix
    {
        return Err(ReleaseManifestError::ExpiredOrNotYetValid);
    }
    if inv.entries.is_empty() {
        return Err(ReleaseManifestError::InvalidInventory(
            "inventory entries cannot be empty".into(),
        ));
    }

    let mut seen_names = BTreeSet::new();
    for e in &inv.entries {
        if e.filename.is_empty()
            || e.filename.contains('/')
            || e.filename.contains('\\')
            || e.filename.contains("..")
        {
            return Err(ReleaseManifestError::InvalidInventory(format!(
                "invalid filename '{}'",
                e.filename
            )));
        }
        if !seen_names.insert(e.filename.clone()) {
            return Err(ReleaseManifestError::InvalidInventory(format!(
                "duplicate filename '{}'",
                e.filename
            )));
        }
        if e.size_bytes == 0 {
            return Err(ReleaseManifestError::InvalidInventory(format!(
                "zero size_bytes for '{}'",
                e.filename
            )));
        }
        if e.sha384.len() != 96 || !e.sha384.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ReleaseManifestError::InvalidInventory(format!(
                "invalid sha384 for '{}'",
                e.filename
            )));
        }
        if e.sha256.len() != 64 || !e.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ReleaseManifestError::InvalidInventory(format!(
                "invalid sha256 for '{}'",
                e.filename
            )));
        }
    }

    if let Some((dir, inv_name, sig_name)) = check_dir {
        let mut actual_files = BTreeSet::new();
        for dent in std::fs::read_dir(dir)? {
            let dent = dent?;
            let ft = dent.file_type()?;
            if ft.is_file() {
                if let Some(name) = dent.file_name().to_str() {
                    actual_files.insert(name.to_string());
                }
            }
        }
        // Check exact case-sensitive membership (excluding inventory & its own sig).
        for e in &inv.entries {
            if !actual_files.contains(&e.filename) {
                return Err(ReleaseManifestError::InvalidInventory(format!(
                    "missing declared file '{}'",
                    e.filename
                )));
            }
            let p = dir.join(&e.filename);
            let meta = std::fs::metadata(&p)?;
            if meta.len() != e.size_bytes {
                return Err(ReleaseManifestError::ArtifactSizeMismatch {
                    name: e.filename.clone(),
                    got: meta.len(),
                    expected: e.size_bytes,
                });
            }
            let mut file = std::fs::File::open(&p)?;
            let mut h384 = Sha384::new();
            let mut h256 = Sha256::new();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h384.update(&buf[..n]);
                h256.update(&buf[..n]);
            }
            if hex::encode(h384.finalize()) != e.sha384.to_ascii_lowercase() {
                return Err(ReleaseManifestError::ArtifactSha384Mismatch {
                    name: e.filename.clone(),
                });
            }
            if hex::encode(h256.finalize()) != e.sha256.to_ascii_lowercase() {
                return Err(ReleaseManifestError::ArtifactSha256Mismatch {
                    name: e.filename.clone(),
                });
            }
        }
        for name in actual_files {
            if name == inv_name || name == sig_name {
                continue;
            }
            if !seen_names.contains(&name) {
                return Err(ReleaseManifestError::InvalidInventory(format!(
                    "unexpected leftover file '{name}' in release directory"
                )));
            }
        }
    }

    Ok(inv)
}

/// Verifies exact file size, SHA-384 digest, and optional SHA-256 compatibility digest.
pub fn verify_artifact_file(
    path: &Path,
    expected: &ReleaseArtifactEntry,
) -> Result<(), ReleaseManifestError> {
    let meta = std::fs::metadata(path)?;
    if meta.len() != expected.byte_size {
        return Err(ReleaseManifestError::ArtifactSizeMismatch {
            name: expected.name.clone(),
            got: meta.len(),
            expected: expected.byte_size,
        });
    }
    let mut file = std::fs::File::open(path)?;
    let mut h384 = Sha384::new();
    let mut h256 = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h384.update(&buf[..n]);
        h256.update(&buf[..n]);
    }
    let got_384 = hex::encode(h384.finalize());
    if got_384 != expected.sha384_hex.to_ascii_lowercase() {
        return Err(ReleaseManifestError::ArtifactSha384Mismatch {
            name: expected.name.clone(),
        });
    }
    if let Some(ref exp_256) = expected.sha256_hex {
        let got_256 = hex::encode(h256.finalize());
        if got_256 != exp_256.to_ascii_lowercase() {
            return Err(ReleaseManifestError::ArtifactSha256Mismatch {
                name: expected.name.clone(),
            });
        }
    }
    Ok(())
}

/// Computes SHA-384 hex digest of a file (helper for signing & staging re-verification).
pub fn sha384_file_hex(path: &Path) -> Result<(u64, String), std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut h384 = Sha384::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        h384.update(&buf[..n]);
    }
    Ok((total, hex::encode(h384.finalize())))
}

pub fn sha384_bytes_hex(bytes: &[u8]) -> String {
    sha384_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agility::{key_revocation_message, KeyRevocationRecord, KEY_REVOKE_CONTEXT};

    fn build_fixture_manifest(kp: &MlDsa87KeyPair, artifact_path: &Path, seq: u64, ver: &str, channel: &str, expires: u64) -> (Vec<u8>, String, ReleaseArtifactEntry) {
        let bytes = std::fs::read(artifact_path).unwrap();
        let sha384 = sha384_bytes_hex(&bytes);
        let mut h256 = Sha256::new();
        h256.update(&bytes);
        let sha256 = hex::encode(h256.finalize());
        let entry = ReleaseArtifactEntry {
            name: "upow-desktop-1.0.8-x64-setup.exe".into(),
            role: ReleaseArtifactRole::Installer,
            url: "https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.8/upow-desktop-1.0.8-x64-setup.exe".into(),
            byte_size: bytes.len() as u64,
            sha384_hex: sha384,
            sha256_hex: Some(sha256),
            android_package_id: None,
            android_version_code: None,
            android_abi: None,
            android_signer_sha256_lineage: None,
        };
        let manifest = ReleaseManifestV1 {
            schema_version: 1,
            profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
            network: "UPOW-TESTNET-2".into(),
            channel: channel.into(),
            platform: "windows-x86_64".into(),
            version: ver.into(),
            release_sequence: seq,
            key_id: kp.pk.key_id_hex(),
            issued_at_unix: 1000,
            expires_at_unix: expires,
            digest_algorithm: DIGEST_ALG_SHA384.into(),
            trusted_source_origin: "https://github.com/kmaksuut/upow-testnet".into(),
            artifacts: vec![entry.clone()],
        };
        let raw = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = sign_manifest_bytes(&raw, kp).unwrap();
        (raw, sig, entry)
    }

    #[test]
    fn pq03_release_manifest_full_negative_matrix() {
        let dir = tempfile::tempdir().unwrap();
        let art_path = dir.path().join("setup.exe");
        std::fs::write(&art_path, b"synthetic-signed-installer-payload-v1").unwrap();
        let floor_path = dir.path().join("floor.json");

        let root_kp = MlDsa87KeyPair::generate().unwrap();
        let rogue_kp = MlDsa87KeyPair::generate().unwrap();
        let mut pinned = BTreeMap::new();
        pinned.insert(root_kp.pk.key_id_hex(), root_kp.pk.as_bytes().to_vec());

        let req = ReleaseVerifyRequest {
            expected_network: "UPOW-TESTNET-2",
            expected_channel: "beta",
            expected_platform: "windows-x86_64",
            expected_source_origin: "https://github.com/kmaksuut/upow-testnet",
            now_unix: 2000,
            current_version: Some("1.0.7"),
        };

        let (raw, sig, entry) = build_fixture_manifest(&root_kp, &art_path, 10, "1.0.8", "beta", 5000);
        let mut floor = PolicyFloorState::load_or_default(&floor_path).unwrap();

        // 1. Valid manifest + valid artifact passes
        let verified = verify_release_manifest(&raw, &sig, &pinned, &mut floor, &req).unwrap();
        verify_artifact_file(&art_path, &verified.artifacts[0]).unwrap();
        commit_release_floor(&mut floor, &verified, 2000);
        floor.save_atomic(&floor_path).unwrap();

        // 2. Duplicate JSON key rejected
        let dup_raw = format!(r#"{{"schema_version":1,"schema_version":1}}"#).into_bytes();
        assert!(matches!(
            reject_duplicate_json_keys(&dup_raw),
            Err(ReleaseManifestError::DuplicateJsonKey(_))
        ));

        // 3. Valid SHA-256/SHA-384 artifact checksum with INVALID ML-DSA-87 signature MUST fail
        let mut bad_sig = hex::decode(&sig).unwrap();
        bad_sig[0] ^= 0xff;
        assert!(matches!(
            verify_release_manifest(&raw, &hex::encode(bad_sig), &pinned, &mut floor, &req),
            Err(ReleaseManifestError::SignatureInvalid)
        ));

        // 4. Untrusted root rejected
        let (rogue_raw, rogue_sig, _) = build_fixture_manifest(&rogue_kp, &art_path, 11, "1.0.9", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&rogue_raw, &rogue_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::UntrustedKey(_))
        ));

        // 5. Altered manifest field fails signature
        let altered = String::from_utf8(raw.clone()).unwrap().replace("1.0.8", "1.0.9").into_bytes();
        assert!(matches!(
            verify_release_manifest(&altered, &sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::SignatureInvalid)
        ));

        // 6. Expired release rejected
        let (exp_raw, exp_sig, _) = build_fixture_manifest(&root_kp, &art_path, 11, "1.0.9", "beta", 1500);
        assert!(matches!(
            verify_release_manifest(&exp_raw, &exp_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::ExpiredOrNotYetValid)
        ));

        // 7. Wrong channel rejected
        let (ch_raw, ch_sig, _) = build_fixture_manifest(&root_kp, &art_path, 11, "1.0.9", "stable", 5000);
        assert!(matches!(
            verify_release_manifest(&ch_raw, &ch_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::ChannelMismatch { .. })
        ));

        // 8. Rollback after restart rejected (seq 9 < persisted floor 10)
        let mut reloaded_floor = PolicyFloorState::load_or_default(&floor_path).unwrap();
        let (rb_raw, rb_sig, _) = build_fixture_manifest(&root_kp, &art_path, 9, "1.0.8", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&rb_raw, &rb_sig, &pinned, &mut reloaded_floor, &req),
            Err(ReleaseManifestError::RollbackRejected { .. })
        ));

        // 9. Post-verification byte swap detected
        std::fs::write(&art_path, b"swapped-malicious-installer-payload!!").unwrap();
        assert!(matches!(
            verify_artifact_file(&art_path, &entry),
            Err(ReleaseManifestError::ArtifactSha384Mismatch { .. })
        ));

        // 10. Revoked key rejected
        let rev_msg = key_revocation_message(&root_kp.pk.key_id_hex(), 2, "compromise");
        let rev_sig = root_kp.sign_with_ctx(&rev_msg, KEY_REVOKE_CONTEXT).unwrap();
        reloaded_floor
            .apply_key_revocation(
                KeyRevocationRecord {
                    revoked_key_id: root_kp.pk.key_id_hex(),
                    authorized_by_key_id: root_kp.pk.key_id_hex(),
                    revocation_sig_hex: hex::encode(rev_sig.as_bytes()),
                    policy_version: 2,
                    reason: "compromise".into(),
                },
                &pinned,
            )
            .unwrap();
        assert!(matches!(
            verify_release_manifest(&raw, &sig, &pinned, &mut reloaded_floor, &req),
            Err(ReleaseManifestError::RevokedKey(_))
        ));
    }

    #[test]
    fn r06_semver_precedence_and_r04_origin_and_r02_inventory() {
        // Tag prefix separation
        assert_eq!(strip_release_tag_prefix("desktop-v1.0.9-beta.2"), ("desktop-v", "1.0.9-beta.2"));
        assert_eq!(strip_release_tag_prefix("android-v1.0.9"), ("android-v", "1.0.9"));
        assert_eq!(strip_release_tag_prefix("v1.0.9"), ("v", "1.0.9"));
        assert_eq!(strip_release_tag_prefix("1.0.9"), ("", "1.0.9"));

        // Strict SemVer 2.0.0 shared fixture ordering
        let b2 = parse_semver("1.0.9-beta.2").unwrap();
        let b10 = parse_semver("1.0.9-beta.10").unwrap();
        let rc1 = parse_semver("1.0.9-rc.1").unwrap();
        let rel = parse_semver("1.0.9").unwrap();
        assert!(b2 < b10);
        assert!(b10 < rc1);
        assert!(rc1 < rel);
        assert_eq!(compare_semver("1.0.9-beta.2", "1.0.9-beta.10"), Some(std::cmp::Ordering::Less));

        // Build metadata equal precedence
        assert_eq!(
            compare_semver("1.0.9+build.1", "1.0.9+build.2"),
            Some(std::cmp::Ordering::Equal)
        );

        // Reject invalid / noncanonical versions
        for bad in [
            "",
            "1.0",
            "1.0.9-",
            "1.0.9-beta..1",
            "1.0.9-01",
            "01.0.9",
            "1.02.9",
            "1.0.09",
            "v1.0.9",
            "1.0.9+",
            "1.0.9+bad_meta!",
        ] {
            assert!(parse_semver(bad).is_err(), "expected rejection for '{bad}'");
        }

        // Cross-repo GitHub URL bypass MUST fail (R04)
        let dir = tempfile::tempdir().unwrap();
        let art_path = dir.path().join("upow-desktop-1.0.8-x64-setup.exe");
        std::fs::write(&art_path, b"fixture-installer").unwrap();
        let kp = MlDsa87KeyPair::generate().unwrap();
        let mut pinned = BTreeMap::new();
        pinned.insert(kp.pk.key_id_hex(), kp.pk.as_bytes().to_vec());
        let (_, _, mut entry) = build_fixture_manifest(&kp, &art_path, 20, "1.0.9", "beta", 5000);
        entry.url = "https://github.com/evil-owner/other-repo/releases/download/v1.0.9/upow-desktop-1.0.8-x64-setup.exe".into();
        let evil_manifest = ReleaseManifestV1 {
            schema_version: 1,
            profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
            network: "UPOW-TESTNET-2".into(),
            channel: "beta".into(),
            platform: "windows-x86_64".into(),
            version: "1.0.9".into(),
            release_sequence: 20,
            key_id: kp.pk.key_id_hex(),
            issued_at_unix: 1000,
            expires_at_unix: 5000,
            digest_algorithm: DIGEST_ALG_SHA384.into(),
            trusted_source_origin: "https://github.com/kmaksuut/upow-testnet".into(),
            artifacts: vec![entry],
        };
        let evil_raw = serde_json::to_vec_pretty(&evil_manifest).unwrap();
        let evil_sig = sign_manifest_bytes(&evil_raw, &kp).unwrap();
        let mut floor = PolicyFloorState::default();
        let req = ReleaseVerifyRequest {
            expected_network: "UPOW-TESTNET-2",
            expected_channel: "beta",
            expected_platform: "windows-x86_64",
            expected_source_origin: "https://github.com/kmaksuut/upow-testnet",
            now_unix: 2000,
            current_version: Some("1.0.8"),
        };
        assert!(matches!(
            verify_release_manifest(&evil_raw, &evil_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::InvalidArtifact(_, _))
        ));

        // Same-sequence conflicting identity rejected, floor preserved (R06)
        let (m1_raw, m1_sig, _) = build_fixture_manifest(&kp, &art_path, 50, "1.0.9", "beta", 5000);
        let v1 = verify_release_manifest(&m1_raw, &m1_sig, &pinned, &mut floor, &req).unwrap();
        commit_release_floor_with_digest(&mut floor, &v1, 2000, Some(sha384_bytes_hex(&m1_raw)));
        let (m2_raw, m2_sig, _) = build_fixture_manifest(&kp, &art_path, 50, "1.0.10", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&m2_raw, &m2_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::ConflictingReleaseIdentity { sequence: 50, .. })
        ));
        assert_eq!(floor.release_floors["UPOW-TESTNET-2|windows-x86_64|beta"].version, "1.0.9");

        // Higher version with lower sequence rejected
        let (m3_raw, m3_sig, _) = build_fixture_manifest(&kp, &art_path, 49, "2.0.0", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&m3_raw, &m3_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::RollbackRejected { .. })
        ));

        // Lower version with higher sequence rejected
        let (m4_raw, m4_sig, _) = build_fixture_manifest(&kp, &art_path, 51, "1.0.8", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&m4_raw, &m4_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::RollbackRejected { .. })
        ));

        // Unparseable version rejected explicitly (never skipped)
        let (m5_raw, m5_sig, _) = build_fixture_manifest(&kp, &art_path, 52, "1.0.9-", "beta", 5000);
        assert!(matches!(
            verify_release_manifest(&m5_raw, &m5_sig, &pinned, &mut floor, &req),
            Err(ReleaseManifestError::InvalidVersion(_, _))
        ));

        // Complete signed release inventory covering all 6 historical payload names (R02)
        let inv_dir = tempfile::tempdir().unwrap();
        let specs = [
            ("upow-desktop-1.0.8-x64-setup.exe", ReleaseInventoryRole::Installer, Some("windows-x86_64")),
            ("upow-desktop-1.0.8-windows-x64-portable.zip", ReleaseInventoryRole::PortableZip, Some("windows-x86_64")),
            ("upow-cli-1.0.8-windows-x64.exe", ReleaseInventoryRole::Cli, Some("windows-x86_64")),
            ("upow-solo-1.0.8-windows-x64.exe", ReleaseInventoryRole::Solo, Some("windows-x86_64")),
            ("upow-android-1.0.8-arm64-v8a.apk", ReleaseInventoryRole::Apk, Some("android-arm64")),
            ("upow-whitepaper-1.0.8.pdf", ReleaseInventoryRole::Document, None),
        ];
        let mut entries = Vec::new();
        for (name, role, plat) in specs {
            let content = format!("fixture-bytes-for-{name}").into_bytes();
            std::fs::write(inv_dir.path().join(name), &content).unwrap();
            let mut h256 = Sha256::new();
            h256.update(&content);
            entries.push(ReleaseInventoryEntry {
                filename: name.into(),
                role,
                size_bytes: content.len() as u64,
                platform: plat.map(str::to_string),
                sha384: sha384_bytes_hex(&content),
                sha256: hex::encode(h256.finalize()),
            });
        }
        let inv = ReleaseInventoryV1 {
            schema_version: RELEASE_INVENTORY_SCHEMA_VERSION,
            version: "1.0.8".into(),
            network: "UPOW-TESTNET-2".into(),
            channel: "beta".into(),
            release_sequence: 1798732833,
            source_commit: "b60013adb3f89f6bd9f196a0d21a9480d5dbcf72".into(),
            key_id: kp.pk.key_id_hex(),
            issued_at_unix: 1000,
            expires_at_unix: 5000,
            entries,
        };
        let inv_raw = serde_json::to_vec_pretty(&inv).unwrap();
        let inv_sig = sign_inventory_bytes(&inv_raw, &kp).unwrap();
        std::fs::write(inv_dir.path().join("release-inventory-v1.json"), &inv_raw).unwrap();
        std::fs::write(inv_dir.path().join("release-inventory-v1.json.sig"), &inv_sig).unwrap();

        let verified_inv = verify_release_inventory(
            &inv_raw,
            &inv_sig,
            &pinned,
            "UPOW-TESTNET-2",
            "beta",
            2000,
            Some((inv_dir.path(), "release-inventory-v1.json", "release-inventory-v1.json.sig")),
        )
        .unwrap();
        assert_eq!(verified_inv.entries.len(), 6);

        // Unexpected leftover file MUST be rejected
        std::fs::write(inv_dir.path().join("unexpected-leftover.bin"), b"junk").unwrap();
        assert!(matches!(
            verify_release_inventory(
                &inv_raw,
                &inv_sig,
                &pinned,
                "UPOW-TESTNET-2",
                "beta",
                2000,
                Some((inv_dir.path(), "release-inventory-v1.json", "release-inventory-v1.json.sig")),
            ),
            Err(ReleaseManifestError::InvalidInventory(_))
        ));
    }
}
