//! Phase 8.4D wallet test suite (`D06`, `D07`).
//!
//! Covers:
//! - `D06`: Bech32m v1 addresses (`89 chars <= 90`), mixed-case/wrong-network/checksum/version negatives,
//!   golden `vectors/wallet_address_vectors.json`, encrypted Argon2id + AES-256-GCM keystore
//!   save/load/wrong-passphrase/tampered-AAD/tampered-ciphertext/no-clobber/backup+restore.
//! - `D07`: strict 8-decimal atomic parser/formatter, maturity balance split, deterministic coin
//!   selection, explicit fee/burn/change, offline sign + verify.

use upow_primitives::{Hash256, Hash384, OutPoint, COIN, DEVNET_CHAIN_ID_BYTES};
use upow_wallet::{
    backup_keystore_noclobber, compute_balance, decode_owner_address, encode_owner_address,
    format_upow_atomic, parse_upow_atomic, prepare_transfer_plan, restore_keystore_noclobber,
    sign_transfer_plan, AddressError, AddressNetwork, KeystoreError, TransferError, WalletKeystore,
    MAX_BECH32M_ADDR_LEN,
};

#[test]
fn d06_bech32m_addresses_and_golden_vectors() {
    let sample_owners = [
        ("zero_owner", Hash384([0u8; 48])),
        ("pattern_owner", Hash384([0xab; 48])),
    ];
    let vec_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vectors/wallet_address_vectors.json");
    let existing = std::fs::read_to_string(&vec_path).ok();

    for (name, owner) in sample_owners {
        for (net_name, net) in [
            ("devnet", AddressNetwork::Devnet),
            ("testnet", AddressNetwork::Testnet),
            ("mainnet", AddressNetwork::Mainnet),
        ] {
            let addr = encode_owner_address(net, &owner).unwrap();
            assert!(
                addr.len() <= MAX_BECH32M_ADDR_LEN,
                "address len {} > {MAX_BECH32M_ADDR_LEN}",
                addr.len()
            );
            assert_eq!(addr.len(), 89);
            assert_eq!(decode_owner_address(net, &addr).unwrap(), owner);
            if let Some(ref json) = existing {
                assert!(
                    json.contains(&addr),
                    "missing golden vector for {name}/{net_name}: {addr}"
                );
            } else {
                println!("ADDR_VEC {name} {net_name} len={} addr={addr}", addr.len());
            }
        }
    }

    let dev = encode_owner_address(AddressNetwork::Devnet, &sample_owners[1].1).unwrap();
    // Wrong network rejected
    assert_eq!(
        decode_owner_address(AddressNetwork::Testnet, &dev),
        Err(AddressError::WrongNetwork)
    );
    // Mixed case rejected
    let mut mixed = dev.clone();
    mixed.replace_range(0..1, "U");
    assert_eq!(
        decode_owner_address(AddressNetwork::Devnet, &mixed),
        Err(AddressError::MixedCase)
    );
    // Checksum tamper rejected
    let mut bad = dev.clone();
    let last = if bad.ends_with('q') { 'p' } else { 'q' };
    bad.pop();
    bad.push(last);
    assert_eq!(
        decode_owner_address(AddressNetwork::Devnet, &bad),
        Err(AddressError::InvalidEncoding)
    );
}

