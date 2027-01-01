//! Isolated, versioned SQLite balance history store (Section 4.8).
//!
//! Layout:
//!   `<data_dir>/profiles/<profile_id>/<chain_id>/<wallet_id>/<canonical_address_id>/history.sqlite`
//!
//! Guarantees:
//! - Strict path-segment validation (rejects `..`, `/`, `\`, `:`, NUL, empty).
//! - Exact atomic integer arithmetic stored as decimal strings (no f64 drift).
//! - Change-only self outputs are excluded from inflow/outflow totals.
//! - Internal transfers between owned addresses are classified separately and preserve principal.
//! - Reorg rollback removes events strictly above a reorg pivot height cleanly.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use upow_crypto::sha3_384;

pub const HISTORY_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BalanceHistoryEvent {
    pub txid: String,
    pub block_height: u64,
    pub block_id: Option<String>,
    pub timestamp_unix: u64,
    pub kind: String, // "reward" | "incoming" | "outgoing" | "internal" | "burn"
    pub received_atomic: String,
    pub sent_atomic: String,
    pub mining_reward_atomic: String,
    pub fee_atomic: String,
    pub burn_atomic: String,
    pub delta_atomic: String, // signed i128 decimal string
    pub is_internal_transfer: bool,
    pub is_change_only: bool,
    pub confirmed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BalanceSeriesPoint {
    pub timestamp_unix: u64,
    pub height: u64,
    pub balance_atomic: String,
    pub delta_atomic: String,
    #[serde(default)]
    pub inflow_atomic: String,
    #[serde(default)]
    pub outflow_atomic: String,
    #[serde(default)]
    pub reward_atomic: String,
    #[serde(default)]
    pub fee_atomic: String,
    #[serde(default)]
    pub burn_atomic: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tx_count: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BalanceHistoryDto {
    pub isolation_key: String,
    pub range: String,
    pub schema_version: u32,
    pub available_atomic: String,
    pub confirmed_atomic: String,
    pub pending_atomic: String,
    pub immature_atomic: String,
    pub reserved_atomic: String,
    pub total_in_atomic: String,
    pub total_out_atomic: String,
    pub mining_rewards_atomic: String,
    pub fees_paid_atomic: String,
    pub burned_atomic: String,
    pub net_change_atomic: String,
    pub points: Vec<BalanceSeriesPoint>,
    pub events: Vec<BalanceHistoryEvent>,
    pub last_synced_height: u64,
    #[serde(default)]
    pub total_events: u64,
    #[serde(default)]
    pub page_offset: u64,
    #[serde(default)]
    pub page_limit: u64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub oldest_cached_height: u64,
    #[serde(default)]
    pub backfill_incomplete: bool,
}

pub fn validate_safe_segment(seg: &str, label: &str) -> Result<String, String> {
    let trimmed = seg.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(format!("invalid {label} segment length"));
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err(format!("forbidden path character in {label}"));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!("invalid character in {label}"));
    }
    Ok(trimmed.to_string())
}

pub fn canonical_address_id(address: &str) -> String {
    let norm = address.trim().to_ascii_lowercase();
    let digest = sha3_384(norm.as_bytes()).to_hex();
    format!("addr_{}", &digest[..24])
}

pub fn history_db_path(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
) -> Result<(PathBuf, String), String> {
    let p = validate_safe_segment(profile_id, "profile_id")?;
    let c = validate_safe_segment(chain_id, "chain_id")?;
    let w = validate_safe_segment(wallet_id, "wallet_id")?;
    let a = canonical_address_id(canonical_address);
    let isolation_key = format!("{p}/{c}/{w}/{a}");
    let path = data_dir
        .join("profiles")
        .join(&p)
        .join(&c)
        .join(&w)
        .join(&a)
        .join("history.sqlite");
    Ok((path, isolation_key))
}

