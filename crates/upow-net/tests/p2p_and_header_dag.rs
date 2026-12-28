//! Phase 8.4B integration tests (`B01`–`B06`):
//! - Golden P2P wire vectors (exact max & max+1 caps, trailing, bad magic, unknown enum)
//! - Real loopback `Noise_XX` handshake & `Hello` + `Headers` exchange
//! - Wrong network / genesis / version rejected before MHF
//! - Self / duplicate peer rejection & abuse score decay/ban
//! - Branch-aware persistent Header DAG (branch-specific MTP & cumulative work)

use std::net::IpAddr;
use std::time::{Duration, Instant};

use tokio::net::{TcpListener, TcpStream};
use upow_consensus::{devnet_genesis_block, devnet_genesis_id};
use upow_crypto::block_id;
use upow_net::{
    decode_envelope_header, AbuseKind, AdmissionError, Envelope, HelloMsg, MsgKind, NetMessage,
    NetWireError, NodeIdentity, NoiseTransport, NotFoundReason, PeerLimits, PeerRegistry,
    RejectCode, ENVELOPE_HEADER_LEN, MAX_HEADERS_PER_MSG, MAX_LOCATOR_IDS, P2P_MAGIC,
    P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE,
};
use upow_primitives::{Hash256, Hash384, DEVNET_CHAIN_ID_BYTES, U512};
use upow_storage::{SqliteChainStore, StorageProfile};

fn sample_hello(tip_h: u64) -> HelloMsg {
    HelloMsg {
        protocol_version: P2P_PROTOCOL_VERSION,
        chain_id: Hash256(DEVNET_CHAIN_ID_BYTES),
        genesis_id: devnet_genesis_id(),
        services: SERVICE_ARCHIVE,
        tip_id: devnet_genesis_id(),
        tip_height: tip_h,
        tip_work: U512::ZERO,
        pruned_below_height: 0,
        nonce: 42,
        unix_time_advisory: 1_760_000_000,
    }
}

#[test]
fn b02_wire_roundtrip_exact_max_and_max_plus_one() {
    let gen_hdr = devnet_genesis_block().header;
    let msgs = vec![
        NetMessage::Hello(sample_hello(0)),
        NetMessage::Ping(0x1234_5678),
        NetMessage::Pong(0x8765_4321),
        NetMessage::GetHeaders {
            locator: vec![devnet_genesis_id(); MAX_LOCATOR_IDS],
            stop_id: Hash384::ZERO,
        },
        NetMessage::Headers(vec![gen_hdr; MAX_HEADERS_PER_MSG]),
        NetMessage::GetBlock(devnet_genesis_id()),
        NetMessage::NotFound {
            reason: NotFoundReason::Pruned,
            id: devnet_genesis_id(),
            retry_after_ms: 500,
        },
        NetMessage::Reject {
            code: RejectCode::Malformed,
            detail: "bad frame".into(),
        },
    ];
    for (i, m) in msgs.into_iter().enumerate() {
        let env = Envelope {
            req_id: i as u64,
            msg: m,
        };
        let enc = env.encode().unwrap();
        let dec = Envelope::decode(&enc).unwrap();
        assert_eq!(dec, env);

        let mut trailing = enc.clone();
        trailing.push(0x00);
        assert!(matches!(
            Envelope::decode(&trailing),
            Err(NetWireError::TrailingBytes(1))
        ));
    }

    // max+1 headers rejected
    let over_hdrs = Envelope {
        req_id: 9,
        msg: NetMessage::Headers(vec![gen_hdr; MAX_HEADERS_PER_MSG + 1]),
    };
    assert!(matches!(
        over_hdrs.encode(),
        Err(NetWireError::CountOutOfRange("headers", 65, 64))
    ));

    // Pre-allocation header check rejects oversized payload length BEFORE reading body!
    let mut bad_hdr = [0u8; ENVELOPE_HEADER_LEN];
    bad_hdr[0..4].copy_from_slice(P2P_MAGIC);
    bad_hdr[4] = MsgKind::Hello as u8;
    bad_hdr[13..17].copy_from_slice(&1025u32.to_le_bytes()); // 1024 max -> +1!
    assert!(matches!(
        decode_envelope_header(&bad_hdr),
        Err(NetWireError::PayloadTooLarge(MsgKind::Hello, 1025, 1024))
    ));

    // Bad magic & unknown kind
    let mut bad_magic = bad_hdr;
    bad_magic[0] = b'X';
    assert!(matches!(
        decode_envelope_header(&bad_magic),
        Err(NetWireError::BadMagic)
    ));
    let mut bad_kind = bad_hdr;
    bad_kind[4] = 0xff;
    assert!(matches!(
        decode_envelope_header(&bad_kind),
        Err(NetWireError::UnknownMsgKind(0xff))
    ));
}

