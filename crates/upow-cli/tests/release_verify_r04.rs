//! Integration tests for `upow-cli release` manifest & inventory verification (R02, R04, R06).
use std::process::Command;
use upow_crypto::mldsa87::MlDsa87KeyPair;
use upow_crypto::release_manifest::{
    sha384_bytes_hex, sign_inventory_bytes, sign_manifest_bytes, ReleaseArtifactEntry,
    ReleaseArtifactRole, ReleaseInventoryEntry, ReleaseInventoryRole, ReleaseInventoryV1,
    ReleaseManifestV1, DIGEST_ALG_SHA384, RELEASE_INVENTORY_SCHEMA_VERSION,
};
use upow_crypto::agility::PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1;

fn sha256_hex_via_test(bytes: &[u8]) -> String {
    // Use PowerShell/pure-Rust SHA-256? Avoid external dep: compute via deterministic helper or upow_crypto::sha2?
    // Check upow_crypto re-export or call cargo's built-in? Use a tiny FIPS 180-4 SHA-256 helper for test fixtures.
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
    let mut msg = bytes.to_vec();
    let bit_len = (bytes.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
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
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(temp1);
            d = c; c = b; b = a; a = temp1.wrapping_add(temp2);
        }
        h = [
            h[0].wrapping_add(a), h[1].wrapping_add(b), h[2].wrapping_add(c), h[3].wrapping_add(d),
            h[4].wrapping_add(e), h[5].wrapping_add(f), h[6].wrapping_add(g), h[7].wrapping_add(hh),
        ];
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_upow-cli")
}

