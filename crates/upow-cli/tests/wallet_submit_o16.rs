use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use upow_crypto::{tx_id, witness_id, MlDsa44KeyPair};
use upow_primitives::{
    ByteReader, Hash256, Hash384, OutPoint, Transaction, ACTIVE_CHAIN_ID_BYTES, COIN,
    FEE_QUANTUM_BYTES,
};
use upow_wallet::{
    encode_owner_address, prepare_plan_v2, sign_transfer_plan, AddressNetwork, PlanIntent,
    SignedTransferPacket, UnsignedTransferPlan,
};

fn make_signed_fixture(chain_id: Hash256) -> (UnsignedTransferPlan, SignedTransferPacket) {
    let net = AddressNetwork::active();
    let alice = MlDsa44KeyPair::generate().unwrap();
    let bob = MlDsa44KeyPair::generate().unwrap();
    let bob_addr = encode_owner_address(net, &bob.owner()).unwrap();
    let mut txid_b = [0u8; 48];
    txid_b[47] = 7;
    let utxos = vec![(
        OutPoint {
            txid: Hash384(txid_b),
            output_index: 0,
        },
        upow_consensus::UtxoRecord {
            amount: 10 * COIN,
            owner: alice.owner(),
            created_height: 1,
            is_coinbase: false,
        },
    )];
    let plan = prepare_plan_v2(
        net,
        Hash256(ACTIVE_CHAIN_ID_BYTES),
        200,
        &utxos,
        alice.owner(),
        PlanIntent::Send,
        &[(bob_addr, 2 * COIN)],
        0,
        None,
        1,
        FEE_QUANTUM_BYTES as u64,
    )
    .unwrap();
    let mut pkt = sign_transfer_plan(&alice, &plan).unwrap();
    if chain_id != Hash256(ACTIVE_CHAIN_ID_BYTES) {
        // Build a valid tx frame with the wrong chain_id so only chain_id check trips.
        let raw_bytes = hex::decode(&pkt.raw_tx_hex).unwrap();
        let mut reader = ByteReader::new(&raw_bytes);
        let mut tx = Transaction::decode_from_reader(&mut reader).unwrap();
        if let upow_primitives::TxBody::Normal(ref mut nb) = tx.body {
            nb.chain_id = chain_id;
        }
        let raw = tx.encode_framed().unwrap();
        let body_b = tx.body.encode().unwrap();
        let wit_b = tx.witness.encode_for(false).unwrap();
        pkt = SignedTransferPacket {
            txid_hex: tx_id(&body_b).to_hex(),
            witness_id_hex: witness_id(&body_b, &wit_b).to_hex(),
            raw_tx_hex: hex::encode(&raw),
            fee: pkt.fee,
            burn: pkt.burn,
            frame_bytes: raw.len(),
        };
    }
    (plan, pkt)
}

