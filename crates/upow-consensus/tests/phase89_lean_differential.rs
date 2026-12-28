//! Phase 8.9C: Extended Rust differential verification against the regenerated Lean 4
//! `UPOW.Devnet08` corpus (`vectors/phase-8-9/lean-differential-corpus.json`).
//!
//! Covers:
//! - `OutPoint` wire encoding (`to_bytes` / `from_bytes`, 48B txid || 4B LE)
//! - `OutPoint` SQLite key encoding (`to_db_key` / `from_db_key`, 48B txid || 4B BE)
//! - Byte-wise lexicographic DB-key ordering matching numeric `output_index` order
//! - `BlockHeader` encoding & `Target256::block_work`
//! - Pure in-memory `validate_normal_tx_against_view` accounting cases
//!
//! Note: This is `TESTED_AGAINST_RUST`, NOT `RUST_RELATION_PROVEN` (no Rust-to-Lean extractor).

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
    include_str!("../../../vectors/phase-8-9/lean-differential-corpus.json");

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

#[test]
fn lean_phase89_outpoint_db_key_lex_and_header_work_differential() {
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

    // OutPoint wire (LE) and SQLite key (BE) + lexicographic ordering
    let txid_b = extract_u64(enc, "outpoint_txid_byte") as u8;
    let op_a = OutPoint {
        txid: Hash384([txid_b; 48]),
        output_index: extract_u64(enc, "outpoint_index") as u32,
    };
    let op_b = OutPoint {
        txid: Hash384([txid_b; 48]),
        output_index: extract_u64(enc, "outpoint_db_key_b_index") as u32,
    };

    assert_eq!(hex::encode(op_a.to_bytes()), extract_str(enc, "outpoint_encoded_hex"));
    assert_eq!(OutPoint::from_bytes(&op_a.to_bytes()), op_a);

    let key_a = op_a.to_db_key();
    let key_b = op_b.to_db_key();
    assert_eq!(hex::encode(key_a), extract_str(enc, "outpoint_db_key_hex"));
    assert_eq!(hex::encode(key_b), extract_str(enc, "outpoint_db_key_b_hex"));
    assert_eq!(OutPoint::from_db_key(&key_a), op_a);
    assert_eq!(OutPoint::from_db_key(&key_b), op_b);
    assert_eq!(key_a < key_b, extract_bool(enc, "outpoint_db_key_lex_ordered"));
    // Negative check: LE wire encoding does NOT preserve order for 7 vs 258 (0x07 > 0x02 at byte 48)!
    assert!(op_a.to_bytes() > op_b.to_bytes());

    let work_section = &CORPUS_JSON[enc_end..];
    let mut work_checked = 0usize;
    for chunk in work_section.split("\"label\":").skip(1) {
        let tgt = Target256::from_hex(&extract_str(chunk, "target_hex")).unwrap();
        let got = tgt.block_work();
        if chunk.contains("\"expected_work_dec\": null") {
            assert_eq!(got, None);
        } else {
            assert_eq!(got, Some(u512_from_decimal(&extract_str(chunk, "expected_work_dec"))));
        }
        work_checked += 1;
    }
    assert_eq!(work_checked, 6);
}

#[test]
fn lean_phase89_accounting_corpus() {
    let kp = MlDsa44KeyPair::generate().unwrap();
    let rec_kp = MlDsa44KeyPair::generate().unwrap();
    let manifest = ChainManifest::devnet_08_a();
    let op = OutPoint {
        txid: Hash384([0xaa; 48]),
        output_index: 0,
    };

    let section_start = CORPUS_JSON.find("\"accounting_cases\"").unwrap();
    let section_end = CORPUS_JSON.find("\"encoding\"").unwrap();
    let section = &CORPUS_JSON[section_start..section_end];

    let mut checked = 0usize;
    for chunk in section.split("\"id\":").skip(1) {
        let spend_height = extract_u64(chunk, "spend_height");
        let utxo_rec = UtxoRecord {
            amount: extract_u64(chunk, "utxo_amount"),
            owner: kp.owner(),
            created_height: extract_u64(chunk, "utxo_created"),
            is_coinbase: extract_bool(chunk, "utxo_coinbase"),
        };
        let outputs = extract_u64_array(chunk, "outputs");
        let fee = extract_u64(chunk, "fee");
        let burn = extract_u64(chunk, "burn");
        let dup_input = extract_bool(chunk, "duplicate_input");
        let missing_input = extract_bool(chunk, "missing_input");
        let lean_ok = chunk.contains("\"ok\": true");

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
                    rec_kp.owner()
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
        let sig = kp.sign_pure(&auth_message(&body_b, &input_recs, 0).0).unwrap();
        let tx = Transaction {
            body,
            witness: TxWitness::v1(vec![AuthGroupWitness {
                public_key: kp.pk.0,
                signature: sig.0,
            }]),
        };
        let rust_res = validate_normal_tx_against_view(&view, &tx, spend_height);
        if lean_ok {
            let v = rust_res.unwrap();
            assert_eq!(v.fee, fee);
            assert_eq!(v.burn, burn);
        } else {
            assert_eq!(map_rust_err(&rust_res.unwrap_err()), extract_str(chunk, "error"));
        }
        checked += 1;
    }
    assert_eq!(checked, 9);
}
