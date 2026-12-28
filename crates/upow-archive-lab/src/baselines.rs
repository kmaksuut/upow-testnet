//! Equivalent baseline stores for fair Phase 8.9.4 comparison:
//! - B2 (`SqlitePerBlockZstd`): SQLite WAL `synchronous=FULL` with 1-byte raw-escape / Zstd-1 per-block BLOBs.
//! - B4 (`Ndjson`): Deterministic lossless NDJSON + binary height/ID offset index + manifest durability.
//! - B4-Control (`RawFramed`): Raw length-framed binary + same offset index + manifest durability.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use upow_crypto::block_id;
use upow_primitives::{Block, Hash384, MAX_BLOCK_BYTES};

use crate::error::ArchiveError;
use crate::format::{
    dir_disk_bytes, read_u32_le, sha3_384_hex, ARCHIVE_FORMAT_VERSION,
};

// ============================================================================
// Standard RFC 4648 Base64 (no external crate needed)
// ============================================================================

const B64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0usize;
    while i < input.len() {
        let b0 = u32::from(input[i]);
        let b1 = if i + 1 < input.len() { u32::from(input[i + 1]) } else { 0 };
        let b2 = if i + 2 < input.len() { u32::from(input[i + 2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHA[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHA[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < input.len() {
            out.push(B64_ALPHA[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(B64_ALPHA[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn b64_val(c: u8) -> Result<u32, ArchiveError> {
    match c {
        b'A'..=b'Z' => Ok(u32::from(c - b'A')),
        b'a'..=b'z' => Ok(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Ok(u32::from(c - b'0') + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(ArchiveError::Corruption("invalid base64 byte".into())),
    }
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>, ArchiveError> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() % 4 != 0 {
        return Err(ArchiveError::Corruption("base64 len not multiple of 4".into()));
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let mut i = 0usize;
    while i < bytes.len() {
        let p2 = bytes[i + 2] == b'=';
        let p3 = bytes[i + 3] == b'=';
        let v0 = b64_val(bytes[i])?;
        let v1 = b64_val(bytes[i + 1])?;
        let v2 = if p2 { 0 } else { b64_val(bytes[i + 2])? };
        let v3 = if p3 { 0 } else { b64_val(bytes[i + 3])? };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((n >> 16) & 0xff) as u8);
        if !p2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !p3 {
            out.push((n & 0xff) as u8);
        }
        i += 4;
    }
    Ok(out)
}

// ============================================================================
// B2: SQLite WAL + per-block Zstd-1 with 1-byte raw escape flag
// ============================================================================

const BLOB_RAW: u8 = 0x00;
const BLOB_ZSTD: u8 = 0x01;

pub fn compress_per_block_escaped(raw: &[u8], level: i32) -> Result<Vec<u8>, ArchiveError> {
    if raw.len() > MAX_BLOCK_BYTES {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_BLOCK_BYTES,
            got: raw.len(),
        });
    }
    let comp = zstd::bulk::compress(raw, level).map_err(|e| ArchiveError::Zstd(e.to_string()))?;
    if comp.len() + 4 < raw.len() {
        let mut out = Vec::with_capacity(5 + comp.len());
        out.push(BLOB_ZSTD);
        out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        out.extend_from_slice(&comp);
        Ok(out)
    } else {
        let mut out = Vec::with_capacity(1 + raw.len());
        out.push(BLOB_RAW);
        out.extend_from_slice(raw);
        Ok(out)
    }
}

pub fn decompress_per_block_escaped(blob: &[u8]) -> Result<Vec<u8>, ArchiveError> {
    if blob.is_empty() {
        return Err(ArchiveError::TruncatedFrame {
            needed: 1,
            available: 0,
        });
    }
    match blob[0] {
        BLOB_RAW => {
            if blob.len() - 1 > MAX_BLOCK_BYTES {
                return Err(ArchiveError::DecompressionLimitExceeded {
                    max: MAX_BLOCK_BYTES,
                    got: blob.len() - 1,
                });
            }
            Ok(blob[1..].to_vec())
        }
        BLOB_ZSTD => {
            let mut pos = 1usize;
            let raw_len = usize::try_from(read_u32_le(blob, &mut pos)?)
                .map_err(|_| ArchiveError::ArithmeticOverflow("blob_raw_len"))?;
            if raw_len > MAX_BLOCK_BYTES {
                return Err(ArchiveError::DecompressionLimitExceeded {
                    max: MAX_BLOCK_BYTES,
                    got: raw_len,
                });
            }
            let out = zstd::bulk::decompress(&blob[pos..], raw_len)
                .map_err(|e| ArchiveError::Zstd(e.to_string()))?;
            if out.len() != raw_len {
                return Err(ArchiveError::DecompressionLimitExceeded {
                    max: raw_len,
                    got: out.len(),
                });
            }
            Ok(out)
        }
        other => Err(ArchiveError::UnsupportedMode(other)),
    }
}

/// Write a standalone B2 SQLite WAL archive DB (raw or per-block Zstd-1) with equivalent
/// `blocks` + `active_chain` + `headers` + `meta` tables and durability PRAGMAs.
pub fn export_sqlite_block_store(
    out_dir: &Path,
    blocks: &[(u64, Hash384, Vec<u8>)],
    network_name: &str,
    chain_id_hex: &str,
    genesis_id_hex: &str,
    compress_zstd: bool,
    zstd_level: i32,
) -> Result<(u64, u64), ArchiveError> {
    fs::create_dir_all(out_dir)?;
    let db_path = out_dir.join("chain_archive.db");
    let mut conn = Connection::open(&db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA temp_store = FILE;
         PRAGMA mmap_size = 0;
         PRAGMA cache_size = -16384;
         CREATE TABLE meta (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             network_name TEXT NOT NULL,
             chain_id_hex TEXT NOT NULL,
             genesis_id_hex TEXT NOT NULL,
             block_count INTEGER NOT NULL,
             compressed INTEGER NOT NULL
         );
         CREATE TABLE active_chain (
             height INTEGER PRIMARY KEY,
             block_id BLOB NOT NULL UNIQUE
         );
         CREATE TABLE blocks (
             block_id BLOB PRIMARY KEY,
             height INTEGER NOT NULL,
             raw_block BLOB NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX idx_blocks_height ON blocks(height);",
    )?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO meta (id, network_name, chain_id_hex, genesis_id_hex, block_count, compressed)
         VALUES (1, ?1, ?2, ?3, ?4, ?5)",
        params![
            network_name,
            chain_id_hex,
            genesis_id_hex,
            blocks.len() as i64,
            i64::from(compress_zstd)
        ],
    )?;
    {
        let mut ins_a = tx.prepare_cached("INSERT INTO active_chain (height, block_id) VALUES (?1, ?2)")?;
        let mut ins_b = tx.prepare_cached("INSERT INTO blocks (block_id, height, raw_block) VALUES (?1, ?2, ?3)")?;
        for (h, bid, raw) in blocks {
            let stored = if compress_zstd {
                compress_per_block_escaped(raw, zstd_level)?
            } else {
                raw.clone()
            };
            ins_a.execute(params![*h as i64, bid.0.as_slice()])?;
            ins_b.execute(params![bid.0.as_slice(), *h as i64, stored.as_slice()])?;
        }
    }
    tx.commit()?;
    let _: (i64, i64, i64) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    drop(conn);
    Ok(dir_disk_bytes(out_dir))
}

pub fn read_sqlite_block_by_height(
    db_path: &Path,
    height: u64,
    compressed: bool,
) -> Result<Option<Vec<u8>>, ArchiveError> {
    let conn = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let row: Option<Vec<u8>> = conn
        .query_row(
            "SELECT b.raw_block FROM active_chain a JOIN blocks b USING(block_id) WHERE a.height = ?1",
            params![height as i64],
            |r| r.get(0),
        )
        .optional()?;
    match row {
        None => Ok(None),
        Some(blob) if compressed => Ok(Some(decompress_per_block_escaped(&blob)?)),
        Some(blob) => Ok(Some(blob)),
    }
}

// ============================================================================
// B4: NDJSON lossless text baseline + explicit offset index & durability
// ============================================================================

#[derive(Serialize, Deserialize)]
struct NdjsonRecord {
    v: u32,
    h: u64,
    id: String,
    raw_b64: String,
}

#[derive(Serialize, Deserialize)]
pub struct NdjsonManifest {
    pub format_version: u32,
    pub network_name: String,
    pub chain_id_hex: String,
    #[serde(default)]
    pub start_height: u64,
    pub block_count: u64,
    pub data_sha3_384_hex: String,
}

/// Export canonical blocks as deterministic NDJSON + fixed 16-byte/row binary offset index
/// (`u64 offset || u64 byte_len`) + `id_index.json` + fsynced manifest.
pub fn export_ndjson_archive(
    out_dir: &Path,
    blocks: &[(u64, Hash384, Vec<u8>)],
    network_name: &str,
    chain_id_hex: &str,
) -> Result<(u64, u64), ArchiveError> {
    fs::create_dir_all(out_dir)?;
    let data_path = out_dir.join("blocks.ndjson");
    let idx_path = out_dir.join("offsets.bin");
    let mut data_file = File::create(&data_path)?;
    let mut idx_file = File::create(&idx_path)?;
    let mut id_map = Vec::with_capacity(blocks.len());
    let mut offset = 0u64;
    let mut all_hash_in = Vec::new();
    for (h, bid, raw) in blocks {
        let rec = NdjsonRecord {
            v: ARCHIVE_FORMAT_VERSION,
            h: *h,
            id: bid.to_hex(),
            raw_b64: base64_encode(raw),
        };
        let mut line = serde_json::to_vec(&rec)?;
        line.push(b'\n');
        data_file.write_all(&line)?;
        let line_len = line.len() as u64;
        idx_file.write_all(&offset.to_le_bytes())?;
        idx_file.write_all(&line_len.to_le_bytes())?;
        id_map.push((bid.to_hex(), *h));
        offset = offset.saturating_add(line_len);
        all_hash_in.extend_from_slice(&line);
    }
    data_file.sync_all()?;
    idx_file.sync_all()?;
    let id_bytes = serde_json::to_vec(&id_map)?;
    let id_path = out_dir.join("id_index.json");
    let mut id_file = File::create(&id_path)?;
    id_file.write_all(&id_bytes)?;
    id_file.sync_all()?;

    let mf = NdjsonManifest {
        format_version: ARCHIVE_FORMAT_VERSION,
        network_name: network_name.to_string(),
        chain_id_hex: chain_id_hex.to_string(),
        start_height: blocks.first().map(|b| b.0).unwrap_or(0),
        block_count: blocks.len() as u64,
        data_sha3_384_hex: sha3_384_hex(&all_hash_in),
    };
    let tmp_mf = out_dir.join("manifest.json.tmp");
    let mut mf_file = File::create(&tmp_mf)?;
    mf_file.write_all(&serde_json::to_vec_pretty(&mf)?)?;
    mf_file.sync_all()?;
    fs::rename(&tmp_mf, out_dir.join("manifest.json"))?;
    Ok(dir_disk_bytes(out_dir))
}

pub fn read_ndjson_by_ordinal(out_dir: &Path, ord: u64) -> Result<Vec<u8>, ArchiveError> {
    let mut idx = File::open(out_dir.join("offsets.bin"))?;
    idx.seek(SeekFrom::Start(ord.saturating_mul(16)))?;
    let mut ent = [0u8; 16];
    idx.read_exact(&mut ent)?;
    let off = u64::from_le_bytes(ent[0..8].try_into().unwrap());
    let len = u64::from_le_bytes(ent[8..16].try_into().unwrap());
    if len > (MAX_BLOCK_BYTES as u64).saturating_mul(2) {
        return Err(ArchiveError::DecompressionLimitExceeded {
            max: MAX_BLOCK_BYTES * 2,
            got: len as usize,
        });
    }
    let mut data = File::open(out_dir.join("blocks.ndjson"))?;
    data.seek(SeekFrom::Start(off))?;
    let mut buf = vec![0u8; len as usize];
    data.read_exact(&mut buf)?;
    let rec: NdjsonRecord = serde_json::from_slice(&buf)?;
    let raw = base64_decode(&rec.raw_b64)?;
    let blk = Block::decode(&raw)?;
    let bid = block_id(&blk.header.encode()).to_hex();
    if bid != rec.id || blk.header.height != rec.h {
        return Err(ArchiveError::Corruption("NDJSON record mismatch".into()));
    }
    Ok(raw)
}

pub fn read_ndjson_by_height(out_dir: &Path, height: u64) -> Result<Vec<u8>, ArchiveError> {
    let mf_bytes = fs::read(out_dir.join("manifest.json"))?;
    let mf: NdjsonManifest = serde_json::from_slice(&mf_bytes)?;
    let ord = height
        .checked_sub(mf.start_height)
        .ok_or_else(|| ArchiveError::NotFound(format!("height {height} below start_height {}", mf.start_height)))?;
    read_ndjson_by_ordinal(out_dir, ord)
}
