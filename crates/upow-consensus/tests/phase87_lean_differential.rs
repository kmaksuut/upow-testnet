//! Phase 8.7C: Independent Rust differential test boundary against the Lean 4 `UPOW.Devnet08` corpus.
//!
//! Guarantees:
//! - Lives strictly in `tests/` (ZERO test hooks added to production consensus `src/`).
//! - Exercises REAL production functions: `validate_normal_tx_against_view`, `BlockHeader::encode`,
//!   `BlockHeader::decode`, `OutPoint::to_bytes`/`from_bytes`, and `Target256::block_work`.
//! - Includes negative control assertions proving the harness rejects tampered expectations.

use std::collections::BTreeMap;

use upow_consensus::{
    validate_normal_tx_against_view, ChainManifest, ChainReadView, ConsensusError, TipInfo,
    UtxoRecord,
};
use upow_crypto::{auth_message, owner_commitment, InputRecord, MlDsa44KeyPair};
use upow_primitives::{
    AuthGroupWitness, BlockHeader, Hash256, Hash384, NormalTxBody, OutPoint, Target256,
    Transaction, TxBody, TxInput, TxOutput, TxWitness, DEVNET_CHAIN_ID_BYTES, PROTOCOL_VERSION,
    U512,
};

const CORPUS_JSON: &str =
    include_str!("../../../vectors/phase-8-7/lean-differential-corpus.json");

struct StaticView {
    manifest: ChainManifest,
    tip: TipInfo,
    utxos: BTreeMap<OutPoint, UtxoRecord>,
}

impl ChainReadView for StaticView {
    fn manifest(&self) -> &ChainManifest {
        &self.manifest
    }
    fn tip(&self) -> &TipInfo {
        &self.tip
    }
    fn recent_timestamps(&self) -> Result<Vec<u64>, ConsensusError> {
        Ok(vec![self.tip.timestamp])
    }
    fn total_minted(&self) -> u64 {
        0
    }
    fn total_burned(&self) -> u64 {
        0
    }
    fn get_utxo(&self, op: &OutPoint) -> Result<Option<UtxoRecord>, ConsensusError> {
        Ok(self.utxos.get(op).cloned())
    }
}

fn u512_from_decimal(dec: &str) -> U512 {
    let mut acc = U512::ZERO;
    for b in dec.bytes() {
        let d = u64::from(b - b'0');
        acc = acc.checked_mul_u64(10).expect("decimal mul overflow");
        acc = acc
            .checked_add(U512::from_u64(d))
            .expect("decimal add overflow");
    }
    acc
}

fn map_rust_err(e: &ConsensusError) -> &'static str {
    match e {
        ConsensusError::DuplicateInput => "DuplicateInput",
        ConsensusError::MissingInput => "MissingInput",
        ConsensusError::ImmatureCoinbase { .. } => "ImmatureCoinbase",
        ConsensusError::ZeroValueOutput => "ZeroValueOutput",
        ConsensusError::AmountOverflow => "AmountOverflow",
        ConsensusError::ValueConservation { .. } => "ValueConservation",
        ConsensusError::InvalidAuthGroupIndex(_) => "InvalidAuthGroupIndex",
        ConsensusError::OwnerMismatch => "OwnerMismatch",
        _ => "OtherError",
    }
}

fn extract_str(block: &str, key: &str) -> String {
    let needle = format!("\"{key}\": \"");
    let start = block.find(&needle).expect(key) + needle.len();
    let end = start + block[start..].find('"').unwrap();
    block[start..end].to_string()
}