#[test]
fn r04_r02_offline_verify_examples_and_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let kp = MlDsa87KeyPair::generate().unwrap();
    let pk_path = dir.path().join("approved-release-root.hex");
    let sk_path = dir.path().join("test-only-root.sk.hex");
    std::fs::write(&pk_path, hex::encode(kp.pk.as_bytes())).unwrap();
    std::fs::write(&sk_path, hex::encode(&*kp.export_secret_bytes())).unwrap();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let issued = now.saturating_sub(60);
    let expires = now + 86_400;

    let origin = "https://github.com/kmaksuut/upow-testnet";

    // Windows beta fixture matching R04 example command
    let win_art_name = "upow-desktop-1.0.8-x64-setup.exe";
    let win_art_bytes = b"synthetic-windows-setup-payload";
    let win_art_path = dir.path().join(win_art_name);
    std::fs::write(&win_art_path, win_art_bytes).unwrap();
    let win_sha256 = sha256_hex_via_test(win_art_bytes);
    let win_mf = ReleaseManifestV1 {
        schema_version: 1,
        profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
        network: "UPOW-TESTNET-2".into(),
        channel: "beta".into(),
        platform: "windows-x86_64".into(),
        version: "1.0.8".into(),
        release_sequence: 100,
        key_id: kp.pk.key_id_hex(),
        issued_at_unix: issued,
        expires_at_unix: expires,
        digest_algorithm: DIGEST_ALG_SHA384.into(),
        trusted_source_origin: origin.into(),
        artifacts: vec![ReleaseArtifactEntry {
            name: win_art_name.into(),
            role: ReleaseArtifactRole::Installer,
            url: format!("{origin}/releases/download/v1.0.8/{win_art_name}"),
            byte_size: win_art_bytes.len() as u64,
            sha384_hex: sha384_bytes_hex(win_art_bytes),
            sha256_hex: Some(win_sha256.clone()),
            android_package_id: None,
            android_version_code: None,
            android_abi: None,
            android_signer_sha256_lineage: None,
        }],
    };
    let win_mf_path = dir.path().join("release-manifest-beta-windows-x86_64.json");
    let win_sig_path = dir.path().join("release-manifest-beta-windows-x86_64.json.sig");
    let win_raw = serde_json::to_vec_pretty(&win_mf).unwrap();
    std::fs::write(&win_mf_path, &win_raw).unwrap();
    let win_sig = sign_manifest_bytes(&win_raw, &kp).unwrap();
    std::fs::write(&win_sig_path, format!("{win_sig}\n")).unwrap();

    // Android beta fixture matching R04 example command
    let and_art_name = "upow-android-1.0.8-arm64-v8a.apk";
    let and_art_bytes = b"synthetic-android-apk-payload";
    let and_art_path = dir.path().join(and_art_name);
    std::fs::write(&and_art_path, and_art_bytes).unwrap();
    let and_sha256 = sha256_hex_via_test(and_art_bytes);
    let and_mf = ReleaseManifestV1 {
        schema_version: 1,
        profile_id: PROFILE_RELEASE_MANIFEST_MLDSA87_SHA384_V1.into(),
        network: "UPOW-TESTNET-2".into(),
        channel: "beta".into(),
        platform: "android-arm64".into(),
        version: "1.0.8".into(),
        release_sequence: 100,
        key_id: kp.pk.key_id_hex(),
        issued_at_unix: issued,
        expires_at_unix: expires,
        digest_algorithm: DIGEST_ALG_SHA384.into(),
        trusted_source_origin: origin.into(),
        artifacts: vec![ReleaseArtifactEntry {
            name: and_art_name.into(),
            role: ReleaseArtifactRole::Apk,
            url: format!("{origin}/releases/download/v1.0.8/{and_art_name}"),
            byte_size: and_art_bytes.len() as u64,
            sha384_hex: sha384_bytes_hex(and_art_bytes),
            sha256_hex: Some(and_sha256.clone()),
            android_package_id: Some("local.upow.testnet1".into()),
            android_version_code: Some(10009),
            android_abi: Some("arm64-v8a".into()),
            android_signer_sha256_lineage: None,
        }],
    };
    let and_mf_path = dir.path().join("release-manifest.json");
    let and_sig_path = dir.path().join("release-manifest.json.sig");
    let and_raw = serde_json::to_vec_pretty(&and_mf).unwrap();
    std::fs::write(&and_mf_path, &and_raw).unwrap();
    let and_sig = sign_manifest_bytes(&and_raw, &kp).unwrap();
    std::fs::write(&and_sig_path, format!("{and_sig}\n")).unwrap();

    // 1. Read-only verify-manifest for Windows (no floor file mutated)
    let out_win = Command::new(cli_bin())
        .args([
            "release", "verify-manifest",
            "--manifest", win_mf_path.to_str().unwrap(),
            "--sig", win_sig_path.to_str().unwrap(),
            "--root-pk-file", pk_path.to_str().unwrap(),
            "--network", "UPOW-TESTNET-2",
            "--channel", "beta",
            "--platform", "windows-x86_64",
            "--origin", origin,
            "--artifact", win_art_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_win.status.success(), "stderr={}", String::from_utf8_lossy(&out_win.stderr));
    let jwin: serde_json::Value = serde_json::from_slice(&out_win.stdout).unwrap();
    assert_eq!(jwin["signature_verified"], true);
    assert_eq!(jwin["payload_verified"], true);
    assert_eq!(jwin["floor_committed"], false);

    // 2. Read-only verify-manifest for Android
    let out_and = Command::new(cli_bin())
        .args([
            "release", "verify-manifest",
            "--manifest", and_mf_path.to_str().unwrap(),
            "--sig", and_sig_path.to_str().unwrap(),
            "--root-pk-file", pk_path.to_str().unwrap(),
            "--network", "UPOW-TESTNET-2",
            "--channel", "beta",
            "--platform", "android-arm64",
            "--origin", origin,
            "--artifact", and_art_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_and.status.success(), "stderr={}", String::from_utf8_lossy(&out_and.stderr));
    let jand: serde_json::Value = serde_json::from_slice(&out_and.stdout).unwrap();
    assert_eq!(jand["signature_verified"], true);
    assert_eq!(jand["payload_verified"], true);
    assert_eq!(jand["floor_committed"], false);

    // 3. Reject --commit-floor with no --floor-file
    let out_bad_commit = Command::new(cli_bin())
        .args([
            "release", "verify-manifest",
            "--manifest", win_mf_path.to_str().unwrap(),
            "--sig", win_sig_path.to_str().unwrap(),
            "--root-pk-file", pk_path.to_str().unwrap(),
            "--network", "UPOW-TESTNET-2",
            "--channel", "beta",
            "--platform", "windows-x86_64",
            "--origin", origin,
            "--commit-floor",
        ])
        .output()
        .unwrap();
    assert!(!out_bad_commit.status.success());

    // 4. Commit floor explicitly and assert persistence
    let floor_path = dir.path().join("floor.json");
    let out_commit = Command::new(cli_bin())
        .args([
            "release", "verify-manifest",
            "--manifest", win_mf_path.to_str().unwrap(),
            "--sig", win_sig_path.to_str().unwrap(),
            "--root-pk-file", pk_path.to_str().unwrap(),
            "--network", "UPOW-TESTNET-2",
            "--channel", "beta",
            "--platform", "windows-x86_64",
            "--origin", origin,
            "--floor-file", floor_path.to_str().unwrap(),
            "--commit-floor",
        ])
        .output()
        .unwrap();
    assert!(out_commit.status.success());
    let jc: serde_json::Value = serde_json::from_slice(&out_commit.stdout).unwrap();
    assert_eq!(jc["floor_committed"], true);
    assert_eq!(jc["payload_verified"], "not_requested");
    assert!(floor_path.is_file());

    // 5. Complete release inventory CLI verification covering payloads without self-hash
    let inv_dir = tempfile::tempdir().unwrap();
    let mut entries = Vec::new();
    for (name, role, plat) in [
        ("upow-desktop-1.0.8-x64-setup.exe", ReleaseInventoryRole::Installer, Some("windows-x86_64")),
        ("upow-desktop-1.0.8-windows-x64-portable.zip", ReleaseInventoryRole::PortableZip, Some("windows-x86_64")),
        ("upow-cli-1.0.8-windows-x64.exe", ReleaseInventoryRole::Cli, Some("windows-x86_64")),
        ("upow-solo-1.0.8-windows-x64.exe", ReleaseInventoryRole::Solo, Some("windows-x86_64")),
        ("upow-android-1.0.8-arm64-v8a.apk", ReleaseInventoryRole::Apk, Some("android-arm64")),
        ("upow-whitepaper-1.0.8.pdf", ReleaseInventoryRole::Document, None),
    ] {
        let data = format!("cli-inv-{name}").into_bytes();
        std::fs::write(inv_dir.path().join(name), &data).unwrap();
        entries.push(ReleaseInventoryEntry {
            filename: name.into(),
            role,
            size_bytes: data.len() as u64,
            platform: plat.map(str::to_string),
            sha384: sha384_bytes_hex(&data),
            sha256: sha256_hex_via_test(&data),
        });
    }
    let inv = ReleaseInventoryV1 {
        schema_version: RELEASE_INVENTORY_SCHEMA_VERSION,
        version: "1.0.8".into(),
        network: "UPOW-TESTNET-2".into(),
        channel: "beta".into(),
        release_sequence: 100,
        source_commit: "b60013adb3f89f6bd9f196a0d21a9480d5dbcf72".into(),
        key_id: kp.pk.key_id_hex(),
        issued_at_unix: issued,
        expires_at_unix: expires,
        entries,
    };
    let inv_raw = serde_json::to_vec_pretty(&inv).unwrap();
    let inv_path = inv_dir.path().join("release-inventory-v1.json");
    let inv_sig_path = inv_dir.path().join("release-inventory-v1.json.sig");
    std::fs::write(&inv_path, &inv_raw).unwrap();
    std::fs::write(&inv_sig_path, format!("{}\n", sign_inventory_bytes(&inv_raw, &kp).unwrap())).unwrap();

    let out_inv = Command::new(cli_bin())
        .args([
            "release", "verify-inventory",
            "--inventory", inv_path.to_str().unwrap(),
            "--sig", inv_sig_path.to_str().unwrap(),
            "--root-pk-file", pk_path.to_str().unwrap(),
            "--network", "UPOW-TESTNET-2",
            "--channel", "beta",
            "--dir", inv_dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out_inv.status.success(), "stderr={}", String::from_utf8_lossy(&out_inv.stderr));
    let jinv: serde_json::Value = serde_json::from_slice(&out_inv.stdout).unwrap();
    assert_eq!(jinv["directory_verified"], true);
    assert_eq!(jinv["entry_count"], 6);
}
