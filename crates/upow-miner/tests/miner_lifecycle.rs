//! Phase 8.5B miner lifecycle, scratch modes, preemption, stale rejection, and idempotency tests:
//! - `85-A01`: client disconnect keeps mining session alive; node stop halts new attempts (`node_disconnected`).
//! - `85-B01`: `SingleScratch` (1 total scratch) mines real `128 MiB` block & propagates to peer;
//!   `TwoScratch` (2 total scratches) mines real `128 MiB` block; invalid payout address rejected.
//! - `85-B02`: duplicate candidate submit is strictly `AlreadyCommitted` (idempotent); stale job rejected;
//!   peer B converges to exact tip & `UPOW-STATE-FP-v1`.

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use upow_consensus::ChainManifest;
use upow_ipc::{
    connect, generate_ipc_token, read_frame, write_frame, CandidateCommitStatus, IpcEnvelope,
    IpcErrorCode, MinerCtrlRequest, MinerCtrlResponse, MinerState, MiningMode, NodeMinerResponse,
    CHANNEL_MINER_CTRL, DEFAULT_IPC_TIMEOUT,
};
use upow_miner::{MinerConfig, RunningMiner};
use upow_node::{start_miner_ipc_server, NodeConfig, RunningNode};
use upow_wallet::{AddressNetwork, WalletKeystore};

fn unique_pipe(tag: &str) -> String {
    let tok = &generate_ipc_token()[..12];
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\upow-devnet-{tag}-{tok}")
    }
    #[cfg(unix)]
    {
        format!("/tmp/upow-devnet-{tag}-{tok}.sock")
    }
}

async fn ctrl_call(ep: &str, token: &str, req: MinerCtrlRequest) -> MinerCtrlResponse {
    let mut c = connect(ep).await.unwrap();
    write_frame(
        &mut c,
        &IpcEnvelope::new(
            1,
            MinerCtrlRequest::Hello {
                channel: CHANNEL_MINER_CTRL.into(),
                auth_token: token.into(),
                client_name: "lifecycle-test".into(),
            },
        ),
        DEFAULT_IPC_TIMEOUT,
    )
    .await
    .unwrap();
    let _: IpcEnvelope<MinerCtrlResponse> = read_frame(&mut c, DEFAULT_IPC_TIMEOUT).await.unwrap();
    write_frame(&mut c, &IpcEnvelope::new(2, req), DEFAULT_IPC_TIMEOUT)
        .await
        .unwrap();
    let resp: IpcEnvelope<MinerCtrlResponse> =
        read_frame(&mut c, DEFAULT_IPC_TIMEOUT).await.unwrap();
    resp.payload
}