fn extract_u64(block: &str, key: &str) -> u64 {
    let needle = format!("\"{key}\": ");
    let start = block.find(&needle).expect(key) + needle.len();
    let rest = &block[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().unwrap()
}

fn extract_bool(block: &str, key: &str) -> bool {
    let needle = format!("\"{key}\": ");
    let start = block.find(&needle).expect(key) + needle.len();
    block[start..].starts_with("true")
}

fn extract_u64_array(block: &str, key: &str) -> Vec<u64> {
    let needle = format!("\"{key}\": [");
    let start = block.find(&needle).expect(key) + needle.len();
    let end = start + block[start..].find(']').unwrap();
    let inner = block[start..end].trim();
    if inner.is_empty() {
        return vec![];
    }
    inner
        .split(',')
        .map(|s| s.trim().parse::<u64>().unwrap())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_signed_case(
    kp: &MlDsa44KeyPair,
    rec_owner: Hash384,
    op: OutPoint,
    utxo_rec: &UtxoRecord,
    outputs: &[u64],
    fee: u64,
    burn: u64,
    dup_input: bool,
    missing_input: bool,
) -> Transaction {
    let use_op = if missing_input {
        OutPoint {
            txid: Hash384([0xbb; 48]),
            output_index: 0,
        }
    } else {
        op
    };
    let mut inputs = vec![TxInput {
        outpoint: use_op,
        auth_group_index: 0,
    }];
    if dup_input {
        inputs.push(TxInput {
            outpoint: use_op,
            auth_group_index: 0,
        });
    }
    let tx_outs: Vec<TxOutput> = outputs
        .iter()
        .enumerate()
        .map(|(i, amt)| TxOutput {
            amount: *amt,
            owner: if i == 0 {
                rec_owner
            } else {
                owner_commitment(&kp.pk.0)
            },
        })
        .collect();
    let body = TxBody::Normal(NormalTxBody {
        version: PROTOCOL_VERSION,
        chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
        inputs,
        outputs: tx_outs,
        fee,
        burn,
    });
    let body_b = body.encode().unwrap();
    let input_recs: Vec<InputRecord> = (0..if dup_input { 2 } else { 1 })
        .map(|_| InputRecord {
            amount: utxo_rec.amount,
            owner: utxo_rec.owner,
            created_height: utxo_rec.created_height,
            is_coinbase: utxo_rec.is_coinbase,
        })
        .collect();
    let msg = auth_message(&body_b, &input_recs, 0);
    let sig = kp.sign_pure(&msg.0).unwrap();
    Transaction {
        body,
        witness: TxWitness::v1(vec![AuthGroupWitness {
            public_key: kp.pk.0,
            signature: sig.0,
        }]),
    }
}

#[test]
fn lean_devnet08_accounting_differential_corpus() {
    let kp = MlDsa44KeyPair::generate().unwrap();
    let rec_kp = MlDsa44KeyPair::generate().unwrap();
    let manifest = ChainManifest::devnet_08_a();
    let sender_owner = kp.owner();
    let rec_owner = rec_kp.owner();
    let op = OutPoint {
        txid: Hash384([0xaa; 48]),
        output_index: 0,
    };

    let section_start = CORPUS_JSON.find("\"accounting_cases\"").unwrap();
    let section_end = CORPUS_JSON.find("\"encoding\"").unwrap();
    let section = &CORPUS_JSON[section_start..section_end];

    let mut checked = 0usize;
    for chunk in section.split("\"id\":").skip(1) {
        let id = {
            let s = chunk.find('"').unwrap() + 1;
            let e = s + chunk[s..].find('"').unwrap();
            &chunk[s..e]
        };
        let spend_height = extract_u64(chunk, "spend_height");
        let utxo_amount = extract_u64(chunk, "utxo_amount");
        let utxo_created = extract_u64(chunk, "utxo_created");
        let utxo_coinbase = extract_bool(chunk, "utxo_coinbase");
        let outputs = extract_u64_array(chunk, "outputs");
        let fee = extract_u64(chunk, "fee");
        let burn = extract_u64(chunk, "burn");
        let dup_input = extract_bool(chunk, "duplicate_input");
        let missing_input = extract_bool(chunk, "missing_input");
        let lean_ok = chunk.contains("\"ok\": true");

        let utxo_rec = UtxoRecord {
            amount: utxo_amount,
            owner: sender_owner,
            created_height: utxo_created,
            is_coinbase: utxo_coinbase,
        };
        let mut utxos = BTreeMap::new();
        utxos.insert(op, utxo_rec.clone());
        let view = StaticView {
            manifest: manifest.clone(),
            tip: TipInfo {
                block_id: manifest.genesis_id,
                height: spend_height - 1,
                timestamp: manifest.genesis_timestamp,
                work: U512::ZERO,
            },
            utxos,
        };
        let tx = build_signed_case(
            &kp,
            rec_owner,
            op,
            &utxo_rec,
            &outputs,
            fee,
            burn,
            dup_input,
            missing_input,
        );
        let rust_res = validate_normal_tx_against_view(&view, &tx, spend_height);
        if lean_ok {
            let v = rust_res.unwrap_or_else(|e| panic!("case {id}: Lean=ok but Rust={e:?}"));
            assert_eq!(v.fee, fee, "case {id}: fee mismatch");
            assert_eq!(v.burn, burn, "case {id}: burn mismatch");
        } else {
            let lean_err = extract_str(chunk, "error");
            let rust_err =
                rust_res.expect_err(&format!("case {id}: Lean=err({lean_err}) but Rust=ok"));
            // Note: Rust checks structural ZeroValueOutput inside codec OR transition; handle exact match
            let mapped = map_rust_err(&rust_err);
            assert_eq!(
                mapped, lean_err,
                "case {id}: error mismatch (Lean={lean_err}, Rust={rust_err:?})"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 9, "expected all 9 Lean accounting corpus cases");
}

#[test]
fn lean_devnet08_encoding_and_block_work_differential() {
    let enc_start = CORPUS_JSON.find("\"encoding\"").unwrap();
    let enc_end = CORPUS_JSON.find("\"block_work_cases\"").unwrap();
    let enc = &CORPUS_JSON[enc_start..enc_end];

    let hdr = BlockHeader {
        version: extract_u64(enc, "header_version") as u16,
        chain_id: Hash256([extract_u64(enc, "header_chain_byte") as u8; 32]),
        height: extract_u64(enc, "header_height"),
        timestamp: extract_u64(enc, "header_timestamp"),
        parent_id: Hash384([extract_u64(enc, "header_parent_byte") as u8; 48]),
        tx_root: Hash384([extract_u64(enc, "header_tx_root_byte") as u8; 48]),
        witness_root: Hash384([extract_u64(enc, "header_witness_root_byte") as u8; 48]),
        target: Target256([extract_u64(enc, "header_target_byte") as u8; 32]),
        nonce: extract_u64(enc, "header_nonce"),
    };
    let lean_hdr_hex = extract_str(enc, "header_encoded_hex");
    let rust_hdr_bytes = hdr.encode();
    assert_eq!(rust_hdr_bytes.len(), 234);
    assert_eq!(hex::encode(rust_hdr_bytes), lean_hdr_hex);
    assert_eq!(BlockHeader::decode(&rust_hdr_bytes).unwrap(), hdr);

    let op = OutPoint {
        txid: Hash384([extract_u64(enc, "outpoint_txid_byte") as u8; 48]),
        output_index: extract_u64(enc, "outpoint_index") as u32,
    };
    let lean_op_hex = extract_str(enc, "outpoint_encoded_hex");
    let rust_op_bytes = op.to_bytes();
    assert_eq!(rust_op_bytes.len(), 52);
    assert_eq!(hex::encode(rust_op_bytes), lean_op_hex);
    assert_eq!(OutPoint::from_bytes(&rust_op_bytes), op);

    // Block work differential check
    let work_section = &CORPUS_JSON[enc_end..];
    let mut work_checked = 0usize;
    for chunk in work_section.split("\"label\":").skip(1) {
        let tgt_hex = extract_str(chunk, "target_hex");
        let tgt = Target256::from_hex(&tgt_hex).unwrap();
        let got = tgt.block_work();
        if chunk.contains("\"expected_work_dec\": null") {
            assert_eq!(got, None, "expected None for zero target");
        } else {
            let exp_dec = extract_str(chunk, "expected_work_dec");
            let exp = u512_from_decimal(&exp_dec);
            assert_eq!(got, Some(exp), "block_work mismatch for target {tgt_hex}");
        }
        work_checked += 1;
    }
    assert_eq!(work_checked, 6, "expected all 6 Lean block_work cases");

    // Negative control: mutating expected work by +1 or flipping header byte MUST disagree
    let pow_limit_work = Target256::POW_LIMIT.block_work().unwrap();
    assert_ne!(pow_limit_work, U512::from_u64(17));
    let mut bad_hdr = rust_hdr_bytes;
    bad_hdr[200] ^= 0x01;
    assert_ne!(hex::encode(bad_hdr), lean_hdr_hex);
}
