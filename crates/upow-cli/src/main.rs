#![forbid(unsafe_code)]

//! Offline core CLI for `UPOW-TESTNET-2`.
//!
//! Safety guarantees:
//! - NO `--skip-pow` or `--trusted-skip` flags allowed.
//! - NO `remove_dir_all` on user-provided `--data-dir` (A-01).
//! - Capped file reads via `read_file_capped` (A-08).
//! - Consistent online `backup-v2` with explicit `RestoreTrustPolicy` (A-02, A-03).
//! - Legacy `UPOWSNAP` v1 is diagnostic/inspection only (no synthetic header restore!).


mod net_cli;
#[path = "../../upow-solo/src/remote.rs"]
mod remote;
mod discovery;


use std::path::{Path, PathBuf};
use std::process::ExitCode;

use upow_consensus::ledger::build_block_template_from_view;
use upow_consensus::{ChainManifest, ChainReadView};
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{Block, Hash384, OutPoint, MAX_BLOCK_BYTES};
use upow_storage::{
    inspect_diagnostic_dump_v1, read_file_capped, restore_local_backup_v2, RestoreTrustPolicy,
    SnapshotImportLimits, SqliteChainStore, StorageProfile,
};

fn db_file(data_dir: &Path) -> PathBuf {
    data_dir.join("chain.db")
}

fn parse_profile(s: &str) -> Result<StorageProfile, String> {
    match s {
        "low1g" | "low-mem-1gib" => Ok(StorageProfile::LowMem1GiB),
        "bal2g" | "balanced-2gib" => Ok(StorageProfile::Balanced2GiB),
        "desktop" => Ok(StorageProfile::Desktop),
        other => Err(format!(
            "unknown profile '{other}' (expected low1g|bal2g|desktop)"
        )),
    }
}

