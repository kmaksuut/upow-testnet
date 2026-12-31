#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

const EMBEDDED_PAYLOAD: &[u8] = include_bytes!("../payload/app_payload.zip");

fn main() {
    tauri_custom_installer_core::set_embedded_payload(EMBEDDED_PAYLOAD);

    tauri_custom_installer_core::register(tauri::Builder::default())
        .run(tauri::generate_context!())
        .expect("error while running custom installer application");
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use tauri_custom_installer_core::footer::{
        encode_v4_sigblock, enforce_footer_policy_with_hybrid, parse_v4_sigblock,
        read_footer_from_path, validate_footer_bounds, verify_section_sha256, verify_v4_footer,
        SectionReader, TciFooter, V4SigEntry, ED25519_PUBKEY_BYTES, ED25519_SIG_BYTES,
        ML_DSA_65_PUBKEY_BYTES, ML_DSA_65_SIG_BYTES, SIG_ALG_ED25519, SIG_ALG_ML_DSA_65,
        TCI_FOOTER_SIZE_V4,
    };

    fn sample_v4_entries() -> Vec<V4SigEntry> {
        vec![
            V4SigEntry {
                alg_id: SIG_ALG_ED25519,
                pubkey: vec![0x11; ED25519_PUBKEY_BYTES],
                setup_signature: vec![0x22; ED25519_SIG_BYTES],
                uninstaller_signature: vec![0x33; ED25519_SIG_BYTES],
            },
            V4SigEntry {
                alg_id: SIG_ALG_ML_DSA_65,
                pubkey: vec![0x44; ML_DSA_65_PUBKEY_BYTES],
                setup_signature: vec![0x55; ML_DSA_65_SIG_BYTES],
                uninstaller_signature: vec![0x66; ML_DSA_65_SIG_BYTES],
            },
        ]
    }

    #[test]
    fn sfx_v4_policy_roundtrip_and_v3_rejection() {
        let entries = sample_v4_entries();
        let sigblock = encode_v4_sigblock(&entries).expect("encode v4 sigblock");
        let parsed = parse_v4_sigblock(&sigblock).expect("parse v4 sigblock");
        assert_eq!(parsed, entries);

        let v4 = TciFooter {
            runtime_size: 100,
            ui_offset: 100,
            ui_size: 20,
            payload_offset: 120,
            payload_size: 50,
            manifest_offset: 170,
            manifest_size: 30,
            sigblock_offset: 200,
            sigblock_size: sigblock.len() as u64,
            payload_sha256: [0xaa; 32],
            ui_sha256: [0xbb; 32],
            manifest_sha256: [0xcc; 32],
            runtime_sha256: [0xdd; 32],
            format_version: 4,
            is_v2_armored: true,
            ..Default::default()
        };
        let footer_start = 200 + sigblock.len() as u64;
        assert!(validate_footer_bounds(&v4, footer_start));
        assert!(enforce_footer_policy_with_hybrid(&v4, true, true).is_ok());

        let v4_bytes = v4.to_v4_bytes();
        assert_eq!(TciFooter::from_v4_bytes(&v4_bytes), Some(v4));

        // Classical-only V3 MUST be rejected when hybrid V4 is required.
        let v3 = TciFooter {
            format_version: 3,
            ..v4
        };
        assert!(enforce_footer_policy_with_hybrid(&v3, true, true).is_err());

        // Unsigned V1/V2 MUST always be rejected.
        let v2 = TciFooter {
            format_version: 2,
            ..v4
        };
        assert!(enforce_footer_policy_with_hybrid(&v2, false, false).is_err());
        assert!(enforce_footer_policy_with_hybrid(&v2, true, true).is_err());
    }

    #[test]
    fn sfx_v4_sigblock_and_payload_tamper_rejection() {
        let entries = sample_v4_entries();
        let sigblock = encode_v4_sigblock(&entries).expect("encode v4 sigblock");

        // Trailing bytes rejected
        let mut with_trailing = sigblock.clone();
        with_trailing.push(0x00);
        assert!(parse_v4_sigblock(&with_trailing).is_err());

        // Truncated sigblock rejected
        assert!(parse_v4_sigblock(&sigblock[..sigblock.len() - 1]).is_err());

        // Duplicate/wrong-order alg_id rejected
        let mut swapped = entries.clone();
        swapped.reverse();
        assert!(encode_v4_sigblock(&swapped).is_err());

        // Write synthetic SFX V4 file to temp path
        let tmp_dir = std::env::temp_dir().join(format!("upow-sfx-v4-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let exe_path = tmp_dir.join("setup.exe");
        let runtime = vec![0x01u8; 64];
        let ui = vec![0x02u8; 16];
        let payload = vec![0x03u8; 32];
        let manifest = vec![0x04u8; 24];
        let sigblock_offset = (runtime.len() + ui.len() + payload.len() + manifest.len()) as u64;
        let v4 = TciFooter {
            runtime_size: runtime.len() as u64,
            ui_offset: runtime.len() as u64,
            ui_size: ui.len() as u64,
            payload_offset: (runtime.len() + ui.len()) as u64,
            payload_size: payload.len() as u64,
            manifest_offset: (runtime.len() + ui.len() + payload.len()) as u64,
            manifest_size: manifest.len() as u64,
            sigblock_offset,
            sigblock_size: sigblock.len() as u64,
            payload_sha256: [0xaa; 32],
            ui_sha256: [0xbb; 32],
            manifest_sha256: [0xcc; 32],
            runtime_sha256: [0xdd; 32],
            format_version: 4,
            is_v2_armored: true,
            ..Default::default()
        };
        {
            let mut f = std::fs::File::create(&exe_path).expect("create synthetic sfx");
            f.write_all(&runtime).unwrap();
            f.write_all(&ui).unwrap();
            f.write_all(&payload).unwrap();
            f.write_all(&manifest).unwrap();
            f.write_all(&sigblock).unwrap();
            f.write_all(&v4.to_v4_bytes()).unwrap();
        }

        let loaded = read_footer_from_path(&exe_path).expect("read v4 footer");
        assert_eq!(loaded.format_version, 4);
        assert_eq!(loaded.sigblock_size, sigblock.len() as u64);
        assert_eq!(TCI_FOOTER_SIZE_V4, 216);

        // Tampered payload digest fails streaming verification.
        let mut sr = SectionReader::open(&exe_path, v4.payload_offset, v4.payload_size).unwrap();
        assert!(verify_section_sha256(&mut sr, &v4.payload_sha256).is_err());

        // Forged V4 signature + wrong pins MUST fail verification.
        let wrong_ed = [0x99u8; 32];
        let wrong_pq = [0x88u8; 32];
        assert!(verify_v4_footer(&exe_path, &loaded, Some(&wrong_ed), Some(&wrong_pq)).is_err());
        assert!(verify_v4_footer(&exe_path, &loaded, Some(&[0x11; 32]), Some(&wrong_pq)).is_err());
        assert!(verify_v4_footer(&exe_path, &loaded, None, None).is_err());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