struct MockServer {
    addr: std::net::SocketAddr,
    total_requests: Arc<AtomicUsize>,
    submit_requests: Arc<AtomicUsize>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(status_code: u16, extra_headers: &'static str, body: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let total = Arc::new(AtomicUsize::new(0));
        let submit = Arc::new(AtomicUsize::new(0));
        let total_c = Arc::clone(&total);
        let submit_c = Arc::clone(&submit);
        let cid_hex = Hash256(ACTIVE_CHAIN_ID_BYTES).to_hex();
        let handle = thread::spawn(move || {
            listener.set_nonblocking(false).unwrap();
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut header_end: Option<usize> = None;
                let mut expected_body: usize = 0;
                loop {
                    match s.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if header_end.is_none() {
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let head = String::from_utf8_lossy(&buf[..pos]);
                                    for line in head.lines() {
                                        if let Some((k, v)) = line.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                expected_body = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(he) = header_end {
                                if buf.len() >= he + expected_body {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                if buf.is_empty() {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf);
                let first_line = req.lines().next().unwrap_or("");
                if first_line.starts_with("GET /__stop") {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    break;
                }
                total_c.fetch_add(1, Ordering::SeqCst);
                if first_line.starts_with("GET /v1/status") {
                    let sb = format!(r#"{{"chain_id":"{cid_hex}","ready":true}}"#);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sb}",
                        sb.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    submit_c.fetch_add(1, Ordering::SeqCst);
                    let reason = match status_code {
                        200 => "OK",
                        400 => "Bad Request",
                        429 => "Too Many Requests",
                        504 => "Gateway Timeout",
                        _ => "Error",
                    };
                    let resp = format!(
                        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });
        Self {
            addr,
            total_requests: total,
            submit_requests: submit,
            handle: Some(handle),
        }
    }

    fn stop(mut self) {
        if let Ok(mut s) = std::net::TcpStream::connect(self.addr) {
            let _ = s.write_all(b"GET /__stop HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run_submit(signed_path: &std::path::Path, plan_path: Option<&std::path::Path>, addr: std::net::SocketAddr, gateway: bool) -> (Option<i32>, String, String) {
    let bin = env!("CARGO_BIN_EXE_upow-cli");
    let mut cmd = Command::new(bin);
    cmd.args([
        "wallet",
        "submit",
        "--signed",
        signed_path.to_str().unwrap(),
        "--api",
        &addr.to_string(),
    ]);
    if let Some(pp) = plan_path {
        cmd.args(["--plan", pp.to_str().unwrap()]);
    }
    if gateway {
        cmd.arg("--gateway");
    }
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn wallet_submit_o16_exit_codes_and_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let (plan, pkt) = make_signed_fixture(Hash256(ACTIVE_CHAIN_ID_BYTES));
    let plan_path = dir.path().join("plan.json");
    let signed_path = dir.path().join("signed.json");
    std::fs::write(&plan_path, serde_json::to_vec_pretty(&plan).unwrap()).unwrap();
    std::fs::write(&signed_path, serde_json::to_vec_pretty(&pkt).unwrap()).unwrap();

    // 1. Valid AdmitReceipt -> exit 0, Accepted, exactly 1 submit
    let ok_body = format!(
        r#"{{"txid":"{}","witness_id":"{}","raw_bytes":{},"fee":{},"burn":{},"tip_id":"{}","tip_height":201,"evicted_txids":[]}}"#,
        pkt.txid_hex,
        pkt.witness_id_hex,
        pkt.frame_bytes,
        pkt.fee,
        pkt.burn,
        "aa".repeat(48)
    );
    let srv = MockServer::start(200, "", ok_body.clone());
    let (code, stdout, stderr) = run_submit(&signed_path, Some(&plan_path), srv.addr, false);
    assert_eq!(code, Some(0), "stderr={stderr} stdout={stdout}");
    assert!(stdout.contains("\"accepted\""), "stdout={stdout}");
    assert!(!stdout.contains(&pkt.raw_tx_hex), "must never log raw_tx_hex");
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 2. Empty HTTP 200 -> exit 4, Uncertain
    let srv = MockServer::start(200, "", String::new());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(4), "stdout={stdout}");
    assert!(stdout.contains("\"uncertain\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 3. Malformed HTTP 200 -> exit 4, Uncertain
    let srv = MockServer::start(200, "", r#"{"ok":true}"#.into());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(4), "stdout={stdout}");
    assert!(stdout.contains("\"uncertain\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 4. Mismatched witness_id in HTTP 200 -> exit 4, Uncertain
    let bad_wid = ok_body.replace(&pkt.witness_id_hex, &"ff".repeat(48));
    let srv = MockServer::start(200, "", bad_wid);
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(4), "stdout={stdout}");
    assert!(stdout.contains("\"uncertain\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 5. HTTP 429 with Retry-After -> exit 3, RateLimited, no auto-retry
    let srv = MockServer::start(429, "Retry-After: 9\r\n", r#"{"error":"busy"}"#.into());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(3), "stdout={stdout}");
    assert!(stdout.contains("\"rate_limited\""));
    assert!(stdout.contains("\"retry_after_secs\": 9"));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 6. HTTP 504 -> exit 4, Uncertain, no auto-retry
    let srv = MockServer::start(504, "", r#"{"error":"timeout"}"#.into());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(4), "stdout={stdout}");
    assert!(stdout.contains("\"uncertain\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 7. Explicit HTTP 400 reject -> exit 2
    let srv = MockServer::start(400, "", r#"{"error":"bad_tx","message":"invalid input"}"#.into());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(2), "stdout={stdout}");
    assert!(stdout.contains("\"explicit_rejected\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 8. Gateway wrapper accepted with --gateway -> exit 0
    let gw_body = format!(r#"{{"ok":true,"receipt":{ok_body}}}"#);
    let srv = MockServer::start(200, "", gw_body);
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, true);
    assert_eq!(code, Some(0), "stdout={stdout}");
    assert!(stdout.contains("\"accepted\""));
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 9. Bad signature rejected locally with --plan -> exit 2, ZERO HTTP requests
    let pkt_bytes = hex::decode(&pkt.raw_tx_hex).unwrap();
    let mut reader = ByteReader::new(&pkt_bytes);
    let mut bad_tx = Transaction::decode_from_reader(&mut reader).unwrap();
    bad_tx.witness.groups[0].signature[0] ^= 0xff;
    let bad_raw = bad_tx.encode_framed().unwrap();
    let bad_body = bad_tx.body.encode().unwrap();
    let bad_wit = bad_tx.witness.encode_for(false).unwrap();
    let bad_pkt = SignedTransferPacket {
        txid_hex: tx_id(&bad_body).to_hex(),
        witness_id_hex: witness_id(&bad_body, &bad_wit).to_hex(),
        raw_tx_hex: hex::encode(&bad_raw),
        fee: pkt.fee,
        burn: pkt.burn,
        frame_bytes: bad_raw.len(),
    };
    let bad_sig_path = dir.path().join("bad_sig.json");
    std::fs::write(&bad_sig_path, serde_json::to_vec_pretty(&bad_pkt).unwrap()).unwrap();
    let srv = MockServer::start(200, "", ok_body.clone());
    let (code, stdout, _) = run_submit(&bad_sig_path, Some(&plan_path), srv.addr, false);
    assert_eq!(code, Some(2), "stdout={stdout}");
    assert!(stdout.contains("local_preflight_rejected"));
    assert_eq!(srv.total_requests.load(Ordering::SeqCst), 0);
    srv.stop();

    // 10. Wrong chain_id rejected locally -> exit 2, ZERO HTTP requests
    let (_wp, wrong_chain_pkt) = make_signed_fixture(Hash256([0x42; 32]));
    let wrong_chain_path = dir.path().join("wrong_chain.json");
    std::fs::write(
        &wrong_chain_path,
        serde_json::to_vec_pretty(&wrong_chain_pkt).unwrap(),
    )
    .unwrap();
    let srv = MockServer::start(200, "", ok_body);
    let (code, stdout, _) = run_submit(&wrong_chain_path, None, srv.addr, false);
    assert_eq!(code, Some(2), "stdout={stdout}");
    assert!(stdout.contains("local_preflight_rejected"));
    assert_eq!(srv.total_requests.load(Ordering::SeqCst), 0);
    srv.stop();

    // 11. R09: HTTP 400 "duplicate input" must be ExplicitRejected, NOT AlreadyKnown
    let srv = MockServer::start(
        400,
        "",
        r#"{"error":"bad_tx","message":"duplicate input outpoint"}"#.into(),
    );
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(2), "duplicate input must reject: stdout={stdout}");
    assert!(stdout.contains("\"explicit_rejected\""), "stdout={stdout}");
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();

    // 12. R09: HTTP 429 with HTTP-date Retry-After parses deadline bounded 1..=300
    let srv = MockServer::start(
        429,
        "Retry-After: Wed, 21 Oct 2099 07:28:00 GMT\r\n",
        r#"{"error":"rate_limited"}"#.into(),
    );
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(3), "stdout={stdout}");
    assert!(stdout.contains("\"rate_limited\""), "stdout={stdout}");
    assert!(stdout.contains("\"retry_after_secs\": 300"), "must clamp HTTP-date to 300: {stdout}");
    srv.stop();

    // 13. R09: HTTP 503 returns Uncertain without auto-retry
    let srv = MockServer::start(503, "", r#"{"error":"overloaded"}"#.into());
    let (code, stdout, _) = run_submit(&signed_path, None, srv.addr, false);
    assert_eq!(code, Some(4), "stdout={stdout}");
    assert!(stdout.contains("\"uncertain\""), "stdout={stdout}");
    assert_eq!(srv.submit_requests.load(Ordering::SeqCst), 1);
    srv.stop();
}

#[test]
fn wallet_retry_after_and_journal_deadline_r09() {
    use upow_wallet::receipt::{classify_submit_response_at, parse_retry_after_secs, SubmitOutcome};
    use upow_wallet::{JournalEntry, JournalTxState, ReservedOutpoint};

    // Delta-seconds, HTTP-date, clamping, and 429 fallback
    assert_eq!(parse_retry_after_secs(Some("12"), 1_700_000_000), Some(12));
    assert_eq!(parse_retry_after_secs(Some("0"), 1_700_000_000), Some(1));
    assert_eq!(parse_retry_after_secs(Some("9999"), 1_700_000_000), Some(300));
    assert_eq!(parse_retry_after_secs(Some("invalid"), 1_700_000_000), None);
    // Past HTTP-date clamps to 1
    assert_eq!(
        parse_retry_after_secs(Some("Thu, 01 Jan 1970 00:00:01 GMT"), 1_700_000_000),
        Some(1)
    );
    // Future HTTP-date 30s ahead -> 30 (using 2023-11-14T22:13:20Z = 1_700_000_000)
    assert_eq!(
        parse_retry_after_secs(Some("Tue, 14 Nov 2023 22:13:50 GMT"), 1_700_000_000),
        Some(30)
    );

    let tid = "aa".repeat(48);
    let wid = "bb".repeat(48);
    match classify_submit_response_at(429, None, r#"{"error":"busy"}"#, &tid, &wid, false, 1_700_000_000) {
        SubmitOutcome::RateLimited { retry_after_secs, .. } => {
            assert_eq!(retry_after_secs, Some(5), "429 without Retry-After uses 5s fallback");
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    let entry = JournalEntry {
        approval_key: "k1".into(),
        chain_id_hex: "cc".repeat(32),
        account_id: "default".into(),
        intent: "send".into(),
        state: JournalTxState::UncertainBroadcast,
        txid_hex: Some(tid),
        reserved_inputs: vec![ReservedOutpoint {
            chain_id_hex: "cc".repeat(32),
            account_id: "default".into(),
            txid_hex: "dd".repeat(48),
            output_index: 0,
        }],
        change_outpoint: None,
        recipient_summary: "ut21...".into(),
        amount_atomic: "100".into(),
        fee_atomic: "1".into(),
        burn_atomic: "0".into(),
        created_unix: 1000,
        updated_unix: 1000,
        block_id_hex: None,
        block_height: None,
        note: None,
        last_error: Some("429".into()),
        witness_id_hex: Some(wid),
        replaces_txid: None,
        replaced_by_txid: None,
        last_http_status: Some(429),
        retry_after_unix: Some(1010),
        raw_tx_hex: Some("0102".into()),
        retry_attempts: 0,
    };
    assert_eq!(entry.can_retry_at(1009), Err(1));
    assert_eq!(entry.can_retry_at(1010), Ok(()));
    assert_eq!(entry.can_retry_at(1011), Ok(()));
}