fn get_flag(args: &[String], name: &str) -> Option<String> {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == name {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn require_flag(args: &[String], name: &str) -> Result<String, String> {
    get_flag(args, name).ok_or_else(|| format!("missing required flag {name}"))
}

fn print_usage() {
    println!("upow-cli ({})", upow_primitives::NETWORK_NAME);
    if upow_primitives::PUBLIC_TESTNET {
        println!(
            "Testnet only. Use separate data and {}1 addresses. Pool commands require --closed-pilot. Benchmarks are disabled.",
            upow_wallet::AddressNetwork::active().hrp_str()
        );
    }
    println!(
        "Subcommands:\n\
         \x20 network             print compiled network identity and fee unit\n\
         \x20 payments demo <1..600000 uni> | issuance <height> | inspect <policy> (offline only)\n\
         \x20 init                --data-dir <dir> [--profile low1g|bal2g|desktop] [--owner-index]\n\
         \x20 status              --data-dir <dir>\n\
         \x20 repair-headers      --data-dir <dir>  (offline K01 recovery for misclassified headers)\n\
         \x20 validate-block      --data-dir <dir> --block-file <path>\n\
         \x20 replay              --data-dir <dir> --blocks-dir <dir>\n\
         \x20 utxo-get            --data-dir <dir> --txid <hex96> --vout <u32>\n\
         \x20 balance             --data-dir <dir> --owner <hex96>\n\
         \x20 storage-stats       --data-dir <dir>\n\
         \x20 backup create       --data-dir <dir> --out <backup-dir>\n\
         \x20 backup restore      --data-dir <dest-dir> --in <backup-dir> [--trust-local-sha3 <hex96>]\n\
         \x20 snapshot-export-v1  --data-dir <dir> --out <path>  (diagnostic dump only)\n\
         \x20 snapshot-inspect-v1 --in <path> [--max-utxos <n>]\n\
         \x20 prune               --data-dir <dir> --keep <n>\n\
         \x20 mine-local          --data-dir <dir> --blocks <n> --miner-owner <hex96> [--save-blocks-dir <dir>]\n\
         \x20 node run            --data-dir <dir> [--listen <addr>] [--api <loopback>] [--peer <addr>] [--archive|--prune-horizon <n>]\n\
         \x20 pool run            --closed-pilot --data-dir <dir> --stratum-listen <addr> --payout-address <address> [--listen <addr>] [--api <loopback>] [--peer <addr>] [--profile low1g|bal2g|desktop] [--target-share-secs <n>] [--window-work <attempts>] [--min-payout-atomic 0]\n\
         \x20 miner workers       (estimate local automatic worker budget)\n\
         \x20 miner pool          --closed-pilot --server <ip:port> --pool-id <hex64> --pool-fallback <address> --payout-address <address> [--worker-profile mini|standard] [--worker <name>] [--threads <n>] [--cpu-duty 10..100]\n\
         \x20 miner remote        [--gateway https://host:port] --payout-address <address> [--work-token-file <file>] [--cpu-duty 10..85] [--once]\n\
         \x20 node status         --api <loopback>\n\
         \x20 node identity show  --data-dir <dir> [--file <path>]\n\
         \x20 node identity rotate --data-dir <dir> [--file <path>] [--backup-dir <dir>]\n\
         \x20 release keygen          --out-pk <path> --out-sk <path>\n\
         \x20 release sign-manifest   --manifest <path> --pk-file <path> --sk-file <path> --out-sig <path>\n\
         \x20 release verify-manifest --manifest <path> --sig <path> --root-pk-file <path> --network <net> --channel <ch> --platform <plat> --origin <url> [--now-unix <u64>] [--floor-file <path>] [--artifact <path>] [--current-version <ver>] [--commit-floor]\n\
         \x20 release sign-inventory  --inventory <path> --pk-file <path> --sk-file <path> --out-sig <path>\n\
         \x20 release verify-inventory --inventory <path> --sig <path> --root-pk-file <path> --network <net> --channel <ch> [--now-unix <u64>] [--dir <release-dir>]\n\
         \x20 wallet new|address|balance|prepare-transfer|prepare-multi-send|prepare-burn|simulate|sign|submit|backup|restore ...\n\
         "
    );
}

fn print_stats(store: &SqliteChainStore, profile: StorageProfile) -> Result<(), String> {
    let st = store.storage_stats().map_err(|e| e.to_string())?;
    let fp = store
        .compute_state_fingerprint()
        .map_err(|e| e.to_string())?;
    println!("network={}", store.manifest().network_name);
    println!("chain_id={}", store.manifest().chain_id.to_hex());
    println!("genesis_id={}", store.manifest().genesis_id.to_hex());
    println!("storage_profile={}", profile.name());
    println!("db_role={}", st.db_role.as_str());
    println!("validation_origin={}", st.validation_origin.as_str());
    println!("active_height={}", st.active_height);
    println!("active_tip_id={}", st.active_tip_id.to_hex());
    println!(
        "active_work_hex={}",
        hex::encode(store.tip().work.to_be_bytes_64())
    );
    println!("state_version={}", st.state_version);
    println!("storage_revision={}", st.storage_revision);
    println!("state_fingerprint={}", fp.to_hex());
    println!("total_minted={}", st.total_minted);
    println!("total_burned={}", st.total_burned);
    println!("circulating={}", store.circulating());
    println!("utxo_count={}", st.utxo_count);
    println!("header_count={}", st.header_count);
    println!("block_count={}", st.block_count);
    println!("pruned_block_count={}", st.pruned_block_count);
    println!("undo_count={}", st.undo_count);
    println!("pruned_below_height={}", st.pruned_below_height);
    println!("owner_index_enabled={}", st.owner_index_enabled);
    println!("db_file_bytes={}", st.db_file_bytes);
    println!("wal_file_bytes={}", st.wal_file_bytes);
    println!("shm_file_bytes={}", st.shm_file_bytes);
    println!("spool_bytes={}", st.spool_bytes);
    println!("page_size={}", st.page_size);
    println!("page_count={}", st.page_count);
    println!("freelist_count={}", st.freelist_count);
    println!("allocated_bytes={}", st.allocated_bytes);
    println!("reusable_bytes={}", st.reusable_bytes);
    println!(
        "total_disk_bytes={}",
        st.db_file_bytes + st.wal_file_bytes + st.shm_file_bytes + st.spool_bytes
    );
    println!("validation_mode=full_128mib_argon2d_mldsa44");
    println!("mining_status=opt_in_local_only");
    Ok(())
}

fn run() -> Result<u8, String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        print_usage();
        return Ok(0);
    }
    let cmd = args[1].as_str();
    let rest = &args[2..];

    if has_flag(rest, "--skip-pow") || has_flag(rest, "--trusted-skip") {
        return Err("bypass flags (--skip-pow / --trusted-skip) are strictly forbidden".into());
    }

    if upow_primitives::PUBLIC_TESTNET && (cmd == "pool" || (cmd == "miner" && rest.first().is_some_and(|s| s == "pool"))) {
        if !has_flag(rest, "--closed-pilot") {
            return Err("pool operation requires explicit --closed-pilot".into());
        }
    }
    if upow_primitives::PUBLIC_TESTNET && matches!(cmd, "bench" | "tps-bench") {
        return Err("use the isolated benchmark profile for synthetic work".into());
    }
    let profile = match get_flag(rest, "--profile") {
        Some(p) => parse_profile(&p)?,
        None => StorageProfile::LowMem1GiB,
    };

    match cmd {
        "network" => {
            let m = ChainManifest::active_network();
            println!("network={} chain_id={} genesis_id={} timestamp={} minimum_fee_per_4096={} hrp={}",
                m.network_name, m.chain_id.to_hex(), m.genesis_id.to_hex(), m.genesis_timestamp,
                upow_primitives::minimum_fee(4096),upow_wallet::AddressNetwork::active().hrp_str());
            Ok(0)
        }
        "miner" if rest == ["workers"] => {
            let n = upow_miner::default_auto_threads();
            println!("auto_workers={n} miner_scratch_mib={} node_scratch_mib=128", n * 128);
            Ok(0)
        }
        "payments" if rest.first().map(String::as_str) == Some("inspect") => {
            println!("offline_owner_commitment={}",upow_consensus::payment_lab::inspect(&rest[1..].join(" "))?);
            Ok(0)
        }
        "payments" => {
            if rest.len()!=2 {return Err("expected payments demo <uni> or payments issuance <height>".into());}
            let n=rest[1].parse::<u64>().map_err(|_| "expected unsigned integer")?;
            match rest[0].as_str(){
                "issuance"=>println!("candidate only: height={n} subsidy_uni={} gross_uni={}",upow_consensus::next::subsidy(n),upow_consensus::next::issued(n)),
                "demo" if (1..=600000).contains(&n)=>println!("{}",upow_consensus::payment_lab::run(n).map_err(|e|e.to_string())?),
                _=>return Err("expected demo <1..600000 uni> or issuance <height>".into())
            }
            Ok(0)
        }
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(0)
        }
        "-V" | "--version" | "version" => {
            println!("upow-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "repair-headers" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let mut store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                .map_err(|e| e.to_string())?;
            let mut scratch = ConsensusPowScratch::try_new_pilot().map_err(|e| e.to_string())?;
            let (repaired, remaining_invalid) = store
                .repair_invalid_headers(&mut scratch)
                .map_err(|e| e.to_string())?;
            println!(
                "REPAIR_HEADERS_OK repaired={repaired} still_invalid={remaining_invalid} data_dir={}",
                dir.display()
            );
            Ok(0)
        }
        "init" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let owner_idx = has_flag(rest, "--owner-index");
            let store = SqliteChainStore::open_pilot(&db_file(&dir), profile, owner_idx)
                .map_err(|e| e.to_string())?;
            println!("INIT_OK data_dir={}", dir.display());
            print_stats(&store, profile)?;
            Ok(0)
        }
        "status" | "storage-stats" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let store = SqliteChainStore::open_readonly(
                &db_file(&dir),
                ChainManifest::active_network(),
                profile,
            )
            .map_err(|e| e.to_string())?;
            print_stats(&store, profile)?;
            Ok(0)
        }
        "validate-block" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let blk_path = PathBuf::from(require_flag(rest, "--block-file")?);
            let raw = read_file_capped(&blk_path, MAX_BLOCK_BYTES).map_err(|e| e.to_string())?;
            let blk = Block::decode(&raw).map_err(|e| e.to_string())?;
            let mut store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                .map_err(|e| e.to_string())?;
            let mut scratch = ConsensusPowScratch::try_new_pilot().map_err(|e| e.to_string())?;
            let undo = store
                .apply_block(&blk, &mut scratch)
                .map_err(|e| e.to_string())?;
            println!(
                "BLOCK_ACCEPTED height={} block_id={}",
                undo.applied_height(),
                undo.applied_block_id().to_hex()
            );
            Ok(0)
        }
        "replay" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let blocks_dir = PathBuf::from(require_flag(rest, "--blocks-dir")?);
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&blocks_dir)
                .map_err(|e| e.to_string())?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("blk"))
                .collect();
            entries.sort();
            let mut store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                .map_err(|e| e.to_string())?;
            let mut scratch = ConsensusPowScratch::try_new_pilot().map_err(|e| e.to_string())?;
            let mut applied = 0u64;
            for p in entries {
                let raw = read_file_capped(&p, MAX_BLOCK_BYTES).map_err(|e| e.to_string())?;
                let blk = Block::decode(&raw).map_err(|e| e.to_string())?;
                store
                    .apply_block(&blk, &mut scratch)
                    .map_err(|e| e.to_string())?;
                applied += 1;
            }
            let fp = store
                .compute_state_fingerprint()
                .map_err(|e| e.to_string())?;
            println!(
                "REPLAY_OK applied={} active_height={} state_fingerprint={}",
                applied,
                store.tip().height,
                fp.to_hex()
            );
            Ok(0)
        }
        "utxo-get" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let txid =
                Hash384::from_hex(&require_flag(rest, "--txid")?).map_err(|e| e.to_string())?;
            let vout: u32 = require_flag(rest, "--vout")?
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            let store = SqliteChainStore::open_readonly(
                &db_file(&dir),
                ChainManifest::active_network(),
                profile,
            )
            .map_err(|e| e.to_string())?;
            let op = OutPoint {
                txid,
                output_index: vout,
            };
            match store.get_utxo_point(&op).map_err(|e| e.to_string())? {
                None => {
                    println!("UTXO_NOT_FOUND");
                    Ok(0)
                }
                Some(r) => {
                    println!(
                        "UTXO amount={} owner={} created_height={} is_coinbase={}",
                        r.amount,
                        r.owner.to_hex(),
                        r.created_height,
                        r.is_coinbase
                    );
                    Ok(0)
                }
            }
        }
        "balance" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let owner =
                Hash384::from_hex(&require_flag(rest, "--owner")?).map_err(|e| e.to_string())?;
            let store = SqliteChainStore::open_readonly(
                &db_file(&dir),
                ChainManifest::active_network(),
                profile,
            )
            .map_err(|e| e.to_string())?;
            let (amt, cnt) = store.owner_balance(&owner).map_err(|e| e.to_string())?;
            println!(
                "BALANCE owner={} atomic={} utxo_count={}",
                owner.to_hex(),
                amt,
                cnt
            );
            Ok(0)
        }
        "backup" => {
            let sub = rest.first().map(|s| s.as_str()).unwrap_or("");
            let sub_args = if rest.is_empty() { &[] } else { &rest[1..] };
            match sub {
                "create" => {
                    let dir = PathBuf::from(require_flag(sub_args, "--data-dir")?);
                    let out = PathBuf::from(require_flag(sub_args, "--out")?);
                    let store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                        .map_err(|e| e.to_string())?;
                    let mf = store
                        .create_local_backup_v2(&out)
                        .map_err(|e| e.to_string())?;
                    println!(
                        "BACKUP_V2_OK height={} db_bytes={} db_sha3_384={} state_fingerprint={}",
                        mf.tip_height,
                        mf.db_file_bytes,
                        mf.db_sha3_384_hex,
                        mf.state_fingerprint_hex
                    );
                    Ok(0)
                }
                "restore" => {
                    let dest = PathBuf::from(require_flag(sub_args, "--data-dir")?);
                    let inp = PathBuf::from(require_flag(sub_args, "--in")?);
                    let trust = match get_flag(sub_args, "--trust-local-sha3") {
                        Some(h) => RestoreTrustPolicy::ExplicitLocalTrust {
                            pinned_db_sha3_384: Hash384::from_hex(&h).map_err(|e| e.to_string())?,
                        },
                        None => RestoreTrustPolicy::QuarantineOnly,
                    };
                    let origin = match trust {
                        RestoreTrustPolicy::QuarantineOnly => "quarantined",
                        RestoreTrustPolicy::ExplicitLocalTrust { .. } => "locally_trusted_backup",
                    };
                    let mf = restore_local_backup_v2(
                        &dest,
                        &inp,
                        &ChainManifest::active_network(),
                        profile,
                        trust,
                    )
                    .map_err(|e| e.to_string())?;
                    println!(
                        "BACKUP_RESTORE_OK validation_origin={origin} height={} state_fingerprint={}",
                        mf.tip_height, mf.state_fingerprint_hex
                    );
                    Ok(0)
                }
                _ => Err("expected 'backup create' or 'backup restore'".into()),
            }
        }
        "snapshot-export-v1" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let out = PathBuf::from(require_flag(rest, "--out")?);
            let store = SqliteChainStore::open_readonly(
                &db_file(&dir),
                ChainManifest::active_network(),
                profile,
            )
            .map_err(|e| e.to_string())?;
            let sum = store
                .export_diagnostic_utxo_dump(&out)
                .map_err(|e| e.to_string())?;
            println!(
                "DIAG_DUMP_V1_OK trust={} height={} utxo_count={} file_bytes={} state_fingerprint={}",
                sum.trust_status,
                sum.tip.height,
                sum.utxo_count,
                sum.file_bytes,
                sum.state_fingerprint.to_hex()
            );
            Ok(0)
        }
        "snapshot-inspect-v1" => {
            let inp = PathBuf::from(require_flag(rest, "--in")?);
            let mut limits = SnapshotImportLimits::default();
            if let Some(m) = get_flag(rest, "--max-utxos") {
                limits.max_utxo_count = m
                    .parse()
                    .map_err(|e: std::num::ParseIntError| e.to_string())?;
            }
            let sum = inspect_diagnostic_dump_v1(&inp, &ChainManifest::active_network(), limits)
                .map_err(|e| e.to_string())?;
            println!(
                "DIAG_INSPECT_V1_OK trust={} height={} utxo_count={} state_fingerprint={}",
                sum.trust_status,
                sum.tip.height,
                sum.utxo_count,
                sum.state_fingerprint.to_hex()
            );
            Ok(0)
        }
        "prune" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let keep: u64 = require_flag(rest, "--keep")?
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            let mut store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                .map_err(|e| e.to_string())?;
            let ps = store.prune_history(keep).map_err(|e| e.to_string())?;
            println!(
                "PRUNE_OK pruned_below_height={} blocks_pruned={} undos_deleted={} storage_revision={}",
                ps.pruned_below_height, ps.blocks_pruned, ps.undos_deleted, ps.storage_revision
            );
            Ok(0)
        }
        "mine-local" => {
            let dir = PathBuf::from(require_flag(rest, "--data-dir")?);
            let n_blocks: u64 = require_flag(rest, "--blocks")?
                .parse()
                .map_err(|e: std::num::ParseIntError| e.to_string())?;
            let miner_owner = Hash384::from_hex(&require_flag(rest, "--miner-owner")?)
                .map_err(|e| e.to_string())?;
            let save_dir = get_flag(rest, "--save-blocks-dir").map(PathBuf::from);
            if let Some(ref sd) = save_dir {
                std::fs::create_dir_all(sd).map_err(|e| e.to_string())?;
            }
            let mut store = SqliteChainStore::open_pilot(&db_file(&dir), profile, false)
                .map_err(|e| e.to_string())?;
            let mut scratch = ConsensusPowScratch::try_new_pilot().map_err(|e| e.to_string())?;
            let mut total_nonces = 0u64;
            for _ in 0..n_blocks {
                let recent = store.load_recent_timestamps().map_err(|e| e.to_string())?;
                let mtp = upow_consensus::median_time_past(&recent)
                    .unwrap_or(store.tip().timestamp);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_secs();
                let ts = now.max(mtp.saturating_add(1));
                let mut blk = build_block_template_from_view(
                    &store,
                    &recent,
                    vec![],
                    miner_owner,
                    0,
                    ts,
                );
                let exp_target = store.expected_next_target();
                let mut nonce = 0u64;
                loop {
                    blk.header.nonce = nonce;
                    total_nonces = total_nonces.saturating_add(1);
                    let eval = evaluate_consensus_header_pow(
                        &blk.header,
                        &exp_target,
                        &store.manifest().pow_limit,
                        &mut scratch,
                    )
                    .map_err(|e| e.to_string())?;
                    if eval.accepted {
                        break;
                    }
                    nonce = nonce
                        .checked_add(1)
                        .ok_or("exhausted u64 nonce space without valid block")?;
                }
                if let Some(ref sd) = save_dir {
                    let raw = blk.encode().map_err(|e| e.to_string())?;
                    std::fs::write(sd.join(format!("{:06}.blk", blk.header.height)), raw)
                        .map_err(|e| e.to_string())?;
                }
                let undo = store
                    .apply_block(&blk, &mut scratch)
                    .map_err(|e| e.to_string())?;
                println!(
                    "MINED height={} block_id={} nonce={}",
                    undo.applied_height(),
                    undo.applied_block_id().to_hex(),
                    blk.header.nonce
                );
            }
            let fp = store
                .compute_state_fingerprint()
                .map_err(|e| e.to_string())?;
            println!(
                "MINE_LOCAL_OK blocks={} total_nonces={} state_fingerprint={}",
                n_blocks,
                total_nonces,
                fp.to_hex()
            );
            Ok(0)
        }
        "node" => net_cli::run_node_cmd(rest, profile).map(|()| 0),
        "pool" => net_cli::run_pool_cmd(rest, profile).map(|()| 0),
        "miner" => net_cli::run_miner_cmd(rest).map(|()| 0),
        "wallet" => net_cli::run_wallet_cmd_exit(rest),
        "release" => net_cli::run_release_cmd(rest).map(|()| 0),
        other => Err(format!("unknown subcommand '{other}'")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