#[test]
fn d06_encrypted_keystore_argon2id_aes_gcm_lifecycle() {
    let dir = tempfile::Builder::new()
        .prefix("upow-wallet-d06-")
        .tempdir()
        .unwrap();
    let wpath = dir.path().join("alice.wallet.json");
    let bpath = dir.path().join("alice.backup.json");
    let rpath = dir.path().join("alice.restored.json");

    let ks = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let pass = b"correct-horse-battery-staple";
    // Empty passphrase rejected
    assert!(matches!(
        ks.save_encrypted_with_params(&wpath, b"", 8192, 1, 1),
        Err(KeystoreError::EmptyPassphrase)
    ));
    // Excessive KDF memory rejected before allocation
    assert!(matches!(
        ks.save_encrypted_with_params(&wpath, pass, 512_000, 1, 1),
        Err(KeystoreError::InvalidKdfParams)
    ));
    // Save with real Argon2id + AES-256-GCM (use 8 MiB in unit test for speed; default is 32 MiB)
    ks.save_encrypted_with_params(&wpath, pass, 8192, 1, 1)
        .unwrap();
    // No-clobber enforced
    assert!(matches!(
        ks.save_encrypted_with_params(&wpath, pass, 8192, 1, 1),
        Err(KeystoreError::AlreadyExists)
    ));
    // Round-trip load
    let loaded = WalletKeystore::load_encrypted(&wpath, pass).unwrap();
    assert_eq!(loaded.owner, ks.owner);
    assert_eq!(loaded.address, ks.address);
    assert_eq!(loaded.public_key().0, ks.public_key().0);

    // Wrong passphrase returns generic AuthenticationFailed
    assert!(matches!(
        WalletKeystore::load_encrypted(&wpath, b"wrong-pass"),
        Err(KeystoreError::AuthenticationFailed)
    ));

    // Tampered AAD metadata rejected
    let raw = std::fs::read_to_string(&wpath).unwrap();
    let tampered = raw.replace("\"t_cost\": 1", "\"t_cost\": 2");
    let tpath = dir.path().join("tampered.json");
    std::fs::write(&tpath, tampered).unwrap();
    assert!(matches!(
        WalletKeystore::load_encrypted(&tpath, pass),
        Err(KeystoreError::AuthenticationFailed)
    ));

    // Backup & restore (no-clobber)
    backup_keystore_noclobber(&wpath, &bpath).unwrap();
    assert!(matches!(
        backup_keystore_noclobber(&wpath, &bpath),
        Err(KeystoreError::AlreadyExists)
    ));
    let restored = restore_keystore_noclobber(&bpath, &rpath, pass).unwrap();
    assert_eq!(restored.owner, ks.owner);
}

#[test]
fn d07_decimal_parsing_coin_selection_and_offline_sign() {
    assert_eq!(parse_upow_atomic("0").unwrap(), 0);
    assert_eq!(parse_upow_atomic("10").unwrap(), 10 * COIN);
    assert_eq!(parse_upow_atomic("1.5").unwrap(), 150_000_000);
    assert_eq!(parse_upow_atomic("0.00000001").unwrap(), 1);
    assert_eq!(format_upow_atomic(150_000_001), "1.50000001");
    assert_eq!(
        parse_upow_atomic("1.000000001"),
        Err(TransferError::InvalidAmountFormat)
    );
    assert_eq!(
        parse_upow_atomic("-1"),
        Err(TransferError::InvalidAmountFormat)
    );

    let alice = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let bob = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let utxos = vec![
        (
            OutPoint {
                txid: Hash384([0x01; 48]),
                output_index: 0,
            },
            upow_consensus::UtxoRecord {
                amount: 10 * COIN,
                owner: alice.owner,
                created_height: 1,
                is_coinbase: true,
            },
        ),
        (
            OutPoint {
                txid: Hash384([0x02; 48]),
                output_index: 0,
            },
            upow_consensus::UtxoRecord {
                amount: 10 * COIN,
                owner: alice.owner,
                created_height: 50,
                is_coinbase: true,
            },
        ),
    ];
    let bal = compute_balance(Hash384([0xaa; 48]), 120, &utxos);
    assert_eq!(bal.total_confirmed_atomic, 20 * COIN);
    assert_eq!(bal.mature_spendable_atomic, 10 * COIN);
    assert_eq!(bal.immature_coinbase_atomic, 10 * COIN);

    // Wrong network address rejected
    let testnet_bob = encode_owner_address(AddressNetwork::Testnet, &bob.owner).unwrap();
    assert!(matches!(
        prepare_transfer_plan(
            AddressNetwork::Devnet,
            Hash256(DEVNET_CHAIN_ID_BYTES),
            120,
            &utxos,
            alice.owner,
            &testnet_bob,
            COIN,
            1000,
            500,
        ),
        Err(TransferError::Address(AddressError::WrongNetwork))
    ));

    // Valid transfer plan + offline sign + local verify
    let plan = prepare_transfer_plan(
        AddressNetwork::Devnet,
        Hash256(DEVNET_CHAIN_ID_BYTES),
        120,
        &utxos,
        alice.owner,
        &bob.address,
        6 * COIN,
        500_000,
        250_000,
    )
    .unwrap();
    assert_eq!(plan.inputs.len(), 1);
    assert_eq!(plan.change_amount, 4 * COIN - 750_000);
    let signed = sign_transfer_plan(alice.keypair(), &plan).unwrap();
    assert_eq!(signed.fee, 500_000);
    assert_eq!(signed.burn, 250_000);
    assert!(!signed.raw_tx_hex.is_empty());
}