fn open_history_db(path: &Path, isolation_key: &str) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create history dir: {e}"))?;
    }
    let conn = Connection::open(path).map_err(|e| format!("open history sqlite: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS balance_events (
             txid TEXT PRIMARY KEY,
             block_height INTEGER NOT NULL,
             block_id TEXT,
             timestamp_unix INTEGER NOT NULL,
             kind TEXT NOT NULL,
             received_atomic TEXT NOT NULL,
             sent_atomic TEXT NOT NULL,
             mining_reward_atomic TEXT NOT NULL,
             fee_atomic TEXT NOT NULL,
             burn_atomic TEXT NOT NULL,
             delta_atomic TEXT NOT NULL,
             is_internal_transfer INTEGER NOT NULL DEFAULT 0,
             is_change_only INTEGER NOT NULL DEFAULT 0,
             confirmed INTEGER NOT NULL DEFAULT 1
         );
         CREATE INDEX IF NOT EXISTS idx_balance_events_height
             ON balance_events (block_height, timestamp_unix);
         CREATE TABLE IF NOT EXISTS balance_snapshots (
             height INTEGER PRIMARY KEY,
             timestamp_unix INTEGER NOT NULL,
             balance_atomic TEXT NOT NULL
         );",
    )
    .map_err(|e| format!("init history schema: {e}"))?;
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
        params![HISTORY_SCHEMA_VERSION.to_string()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('isolation_key', ?1)",
        params![isolation_key],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

pub fn load_cached_confirmed_index(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
) -> Result<(std::collections::HashSet<String>, std::collections::HashMap<u64, u64>), String> {
    let (path, isolation_key) =
        history_db_path(data_dir, profile_id, chain_id, wallet_id, canonical_address)?;
    let conn = open_history_db(&path, &isolation_key)?;
    let mut stmt = conn
        .prepare("SELECT txid, block_height, timestamp_unix FROM balance_events WHERE confirmed = 1")
        .map_err(|e| e.to_string())?;
    let mut txids = std::collections::HashSet::new();
    let mut ts_by_height = std::collections::HashMap::new();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, i64>(2)?.max(0) as u64,
            ))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (txid, h, ts) = row.map_err(|e| e.to_string())?;
        if !txid.is_empty() {
            txids.insert(txid);
        }
        if h > 0 && ts > 0 {
            ts_by_height.entry(h).or_insert(ts);
        }
    }
    Ok((txids, ts_by_height))
}