#[tokio::test]
async fn test_85_a01_b01_b02_miner_modes_idempotency_and_disconnect() {
    let dir = tempfile::Builder::new()
        .prefix("upow-85b-")
        .tempdir()
        .unwrap();
    let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
    let sim_now = Arc::new(AtomicU64::new(gen_ts + 10_000));

    let mut cfg_a = NodeConfig::devnet_low1g(dir.path().join("a"), "127.0.0.1:0".parse().unwrap());
    cfg_a.sync_interval = Duration::from_millis(120);
    cfg_a.clock_override_unix = Some(Arc::clone(&sim_now));
    let node_a = RunningNode::start(cfg_a).await.unwrap();

    let mut cfg_b = NodeConfig::devnet_low1g(dir.path().join("b"), "127.0.0.1:0".parse().unwrap());
    cfg_b.sync_interval = Duration::from_millis(120);
    cfg_b.clock_override_unix = Some(Arc::clone(&sim_now));
    let node_b = RunningNode::start(cfg_b).await.unwrap();
    node_b
        .handle
        .dial_peer(node_a.handle.p2p_listen_addr())
        .await
        .unwrap();

    let node_ep = unique_pipe("n85b");
    let node_tok = generate_ipc_token();
    let node_ipc =
        start_miner_ipc_server(node_a.handle.clone(), node_ep.clone(), node_tok.clone()).unwrap();

    let ctrl_ep = unique_pipe("m85b");
    let ctrl_tok = generate_ipc_token();
    let miner = RunningMiner::start(MinerConfig {
        node_ipc_endpoint: node_ep.clone(),
        node_ipc_token: node_tok.clone(),
        control_ipc_endpoint: ctrl_ep.clone(),
        control_ipc_token: ctrl_tok.clone(),
        default_mode: MiningMode::SingleScratch,
        default_cpu_duty_pct: 100,
        default_threads: None,
        lease_secs: 60,
        nonce_span: 500,
    })
    .unwrap();

    // Starts strictly Idle!
    assert_eq!(miner.telemetry().state, MinerState::Idle);
    assert_eq!(miner.telemetry().scratch_count_total, 1);
    assert_eq!(miner.telemetry().memory_pressure, "unavailable");
    assert_eq!(miner.telemetry().thermal_status, "unavailable");
    assert_eq!(miner.telemetry().power_source, "unavailable");

    // Invalid payout address rejected cleanly (85-B01)
    let bad = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::StartSession {
            payout_address: "utn1invalidaddress".into(),
            mode: None,
            cpu_duty_pct: None,
            threads: None,
        },
    )
    .await;
    assert!(matches!(
        bad,
        MinerCtrlResponse::Error(ref e) if e.code == IpcErrorCode::InvalidPayoutAddress
    ));

    let wallet = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    // Start SingleScratch mining session, then disconnect control client immediately (85-A01)
    let started = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::StartSession {
            payout_address: wallet.address.clone(),
            mode: Some(MiningMode::SingleScratch),
            cpu_duty_pct: Some(100),
            threads: None,
        },
    )
    .await;
    assert!(matches!(started, MinerCtrlResponse::Ack(_)));

    // Wait until at least 1 real 128 MiB block is mined & accepted in SingleScratch mode!
    let start = Instant::now();
    loop {
        let t = miner.telemetry();
        if t.accepted_blocks >= 1 {
            assert_eq!(t.scratch_count_total, 1);
            assert_eq!(t.scratch_count_miner, 0);
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "single-scratch mining timeout"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Pause cleanly, wait for Paused state, then switch to explicit TwoScratch mode!
    let _ = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::PauseSession {
            reason: Some("switch_mode".into()),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let before_two = miner.telemetry().accepted_blocks;
    let _ = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::StartSession {
            payout_address: wallet.address.clone(),
            mode: Some(MiningMode::TwoScratch),
            cpu_duty_pct: Some(100),
            threads: None,
        },
    )
    .await;
    let start2 = Instant::now();
    loop {
        let t = miner.telemetry();
        if t.accepted_blocks > before_two {
            assert_eq!(t.scratch_count_total, 2);
            assert_eq!(t.scratch_count_miner, 1);
            break;
        }
        assert!(
            start2.elapsed() < Duration::from_secs(60),
            "two-scratch mining timeout"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Pause miner and let any already-in-flight candidate submission settle before comparing FPs.
    let _ = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::PauseSession {
            reason: Some("verify_sync".into()),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sync_start = Instant::now();
    loop {
        let tip_a = node_a.handle.chain_tip().await.unwrap();
        let tip_b = node_b.handle.chain_tip().await.unwrap();
        if tip_b.active_tip.id == tip_a.active_tip.id {
            break;
        }
        assert!(
            sync_start.elapsed() < Duration::from_secs(20),
            "peer B sync timeout"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        node_a.handle.compute_fingerprint().await.unwrap(),
        node_b.handle.compute_fingerprint().await.unwrap()
    );

    // 85-B02: Direct stale job & duplicate candidate idempotency check
    let height_before_idem = node_a.handle.chain_tip().await.unwrap().active_tip.height;
    let job = node_a
        .handle
        .issue_mining_job(wallet.owner, 60, 1000)
        .await
        .unwrap();
    let bad_cand = node_a
        .handle
        .submit_mining_candidate("deadbeef00000000", 0)
        .await
        .unwrap();
    assert_eq!(bad_cand.status, CandidateCommitStatus::StaleJob);

    let mut winning_nonce = None;
    for offset in 0..1000u64 {
        let nonce = job.nonce_start.wrapping_add(offset);
        match node_a
            .handle
            .eval_mining_single_nonce(&job.job_id, nonce)
            .await
            .unwrap()
        {
            NodeMinerResponse::SingleNonceResult { accepted: true, .. } => {
                winning_nonce = Some(nonce);
                break;
            }
            NodeMinerResponse::SingleNonceResult { stale: true, .. } => {
                panic!("unexpected stale single nonce during idempotency check");
            }
            _ => {}
        }
    }
    let winning_nonce = winning_nonce.expect("expected valid devnet nonce within 1000 tries");
    let first_submit = node_a
        .handle
        .submit_mining_candidate(&job.job_id, winning_nonce)
        .await
        .unwrap();
    assert_eq!(first_submit.status, CandidateCommitStatus::Committed);
    assert_eq!(first_submit.height, Some(height_before_idem + 1));

    let second_submit = node_a
        .handle
        .submit_mining_candidate(&job.job_id, winning_nonce)
        .await
        .unwrap();
    assert_eq!(
        second_submit.status,
        CandidateCommitStatus::AlreadyCommitted
    );
    assert_eq!(second_submit.height, Some(height_before_idem + 1));
    assert_eq!(second_submit.block_id_hex, first_submit.block_id_hex);
    assert_eq!(
        node_a.handle.chain_tip().await.unwrap().active_tip.height,
        height_before_idem + 1
    );
    node_a.handle.cancel_mining_job(&job.job_id);

    // 86-B01: Out-of-range nonce and cancelled job MUST be rejected without state change!
    let h_guard = node_a.handle.chain_tip().await.unwrap().active_tip.height;
    let job_guard = node_a
        .handle
        .issue_mining_job(wallet.owner, 60, 10)
        .await
        .unwrap();
    let oor_nonce = job_guard.nonce_start.saturating_add(job_guard.nonce_count);
    let oor_eval = node_a
        .handle
        .eval_mining_single_nonce(&job_guard.job_id, oor_nonce)
        .await
        .unwrap();
    assert!(matches!(
        oor_eval,
        NodeMinerResponse::Error(ref e) if e.code == IpcErrorCode::BadRequest
    ));
    let oor_sub = node_a
        .handle
        .submit_mining_candidate(&job_guard.job_id, oor_nonce)
        .await
        .unwrap();
    assert_eq!(oor_sub.status, CandidateCommitStatus::StaleJob);
    node_a.handle.cancel_mining_job(&job_guard.job_id);
    let cancel_eval = node_a
        .handle
        .eval_mining_single_nonce(&job_guard.job_id, job_guard.nonce_start)
        .await
        .unwrap();
    assert!(matches!(
        cancel_eval,
        NodeMinerResponse::Error(ref e) if e.code == IpcErrorCode::StaleJob
    ));
    let cancel_sub = node_a
        .handle
        .submit_mining_candidate(&job_guard.job_id, job_guard.nonce_start)
        .await
        .unwrap();
    assert_eq!(cancel_sub.status, CandidateCommitStatus::StaleJob);
    assert_eq!(
        node_a.handle.chain_tip().await.unwrap().active_tip.height,
        h_guard
    );

    // Resume briefly, then shut down node IPC -> miner MUST stop attempts & transition to Paused(node_disconnected)!
    let _ = ctrl_call(&ctrl_ep, &ctrl_tok, MinerCtrlRequest::ResumeSession).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    node_ipc.abort();
    node_a.handle.shutdown().await;

    let disc_start = Instant::now();
    let halted_attempts;
    loop {
        let t = miner.telemetry();
        if t.pause_reason.as_deref() == Some("node_disconnected") && t.state == MinerState::Paused {
            halted_attempts = t.attempts_total;
            break;
        }
        if disc_start.elapsed() > Duration::from_secs(10) {
            panic!("miner did not pause on node disconnect: {:?}", t);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        miner.telemetry().attempts_total,
        halted_attempts,
        "miner must NOT start new attempts after node disconnect"
    );

    miner.shutdown().await;
    node_b.handle.shutdown().await;
}

#[tokio::test]
async fn test_multi_scratch_parallel_mining_and_release() {
    let dir = tempfile::Builder::new()
        .prefix("upow-multi-")
        .tempdir()
        .unwrap();
    let gen_ts = ChainManifest::devnet_08_a().genesis_timestamp;
    let sim_now = Arc::new(AtomicU64::new(gen_ts + 20_000));

    let mut cfg = NodeConfig::devnet_low1g(dir.path().join("n"), "127.0.0.1:0".parse().unwrap());
    cfg.sync_interval = Duration::from_millis(120);
    cfg.clock_override_unix = Some(Arc::clone(&sim_now));
    let node = RunningNode::start(cfg).await.unwrap();

    let node_ep = unique_pipe("nmulti");
    let node_tok = generate_ipc_token();
    let node_ipc =
        start_miner_ipc_server(node.handle.clone(), node_ep.clone(), node_tok.clone()).unwrap();

    let ctrl_ep = unique_pipe("mmulti");
    let ctrl_tok = generate_ipc_token();
    let miner = RunningMiner::start(MinerConfig {
        node_ipc_endpoint: node_ep,
        node_ipc_token: node_tok,
        control_ipc_endpoint: ctrl_ep.clone(),
        control_ipc_token: ctrl_tok.clone(),
        default_mode: MiningMode::MultiScratch,
        default_cpu_duty_pct: 100,
        default_threads: Some(2),
        lease_secs: 60,
        nonce_span: 10_000,
    })
    .unwrap();

    let wallet = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let started = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::StartSession {
            payout_address: wallet.address,
            mode: Some(MiningMode::MultiScratch),
            cpu_duty_pct: Some(100),
            threads: Some(2),
        },
    )
    .await;
    assert!(matches!(started, MinerCtrlResponse::Ack(_)));

    let start = Instant::now();
    loop {
        let t = miner.telemetry();
        if t.accepted_blocks >= 1 {
            assert_eq!(t.mode, MiningMode::MultiScratch);
            assert_eq!(t.scratch_count_miner, 2);
            assert_eq!(t.scratch_count_total, 3);
            assert_eq!(t.worker_threads, 2);
            assert_eq!(t.cpu_duty_pct, 100);
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "multi-scratch mining timeout"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Starting another session in the same mode must replace the leased payout.
    let replacement = WalletKeystore::generate(AddressNetwork::Devnet).unwrap();
    let ack = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::StartSession {
            payout_address: replacement.address,
            mode: Some(MiningMode::MultiScratch),
            cpu_duty_pct: Some(100),
            threads: Some(2),
        },
    ).await;
    assert!(matches!(ack, MinerCtrlResponse::Ack(_)));
    let switched = Instant::now();
    loop {
        let page = node.handle.list_owner_utxos(replacement.owner, 1, None).await.unwrap();
        if !page.items.is_empty() { break; }
        assert!(switched.elapsed() < Duration::from_secs(60), "new payout never received a block");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let _ = ctrl_call(
        &ctrl_ep,
        &ctrl_tok,
        MinerCtrlRequest::PauseSession {
            reason: Some("release_check".into()),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused = miner.telemetry();
    assert_eq!(paused.state, MinerState::Paused);
    assert_eq!(paused.scratch_count_miner, 0);
    assert_eq!(paused.worker_threads, 0);

    miner.shutdown().await;
    node_ipc.abort();
    node.handle.shutdown().await;
}

#[tokio::test]
async fn test_wait_epoch_change_wakes_immediately_on_epoch_bump() {
    let dir = tempfile::Builder::new()
        .prefix("upow-epoch-wait-")
        .tempdir()
        .unwrap();
    let cfg = NodeConfig::devnet_low1g(dir.path().join("node"), "127.0.0.1:0".parse().unwrap());
    let node = RunningNode::start(cfg).await.unwrap();
    let node_ep = unique_pipe("epw");
    let node_tok = generate_ipc_token();
    let node_ipc =
        start_miner_ipc_server(node.handle.clone(), node_ep.clone(), node_tok.clone()).unwrap();

    let mut conn = connect(&node_ep).await.unwrap();
    write_frame(
        &mut conn,
        &IpcEnvelope::new(
            1,
            upow_ipc::NodeMinerRequest::Hello {
                channel: upow_ipc::CHANNEL_NODE_MINER.into(),
                auth_token: node_tok,
                client_name: "epoch-wait-test".into(),
            },
        ),
        DEFAULT_IPC_TIMEOUT,
    )
    .await
    .unwrap();
    let _: IpcEnvelope<NodeMinerResponse> = read_frame(&mut conn, DEFAULT_IPC_TIMEOUT).await.unwrap();

    let known = node.handle.current_mining_epoch();
    let bump_handle = node.handle.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        bump_handle.bump_mining_epoch();
    });

    let started = Instant::now();
    write_frame(
        &mut conn,
        &IpcEnvelope::new(
            2,
            upow_ipc::NodeMinerRequest::WaitEpochChange {
                known_epoch: known,
                timeout_ms: 5_000,
            },
        ),
        DEFAULT_IPC_TIMEOUT,
    )
    .await
    .unwrap();
    let resp: IpcEnvelope<NodeMinerResponse> =
        read_frame(&mut conn, DEFAULT_IPC_TIMEOUT).await.unwrap();
    let elapsed = started.elapsed();

    match resp.payload {
        NodeMinerResponse::EpochChanged {
            mining_epoch,
            changed,
            ..
        } => {
            assert!(changed);
            assert!(mining_epoch > known);
        }
        other => panic!("expected EpochChanged, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_millis(1_000),
        "expected instant wakeup < 1s, got {elapsed:?}"
    );

    node_ipc.abort();
    node.handle.shutdown().await;
}