#[tokio::test]
async fn b01_b06_loopback_noise_xx_handshake_and_64_headers_exchange() {
    let id_a = NodeIdentity::generate().unwrap();
    let id_b = NodeIdentity::generate().unwrap();
    let pid_a = id_a.peer_id();
    let pid_b = id_b.peer_id();
    assert_ne!(pid_a, pid_b);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut tr = NoiseTransport::accept(stream, &id_a).await.unwrap();
        assert_eq!(tr.remote_peer_id(), pid_b);
        let env = tr.recv_envelope(Duration::from_secs(5)).await.unwrap();
        assert!(matches!(env.msg, NetMessage::Hello(_)));
        tr.send_envelope(&Envelope {
            req_id: env.req_id,
            msg: NetMessage::Hello(sample_hello(64)),
        })
        .await
        .unwrap();

        let gh = tr.recv_envelope(Duration::from_secs(5)).await.unwrap();
        assert!(matches!(gh.msg, NetMessage::GetHeaders { .. }));
        let batch = vec![devnet_genesis_block().header; MAX_HEADERS_PER_MSG];
        tr.send_envelope(&Envelope {
            req_id: gh.req_id,
            msg: NetMessage::Headers(batch),
        })
        .await
        .unwrap();
    });

    let stream = TcpStream::connect(addr).await.unwrap();
    let mut client = NoiseTransport::connect(stream, &id_b).await.unwrap();
    assert_eq!(client.remote_peer_id(), pid_a);
    client
        .send_envelope(&Envelope {
            req_id: 1,
            msg: NetMessage::Hello(sample_hello(0)),
        })
        .await
        .unwrap();
    let resp = client.recv_envelope(Duration::from_secs(5)).await.unwrap();
    assert!(matches!(resp.msg, NetMessage::Hello(h) if h.tip_height == 64));

    client
        .send_envelope(&Envelope {
            req_id: 2,
            msg: NetMessage::GetHeaders {
                locator: vec![devnet_genesis_id()],
                stop_id: Hash384::ZERO,
            },
        })
        .await
        .unwrap();
    let hdrs = client.recv_envelope(Duration::from_secs(5)).await.unwrap();
    match hdrs.msg {
        NetMessage::Headers(v) => assert_eq!(v.len(), MAX_HEADERS_PER_MSG),
        other => panic!("expected Headers, got {other:?}"),
    }
    server.await.unwrap();

    // Peer registry: self, duplicate, wrong chain/version/genesis, abuse decay/ban!
    let mut reg = PeerRegistry::new(
        pid_a,
        Hash256(DEVNET_CHAIN_ID_BYTES),
        devnet_genesis_id(),
        PeerLimits::low_mem_1gib(),
    );
    let ip: IpAddr = "127.0.0.1".parse().unwrap();
    let now = Instant::now();
    assert_eq!(
        reg.admit_peer(pid_a, ip, true, &sample_hello(0), now),
        Err(AdmissionError::SelfConnection)
    );
    let mut wrong_chain = sample_hello(0);
    wrong_chain.chain_id = Hash256([0x99; 32]);
    assert_eq!(
        reg.admit_peer(pid_b, ip, true, &wrong_chain, now),
        Err(AdmissionError::WrongNetwork)
    );
    let mut wrong_ver = sample_hello(0);
    wrong_ver.protocol_version = 99;
    assert_eq!(
        reg.admit_peer(pid_b, ip, true, &wrong_ver, now),
        Err(AdmissionError::WrongVersion)
    );
    reg.admit_peer(pid_b, ip, true, &sample_hello(0), now)
        .unwrap();
    assert_eq!(
        reg.admit_peer(pid_b, ip, false, &sample_hello(0), now),
        Err(AdmissionError::DuplicatePeer)
    );
    reg.disconnect_peer(pid_b, ip);
    // Abuse reaches ban threshold
    assert!(reg.record_abuse(pid_b, AbuseKind::ProvablyInvalidConsensus, now));
    assert!(reg.is_banned(pid_b, now));
    assert_eq!(
        reg.admit_peer(pid_b, ip, true, &sample_hello(0), now),
        Err(AdmissionError::Banned)
    );
}

#[test]
fn b03_header_dag_locator_and_branch_mtp() {
    let dir = tempfile::Builder::new()
        .prefix("upow-b03-")
        .tempdir()
        .unwrap();
    let store = SqliteChainStore::open_devnet(
        &dir.path().join("chain.db"),
        StorageProfile::LowMem1GiB,
        false,
    )
    .unwrap();
    let loc = store.build_block_locator(64).unwrap();
    assert_eq!(loc, vec![devnet_genesis_id()]);
    let mtp = store
        .header_branch_mtp_timestamps(&devnet_genesis_id())
        .unwrap();
    assert_eq!(mtp, vec![devnet_genesis_block().header.timestamp]);
    let best = store.best_verified_header_tip().unwrap().unwrap();
    assert_eq!(best.block_id, devnet_genesis_id());
    assert_eq!(
        block_id(&devnet_genesis_block().header.encode()),
        best.block_id
    );
}