pub fn record_balance_events(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
    events: &[BalanceHistoryEvent],
) -> Result<(), String> {
    let (path, isolation_key) =
        history_db_path(data_dir, profile_id, chain_id, wallet_id, canonical_address)?;
    let mut conn = open_history_db(&path, &isolation_key)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    for ev in events {
        tx.execute(
            "INSERT OR REPLACE INTO balance_events (
                txid, block_height, block_id, timestamp_unix, kind,
                received_atomic, sent_atomic, mining_reward_atomic,
                fee_atomic, burn_atomic, delta_atomic,
                is_internal_transfer, is_change_only, confirmed
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                ev.txid,
                ev.block_height as i64,
                ev.block_id,
                ev.timestamp_unix as i64,
                ev.kind,
                ev.received_atomic,
                ev.sent_atomic,
                ev.mining_reward_atomic,
                ev.fee_atomic,
                ev.burn_atomic,
                ev.delta_atomic,
                if ev.is_internal_transfer { 1i64 } else { 0i64 },
                if ev.is_change_only { 1i64 } else { 0i64 },
                if ev.confirmed { 1i64 } else { 0i64 },
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn rollback_above_height(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
    keep_height: u64,
) -> Result<usize, String> {
    let (path, isolation_key) =
        history_db_path(data_dir, profile_id, chain_id, wallet_id, canonical_address)?;
    let conn = open_history_db(&path, &isolation_key)?;
    let deleted = conn
        .execute(
            "DELETE FROM balance_events WHERE block_height > ?1",
            params![keep_height as i64],
        )
        .map_err(|e| e.to_string())?;
    let _ = conn.execute(
        "DELETE FROM balance_snapshots WHERE height > ?1",
        params![keep_height as i64],
    );
    Ok(deleted)
}

fn range_cutoff_unix(range: &str, anchor_unix: u64) -> Option<u64> {
    let span = match range {
        "1D" => 86_400u64,
        "7D" => 7 * 86_400,
        "1M" => 30 * 86_400,
        "3M" => 90 * 86_400,
        "1Y" => 365 * 86_400,
        _ => return None,
    };
    Some(anchor_unix.saturating_sub(span))
}

#[allow(clippy::too_many_arguments)]
pub fn query_balance_history(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
    range: &str,
    confirmed_atomic: &str,
    available_atomic: &str,
    pending_atomic: &str,
    immature_atomic: &str,
    reserved_atomic: &str,
    anchor_unix: u64,
) -> Result<BalanceHistoryDto, String> {
    let (path, isolation_key) =
        history_db_path(data_dir, profile_id, chain_id, wallet_id, canonical_address)?;
    let conn = open_history_db(&path, &isolation_key)?;

    let mut stmt = conn
        .prepare(
            "SELECT txid, block_height, block_id, timestamp_unix, kind,
                    received_atomic, sent_atomic, mining_reward_atomic,
                    fee_atomic, burn_atomic, delta_atomic,
                    is_internal_transfer, is_change_only, confirmed
             FROM balance_events
             ORDER BY block_height ASC, timestamp_unix ASC, txid ASC",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |r| {
            Ok(BalanceHistoryEvent {
                txid: r.get(0)?,
                block_height: r.get::<_, i64>(1)?.max(0) as u64,
                block_id: r.get(2)?,
                timestamp_unix: r.get::<_, i64>(3)?.max(0) as u64,
                kind: r.get(4)?,
                received_atomic: r.get(5)?,
                sent_atomic: r.get(6)?,
                mining_reward_atomic: r.get(7)?,
                fee_atomic: r.get(8)?,
                burn_atomic: r.get(9)?,
                delta_atomic: r.get(10)?,
                is_internal_transfer: r.get::<_, i64>(11)? != 0,
                is_change_only: r.get::<_, i64>(12)? != 0,
                confirmed: r.get::<_, i64>(13)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut all_events = Vec::new();
    for item in rows {
        all_events.push(item.map_err(|e| e.to_string())?);
    }

    let cutoff = range_cutoff_unix(range, anchor_unix);
    let mut total_in: i128 = 0;
    let mut total_out: i128 = 0;
    let mut mining_rewards: i128 = 0;
    let mut fees_paid: i128 = 0;
    let mut burned: i128 = 0;
    let mut running_balance: i128 = 0;
    let mut pre_window_balance: i128 = 0;
    let mut pre_window_last_height: u64 = 0;
    let mut had_pre_window = false;
    let mut last_height: u64 = 0;
    let mut points: Vec<BalanceSeriesPoint> = Vec::new();
    let mut filtered_events = Vec::new();

    for ev in all_events {
        if ev.block_height > last_height {
            last_height = ev.block_height;
        }
        let in_window = cutoff.map(|c| ev.timestamp_unix >= c).unwrap_or(true);
        let rec = ev.received_atomic.parse::<i128>().unwrap_or(0);
        let snt = ev.sent_atomic.parse::<i128>().unwrap_or(0);
        let rew = ev.mining_reward_atomic.parse::<i128>().unwrap_or(0);
        let fee = ev.fee_atomic.parse::<i128>().unwrap_or(0);
        let brn = ev.burn_atomic.parse::<i128>().unwrap_or(0);

        if ev.confirmed && !ev.is_change_only {
            let is_internal = ev.is_internal_transfer || ev.kind == "internal";
            let eff_delta = if is_internal {
                -(fee + brn)
            } else {
                (rec + rew) - (snt + fee + brn)
            };
            running_balance += eff_delta;

            if in_window {
                let (pt_in, pt_out, pt_rew) = if is_internal {
                    fees_paid += fee;
                    burned += brn;
                    total_out += fee + brn;
                    (0i128, fee + brn, 0i128)
                } else {
                    total_in += rec + rew;
                    mining_rewards += rew;
                    fees_paid += fee;
                    burned += brn;
                    total_out += snt + fee + brn;
                    (rec, snt, rew)
                };
                if let Some(last) = points.last_mut().filter(|p| p.height == ev.block_height) {
                    last.timestamp_unix = last.timestamp_unix.max(ev.timestamp_unix);
                    last.balance_atomic = running_balance.max(0).to_string();
                    let d_prev = last.delta_atomic.parse::<i128>().unwrap_or(0);
                    last.delta_atomic = (d_prev + eff_delta).to_string();
                    let i_prev = last.inflow_atomic.parse::<i128>().unwrap_or(0);
                    last.inflow_atomic = (i_prev + pt_in).to_string();
                    let o_prev = last.outflow_atomic.parse::<i128>().unwrap_or(0);
                    last.outflow_atomic = (o_prev + pt_out).to_string();
                    let r_prev = last.reward_atomic.parse::<i128>().unwrap_or(0);
                    last.reward_atomic = (r_prev + pt_rew).to_string();
                    let f_prev = last.fee_atomic.parse::<i128>().unwrap_or(0);
                    last.fee_atomic = (f_prev + fee).to_string();
                    let b_prev = last.burn_atomic.parse::<i128>().unwrap_or(0);
                    last.burn_atomic = (b_prev + brn).to_string();
                    last.tx_count = last.tx_count.saturating_add(1);
                    if last.kind != ev.kind {
                        last.kind = "mixed".to_string();
                    }
                } else {
                    points.push(BalanceSeriesPoint {
                        timestamp_unix: ev.timestamp_unix,
                        height: ev.block_height,
                        balance_atomic: running_balance.max(0).to_string(),
                        delta_atomic: eff_delta.to_string(),
                        inflow_atomic: pt_in.to_string(),
                        outflow_atomic: pt_out.to_string(),
                        reward_atomic: pt_rew.to_string(),
                        fee_atomic: fee.to_string(),
                        burn_atomic: brn.to_string(),
                        kind: ev.kind.clone(),
                        tx_count: 1,
                    });
                }
            } else {
                pre_window_balance = running_balance;
                pre_window_last_height = ev.block_height;
                had_pre_window = true;
            }
        }
        if in_window {
            filtered_events.push(ev);
        }
    }

    if let Some(c) = cutoff {
        if had_pre_window && pre_window_balance > 0 {
            points.insert(
                0,
                BalanceSeriesPoint {
                    timestamp_unix: c,
                    height: pre_window_last_height,
                    balance_atomic: pre_window_balance.max(0).to_string(),
                    delta_atomic: "0".to_string(),
                    inflow_atomic: "0".to_string(),
                    outflow_atomic: "0".to_string(),
                    reward_atomic: "0".to_string(),
                    fee_atomic: "0".to_string(),
                    burn_atomic: "0".to_string(),
                    kind: "carry_forward".to_string(),
                    tx_count: 0,
                },
            );
        }
    }

    filtered_events.reverse();
    let net_change = total_in - total_out;
    let total_events = filtered_events.len() as u64;
    let oldest_cached_height = filtered_events
        .iter()
        .filter(|e| e.confirmed && e.block_height > 0)
        .map(|e| e.block_height)
        .min()
        .unwrap_or(0);

    Ok(BalanceHistoryDto {
        isolation_key,
        range: range.to_string(),
        schema_version: HISTORY_SCHEMA_VERSION,
        available_atomic: available_atomic.to_string(),
        confirmed_atomic: confirmed_atomic.to_string(),
        pending_atomic: pending_atomic.to_string(),
        immature_atomic: immature_atomic.to_string(),
        reserved_atomic: reserved_atomic.to_string(),
        total_in_atomic: total_in.to_string(),
        total_out_atomic: total_out.to_string(),
        mining_rewards_atomic: mining_rewards.to_string(),
        fees_paid_atomic: fees_paid.to_string(),
        burned_atomic: burned.to_string(),
        net_change_atomic: net_change.to_string(),
        points,
        events: filtered_events,
        last_synced_height: last_height,
        total_events,
        page_offset: 0,
        page_limit: total_events,
        has_more: false,
        oldest_cached_height,
        backfill_incomplete: false,
    })
}

/// R13: Indexed SQLite read returning a bounded page of filtered events with deterministic
/// ordering (`block_height DESC, timestamp_unix DESC, txid DESC`), independent of chart aggregates.
pub fn query_balance_history_page(
    data_dir: &Path,
    profile_id: &str,
    chain_id: &str,
    wallet_id: &str,
    canonical_address: &str,
    range: &str,
    filter: &str,
    offset: u64,
    limit: u64,
    anchor_unix: u64,
) -> Result<(Vec<BalanceHistoryEvent>, u64, bool, u64), String> {
    let (path, isolation_key) =
        history_db_path(data_dir, profile_id, chain_id, wallet_id, canonical_address)?;
    let conn = open_history_db(&path, &isolation_key)?;
    let eff_limit = limit.clamp(1, 100);
    let cutoff = range_cutoff_unix(range, anchor_unix).unwrap_or(0) as i64;
    let filter_clause = match filter.trim().to_ascii_lowercase().as_str() {
        "received" | "incoming" => "AND kind = 'incoming'",
        "sent" | "outgoing" => "AND kind = 'outgoing'",
        "reward" | "mining" => "AND kind = 'reward'",
        "burn" | "burns" => "AND kind = 'burn'",
        "internal" => "AND (is_internal_transfer = 1 OR kind = 'internal')",
        "pending" => "AND confirmed = 0",
        _ => "",
    };
    let count_sql = format!(
        "SELECT COUNT(*) FROM balance_events WHERE timestamp_unix >= ?1 {filter_clause}"
    );
    let total: u64 = conn
        .query_row(&count_sql, params![cutoff], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())?
        .max(0) as u64;
    let oldest_h: u64 = conn
        .query_row(
            "SELECT COALESCE(MIN(block_height), 0) FROM balance_events WHERE confirmed = 1 AND block_height > 0",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64;

    let page_sql = format!(
        "SELECT txid, block_height, block_id, timestamp_unix, kind,
                received_atomic, sent_atomic, mining_reward_atomic,
                fee_atomic, burn_atomic, delta_atomic,
                is_internal_transfer, is_change_only, confirmed
         FROM balance_events
         WHERE timestamp_unix >= ?1 {filter_clause}
         ORDER BY block_height DESC, timestamp_unix DESC, txid DESC
         LIMIT ?2 OFFSET ?3"
    );
    let mut stmt = conn.prepare(&page_sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![cutoff, eff_limit as i64, offset as i64], |r| {
            Ok(BalanceHistoryEvent {
                txid: r.get(0)?,
                block_height: r.get::<_, i64>(1)?.max(0) as u64,
                block_id: r.get(2)?,
                timestamp_unix: r.get::<_, i64>(3)?.max(0) as u64,
                kind: r.get(4)?,
                received_atomic: r.get(5)?,
                sent_atomic: r.get(6)?,
                mining_reward_atomic: r.get(7)?,
                fee_atomic: r.get(8)?,
                burn_atomic: r.get(9)?,
                delta_atomic: r.get(10)?,
                is_internal_transfer: r.get::<_, i64>(11)? != 0,
                is_change_only: r.get::<_, i64>(12)? != 0,
                confirmed: r.get::<_, i64>(13)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| e.to_string())?);
    }
    let has_more = offset.saturating_add(out.len() as u64) < total;
    Ok((out, total, has_more, oldest_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COIN: i128 = 100_000_000;

    #[test]
    fn rejects_path_traversal_segments() {
        assert!(validate_safe_segment("../evil", "profile_id").is_err());
        assert!(validate_safe_segment("a/b", "chain_id").is_err());
        assert!(validate_safe_segment("a\\b", "wallet_id").is_err());
        assert!(validate_safe_segment("c:foo", "wallet_id").is_err());
        assert!(validate_safe_segment("valid_profile-1", "profile_id").is_ok());
    }

    #[test]
    fn reconciles_section_4_8_fixture_and_isolates_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let chain = "upow-testnet-2";
        let events_a = vec![
            BalanceHistoryEvent {
                txid: "tx_in".into(),
                block_height: 10,
                block_id: None,
                timestamp_unix: 1000,
                kind: "incoming".into(),
                received_atomic: (100 * COIN).to_string(),
                sent_atomic: "0".into(),
                mining_reward_atomic: "0".into(),
                fee_atomic: "0".into(),
                burn_atomic: "0".into(),
                delta_atomic: (100 * COIN).to_string(),
                is_internal_transfer: false,
                is_change_only: false,
                confirmed: true,
            },
            BalanceHistoryEvent {
                txid: "tx_rew".into(),
                block_height: 11,
                block_id: None,
                timestamp_unix: 1120,
                kind: "reward".into(),
                received_atomic: "0".into(),
                sent_atomic: "0".into(),
                mining_reward_atomic: (25 * COIN).to_string(),
                fee_atomic: "0".into(),
                burn_atomic: "0".into(),
                delta_atomic: (25 * COIN).to_string(),
                is_internal_transfer: false,
                is_change_only: false,
                confirmed: true,
            },
            BalanceHistoryEvent {
                txid: "tx_out".into(),
                block_height: 12,
                block_id: None,
                timestamp_unix: 1240,
                kind: "outgoing".into(),
                received_atomic: "0".into(),
                sent_atomic: (10 * COIN).to_string(),
                mining_reward_atomic: "0".into(),
                fee_atomic: (COIN / 100).to_string(),
                burn_atomic: "0".into(),
                delta_atomic: (-(10 * COIN + COIN / 100)).to_string(),
                is_internal_transfer: false,
                is_change_only: false,
                confirmed: true,
            },
            BalanceHistoryEvent {
                txid: "tx_change".into(),
                block_height: 13,
                block_id: None,
                timestamp_unix: 1360,
                kind: "outgoing".into(),
                received_atomic: (5 * COIN).to_string(),
                sent_atomic: (5 * COIN).to_string(),
                mining_reward_atomic: "0".into(),
                fee_atomic: "0".into(),
                burn_atomic: "0".into(),
                delta_atomic: "0".into(),
                is_internal_transfer: false,
                is_change_only: true,
                confirmed: true,
            },
        ];

        record_balance_events(dir.path(), "profile-a", chain, "w1", "ut21syntheticaddrA", &events_a).unwrap();

        let summary_a = query_balance_history(
            dir.path(),
            "profile-a",
            chain,
            "w1",
            "ut21syntheticaddrA",
            "all",
            "11499000000",
            "11499000000",
            "0",
            "0",
            "0",
            2000,
        )
        .unwrap();
        assert_eq!(summary_a.total_in_atomic, (125 * COIN).to_string());
        assert_eq!(summary_a.total_out_atomic, (10 * COIN + COIN / 100).to_string());
        assert_eq!(summary_a.net_change_atomic, (114 * COIN + 99 * (COIN / 100)).to_string());
        assert_eq!(summary_a.points.len(), 3); // change-only excluded
        assert_eq!(summary_a.points[0].inflow_atomic, (100 * COIN).to_string());
        assert_eq!(summary_a.points[1].reward_atomic, (25 * COIN).to_string());
        assert_eq!(summary_a.points[2].outflow_atomic, (10 * COIN).to_string());
        assert_eq!(summary_a.points[2].fee_atomic, (COIN / 100).to_string());
        assert_eq!(summary_a.points[2].tx_count, 1);

        // Strictly isolated wallet/profile/chain/address must see zero leaked events
        let summary_b = query_balance_history(
            dir.path(),
            "profile-b",
            chain,
            "w1",
            "ut21syntheticaddrA",
            "all",
            "0",
            "0",
            "0",
            "0",
            "0",
            2000,
        )
        .unwrap();
        assert_eq!(summary_b.events.len(), 0);
        assert_eq!(summary_b.net_change_atomic, "0");

        // Reorg rollback removes events above pivot height
        let deleted = rollback_above_height(dir.path(), "profile-a", chain, "w1", "ut21syntheticaddrA", 11).unwrap();
        assert_eq!(deleted, 2);
        let after = query_balance_history(
            dir.path(),
            "profile-a",
            chain,
            "w1",
            "ut21syntheticaddrA",
            "all",
            "0",
            "0",
            "0",
            "0",
            "0",
            2000,
        )
        .unwrap();
        assert_eq!(after.net_change_atomic, (125 * COIN).to_string());
    }

    #[test]
    fn carries_forward_pre_window_balance_for_400k_wallet() {
        let dir = tempfile::tempdir().unwrap();
        let chain = "upow-testnet-2";
        let events: Vec<BalanceHistoryEvent> = (1u64..=400)
            .map(|h| BalanceHistoryEvent {
                txid: format!("tx_{h:04}"),
                block_height: h,
                block_id: None,
                timestamp_unix: 1_000_000 + h * 120,
                kind: "reward".into(),
                received_atomic: "0".into(),
                sent_atomic: "0".into(),
                mining_reward_atomic: (1_000 * COIN).to_string(),
                fee_atomic: "0".into(),
                burn_atomic: "0".into(),
                delta_atomic: (1_000 * COIN).to_string(),
                is_internal_transfer: false,
                is_change_only: false,
                confirmed: true,
            })
            .collect();
        record_balance_events(dir.path(), "default", chain, "w1", "ut21richaddr", &events).unwrap();

        // Query a 1D window well after all 400 blocks were mined: must still carry forward 400,000 UPOW!
        let anchor = 1_000_000 + 400 * 120 + 10 * 86_400;
        let res = query_balance_history(
            dir.path(),
            "default",
            chain,
            "w1",
            "ut21richaddr",
            "1D",
            &(400_000 * COIN).to_string(),
            &(400_000 * COIN).to_string(),
            "0",
            "0",
            "0",
            anchor,
        )
        .unwrap();
        assert_eq!(res.points.len(), 1);
        assert_eq!(res.points[0].balance_atomic, (400_000 * COIN).to_string());
        assert_eq!(res.last_synced_height, 400);

        let (txids, ts_map) = load_cached_confirmed_index(
            dir.path(),
            "default",
            chain,
            "w1",
            "ut21richaddr",
        )
        .unwrap();
        assert_eq!(txids.len(), 400);
        assert!(txids.contains("tx_0001"));
        assert!(txids.contains("tx_0400"));
        assert_eq!(ts_map.get(&400), Some(&(1_000_000 + 400 * 120)));
    }
}
