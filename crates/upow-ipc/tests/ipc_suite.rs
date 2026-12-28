//! Phase 8.5A IPC v1 transport & protocol tests.

use std::time::Duration;

use tokio::io::AsyncWriteExt;
use upow_ipc::{
    connect, constant_time_eq_token, generate_ipc_token, read_frame, read_token_file,
    validate_endpoint, write_frame, write_token_file_noclobber, IpcEnvelope, IpcErrorCode,
    IpcErrorPayload, IpcServerListener, IpcTransportError, NodeMinerRequest, NodeMinerResponse,
    CHANNEL_NODE_MINER, IPC_MAGIC, MAX_IPC_FRAME_BYTES,
};

fn unique_endpoint(tag: &str) -> String {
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

#[test]
fn endpoint_and_token_validation() {
    #[cfg(windows)]
    {
        assert!(validate_endpoint(r"\\.\pipe\upow-devnet-node-1").is_ok());
        assert!(validate_endpoint(r"\\remote\pipe\upow-devnet-node-1").is_err());
        assert!(validate_endpoint(r"\\.\pipe\other-app").is_err());
        assert!(validate_endpoint(r"\\.\pipe\upow-devnet-a\b").is_err());
    }
    assert!(constant_time_eq_token(
        "abcdef1234567890",
        "abcdef1234567890"
    ));
    assert!(!constant_time_eq_token(
        "abcdef1234567890",
        "abcdef1234567891"
    ));
    assert!(!constant_time_eq_token("short", "shorter"));

    let dir = tempfile::Builder::new()
        .prefix("upow-ipc-tok-")
        .tempdir()
        .unwrap();
    let tok_path = dir.path().join("ipc.token");
    let tok = generate_ipc_token();
    write_token_file_noclobber(&tok_path, &tok).unwrap();
    assert_eq!(read_token_file(&tok_path).unwrap(), tok);
    // No-clobber enforced
    assert!(write_token_file_noclobber(&tok_path, &tok).is_err());
}

#[tokio::test]
async fn ipc_roundtrip_auth_and_oversized_rejection() {
    let ep = unique_endpoint("rt");
    let secret = generate_ipc_token();
    let mut listener = IpcServerListener::bind(&ep).unwrap();
    let srv_secret = secret.clone();

    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let mut s = listener.accept().await.unwrap();
            let req: IpcEnvelope<NodeMinerRequest> =
                match read_frame(&mut s, Duration::from_secs(2)).await {
                    Ok(r) => r,
                    Err(_) => continue,
                };
            let resp = match req.payload {
                NodeMinerRequest::Hello {
                    channel,
                    auth_token,
                    ..
                } if channel == CHANNEL_NODE_MINER
                    && constant_time_eq_token(&auth_token, &srv_secret) =>
                {
                    NodeMinerResponse::HelloAck {
                        channel,
                        node_session_id: "sess-1".into(),
                        chain_id_hex: "00".repeat(32),
                        genesis_id_hex: "00".repeat(48),
                    }
                }
                NodeMinerRequest::Hello { .. } => NodeMinerResponse::Error(IpcErrorPayload {
                    code: IpcErrorCode::Unauthorized,
                    message: "bad token".into(),
                }),
                _ => NodeMinerResponse::Pong,
            };
            let _ = write_frame(
                &mut s,
                &IpcEnvelope::new(req.req_id, resp),
                Duration::from_secs(2),
            )
            .await;
        }
    });

    // 1. Valid auth roundtrip
    let mut c1 = connect(&ep).await.unwrap();
    write_frame(
        &mut c1,
        &IpcEnvelope::new(
            7,
            NodeMinerRequest::Hello {
                channel: CHANNEL_NODE_MINER.into(),
                auth_token: secret,
                client_name: "test".into(),
            },
        ),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let r1: IpcEnvelope<NodeMinerResponse> =
        read_frame(&mut c1, Duration::from_secs(2)).await.unwrap();
    assert_eq!(r1.req_id, 7);
    assert!(matches!(r1.payload, NodeMinerResponse::HelloAck { .. }));
    drop(c1);

    // 2. Bad token rejected with Unauthorized
    let mut c2 = connect(&ep).await.unwrap();
    write_frame(
        &mut c2,
        &IpcEnvelope::new(
            8,
            NodeMinerRequest::Hello {
                channel: CHANNEL_NODE_MINER.into(),
                auth_token: "00".repeat(32),
                client_name: "evil".into(),
            },
        ),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    let r2: IpcEnvelope<NodeMinerResponse> =
        read_frame(&mut c2, Duration::from_secs(2)).await.unwrap();
    assert!(matches!(
        r2.payload,
        NodeMinerResponse::Error(IpcErrorPayload {
            code: IpcErrorCode::Unauthorized,
            ..
        })
    ));
    drop(c2);

    // 3. Oversized frame (>64 KiB) header rejected before allocation
    let mut c3 = connect(&ep).await.unwrap();
    let mut bad_hdr = [0u8; 8];
    bad_hdr[0..4].copy_from_slice(IPC_MAGIC);
    bad_hdr[4..8].copy_from_slice(&((MAX_IPC_FRAME_BYTES as u32) + 1).to_le_bytes());
    c3.write_all(&bad_hdr).await.unwrap();
    drop(c3);

    server.await.unwrap();

    // Direct reader test confirms typed FrameTooLarge without allocating oversized vec
    let fake_stream = std::io::Cursor::new(bad_hdr.to_vec());
    let mut reader = tokio::io::BufReader::new(fake_stream);
    let err = read_frame::<_, NodeMinerRequest>(&mut reader, Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(matches!(err, IpcTransportError::FrameTooLarge { .. }));
}

#[tokio::test]
async fn listener_rejects_live_duplicate_and_allows_rebind_after_drop() {
    let ep = unique_endpoint("dup");
    assert!(validate_endpoint("invalid\0endpoint").is_err());
    assert!(validate_endpoint(r"\\.\pipe\upow-devnet-..\bad").is_err());

    let l1 = IpcServerListener::bind(&ep).unwrap();
    // Binding a second server to the exact same live endpoint MUST fail!
    assert!(
        IpcServerListener::bind(&ep).is_err(),
        "duplicate active IPC bind must be rejected"
    );
    drop(l1);
    // Rebinding after clean drop MUST succeed!
    let l2 = IpcServerListener::bind(&ep).unwrap();
    drop(l2);

    // Oversized token file rejected
    let dir = tempfile::Builder::new()
        .prefix("upow-ipc-bigtok-")
        .tempdir()
        .unwrap();
    let big = dir.path().join("big.token");
    std::fs::write(&big, vec![b'a'; 600]).unwrap();
    assert!(matches!(
        read_token_file(&big),
        Err(IpcTransportError::FrameTooLarge { .. })
    ));
}