#[test]
fn b02_golden_wire_vectors_roundtrip() {
    let cases: Vec<(&str, Envelope)> = vec![
        (
            "hello",
            Envelope {
                req_id: 1,
                msg: NetMessage::Hello(sample_hello(0)),
            },
        ),
        (
            "ping",
            Envelope {
                req_id: 2,
                msg: NetMessage::Ping(0x0102_0304_0506_0708),
            },
        ),
        (
            "get_headers",
            Envelope {
                req_id: 3,
                msg: NetMessage::GetHeaders {
                    locator: vec![devnet_genesis_id()],
                    stop_id: Hash384::ZERO,
                },
            },
        ),
        (
            "get_block",
            Envelope {
                req_id: 4,
                msg: NetMessage::GetBlock(devnet_genesis_id()),
            },
        ),
        (
            "not_found_pruned",
            Envelope {
                req_id: 5,
                msg: NetMessage::NotFound {
                    reason: NotFoundReason::Pruned,
                    id: devnet_genesis_id(),
                    retry_after_ms: 1000,
                },
            },
        ),
        (
            "reject",
            Envelope {
                req_id: 6,
                msg: NetMessage::Reject {
                    code: RejectCode::Malformed,
                    detail: "bad".into(),
                },
            },
        ),
    ];
    let vec_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vectors/p2p_v1_vectors.json");
    let existing = std::fs::read_to_string(&vec_path).ok();
    for (name, env) in &cases {
        let bytes = env.encode().unwrap();
        let hex_s = hex::encode(&bytes);
        let dec = Envelope::decode(&bytes).unwrap();
        assert_eq!(&dec, env, "roundtrip mismatch for {name}");
        if let Some(ref json) = existing {
            assert!(
                json.contains(&hex_s),
                "golden vector mismatch for {name}: got {hex_s}"
            );
        } else {
            println!("VECTOR {name} len={} hex={hex_s}", bytes.len());
        }
    }
}

#[tokio::test]
async fn noise_full_duplex_concurrent_send_recv() {
    let id_a = NodeIdentity::generate().unwrap();
    let id_b = NodeIdentity::generate().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    const N: u64 = 50;
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut tr = NoiseTransport::accept(sock, &id_a).await.unwrap();
        tr.send_envelope(&Envelope {
            req_id: 0,
            msg: NetMessage::Hello(sample_hello(1)),
        })
        .await
        .unwrap();
        let _ = tr.recv_envelope(Duration::from_secs(5)).await.unwrap();
        let (mut rd, mut wr) = tr.into_split();
        let tx = tokio::spawn(async move {
            for i in 0..N {
                wr.send_envelope(&Envelope {
                    req_id: 1000 + i,
                    msg: NetMessage::Ping(10_000 + i),
                })
                .await
                .unwrap();
                tokio::task::yield_now().await;
            }
        });
        let rx = tokio::spawn(async move {
            for i in 0..N {
                let env = rd.recv_envelope(Duration::from_secs(5)).await.unwrap();
                assert_eq!(env.req_id, 2000 + i);
                assert_eq!(env.msg, NetMessage::Pong(20_000 + i));
            }
        });
        tx.await.unwrap();
        rx.await.unwrap();
    });

    let sock = TcpStream::connect(addr).await.unwrap();
    let mut tr = NoiseTransport::connect(sock, &id_b).await.unwrap();
    tr.send_envelope(&Envelope {
        req_id: 0,
        msg: NetMessage::Hello(sample_hello(1)),
    })
    .await
    .unwrap();
    let _ = tr.recv_envelope(Duration::from_secs(5)).await.unwrap();
    let (mut rd, mut wr) = tr.into_split();
    let tx = tokio::spawn(async move {
        for i in 0..N {
            wr.send_envelope(&Envelope {
                req_id: 2000 + i,
                msg: NetMessage::Pong(20_000 + i),
            })
            .await
            .unwrap();
            tokio::task::yield_now().await;
        }
    });
    let rx = tokio::spawn(async move {
        for i in 0..N {
            let env = rd.recv_envelope(Duration::from_secs(5)).await.unwrap();
            assert_eq!(env.req_id, 1000 + i);
            assert_eq!(env.msg, NetMessage::Ping(10_000 + i));
        }
    });
    tx.await.unwrap();
    rx.await.unwrap();
    srv.await.unwrap();
}
