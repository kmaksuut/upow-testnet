//! Integration tests for PQ01 (TLS 1.3 + RFC 10024 SecP384r1MLKEM1024 + mutual ML-DSA-87)
//! and PQ02 (persistent versioned v2 ML-DSA-87 peer identities, legacy Noise isolation,
//! negative tests, and isolated benchmark comparison).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use upow_net::{
    Envelope, IdentityError, NetMessage, NodeIdentity, PeerAuthPolicy, PeerId, PqTlsTransport,
    TransportBindContext, TransportError, TransportService, LEGACY_NOISE_KEY_FILE_LEN,
    MLDSA87_RAW_PK_LEN, MLDSA87_SPKI_LEN, NOISE_PARAMS, P2P_PROTOCOL_VERSION,
};
use upow_primitives::{Hash256, Hash384};

fn test_bind(svc: TransportService) -> TransportBindContext {
    let m = upow_consensus::ChainManifest::active_network();
    TransportBindContext {
        service: svc,
        protocol_version: P2P_PROTOCOL_VERSION,
        chain_id: m.chain_id,
        genesis_id: m.genesis_id,
    }
}

#[tokio::test]
async fn pq01_real_secp384r1mlkem1024_mldsa87_roundtrip_and_split() {
    let server_id = NodeIdentity::generate().unwrap();
    let client_id = NodeIdentity::generate().unwrap();
    assert_eq!(server_id.public_key().len(), MLDSA87_RAW_PK_LEN);
    assert_eq!(server_id.spki_der().len(), MLDSA87_SPKI_LEN);

    let bind = test_bind(TransportService::P2p);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_bind = bind.clone();
    let server_pk_id = server_id.peer_id();
    let client_pk_id = client_id.peer_id();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let t = PqTlsTransport::accept(sock, &server_id, &server_bind).await.unwrap();
        let info = t.session_info().clone();
        assert_eq!(info.tls_version, "TLSv1.3");
        assert_eq!(info.cipher_suite, "TLS13_AES_256_GCM_SHA384");
        assert_eq!(info.key_exchange_group, "SecP384r1MLKEM1024");
        assert_eq!(info.peer_signature_scheme, "ML-DSA-87");
        assert_eq!(info.remote_peer_id, client_pk_id);
        let (mut r, mut w) = t.into_split();
        let env = r.recv_envelope(Duration::from_secs(5)).await.unwrap();
        assert!(matches!(env.msg, NetMessage::Ping(0x12345678)));
        w.send_envelope(&Envelope {
            req_id: env.req_id,
            msg: NetMessage::Pong(0x12345678),
        })
        .await
        .unwrap();
        info
    });

    let sock = TcpStream::connect(addr).await.unwrap();
    let cli = PqTlsTransport::connect(sock, &client_id, &bind).await.unwrap();
    assert_eq!(cli.remote_peer_id(), server_pk_id);
    assert_eq!(cli.session_info().key_exchange_group, "SecP384r1MLKEM1024");
    let (mut r, mut w) = cli.into_split();
    w.send_envelope(&Envelope {
        req_id: 7,
        msg: NetMessage::Ping(0x12345678),
    })
    .await
    .unwrap();
    let reply = r.recv_envelope(Duration::from_secs(5)).await.unwrap();
    assert!(matches!(reply.msg, NetMessage::Pong(0x12345678)));

    let srv_info = srv.await.unwrap();
    assert_eq!(srv_info.service, TransportService::P2p);
}

#[tokio::test]
async fn pq01_stratum_app_frames_and_wrong_service_chain_genesis_rejected() {
    let srv_id = NodeIdentity::generate().unwrap();
    let cli_id = NodeIdentity::generate().unwrap();
    let p2p_bind = test_bind(TransportService::P2p);
    let stratum_bind = test_bind(TransportService::Stratum);

    // 1. Valid Stratum session
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = stratum_bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut t = PqTlsTransport::accept(sock, &s_id, &s_bind).await.unwrap();
        let f = t.recv_app_frame(4096, Duration::from_secs(5)).await.unwrap();
        assert_eq!(f, b"{\"type\":\"subscribe\"}");
        t.send_app_frame(b"{\"type\":\"subscribed\"}").await.unwrap();
    });
    let mut cli = PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &stratum_bind)
        .await
        .unwrap();
    cli.send_app_frame(b"{\"type\":\"subscribe\"}").await.unwrap();
    let resp = cli.recv_app_frame(4096, Duration::from_secs(5)).await.unwrap();
    assert_eq!(resp, b"{\"type\":\"subscribed\"}");
    srv.await.unwrap();

    // 2. Wrong service (P2P client -> Stratum server) MUST fail with 0 app frames
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = stratum_bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    let cli_res = PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &p2p_bind).await;
    assert!(cli_res.is_err(), "P2P client must not connect to Stratum server");
    assert!(srv.await.unwrap().is_err(), "Stratum server must reject P2P ALPN");

    // 3. Wrong chain_id MUST fail
    let mut bad_chain = p2p_bind.clone();
    bad_chain.chain_id = Hash256([0xaa; 32]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = p2p_bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    assert!(PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &bad_chain).await.is_err());
    assert!(srv.await.unwrap().is_err());

    // 4. Wrong genesis_id MUST fail
    let mut bad_gen = p2p_bind.clone();
    bad_gen.genesis_id = Hash384([0xbb; 48]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = p2p_bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    assert!(PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &bad_gen).await.is_err());
    assert!(srv.await.unwrap().is_err());
}

#[tokio::test]
async fn pq01_peer_pin_revocation_truncated_and_legacy_noise_rejected() {
    let srv_id = NodeIdentity::generate().unwrap();
    let cli_id = NodeIdentity::generate().unwrap();
    let bind = test_bind(TransportService::P2p);

    // 1. Wrong expected_peer_id pin rejected
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    let bad_pin = PeerAuthPolicy {
        expected_peer_id: Some(PeerId([0x42; 32])),
        revoked_peer_ids: BTreeSet::new(),
    };
    assert!(PqTlsTransport::connect_with_policy(
        TcpStream::connect(addr).await.unwrap(),
        &cli_id,
        &bind,
        bad_pin,
    )
    .await
    .is_err());
    assert!(srv.await.unwrap().is_err());

    // 2. Revoked client peer_id rejected by server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = bind.clone();
    let mut revoked = BTreeSet::new();
    revoked.insert(cli_id.peer_id());
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept_with_policy(
            sock,
            &s_id,
            &s_bind,
            PeerAuthPolicy {
                expected_peer_id: None,
                revoked_peer_ids: revoked,
            },
        )
        .await
    });
    let mut cli_res = PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &bind).await;
    if let Ok(ref mut t) = cli_res {
        // In TLS 1.3, server alert after client Finished arrives on the first read.
        assert!(t.recv_envelope(Duration::from_secs(2)).await.is_err(), "server must reject revoked client with zero app frames");
    }
    assert!(srv.await.unwrap().is_err(), "server must reject revoked client peer_id");

    // 3. Classical-only TLS 1.3 (X25519 without ML-KEM) rejected by PQ server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    let mut classical_provider = rustls::crypto::aws_lc_rs::default_provider();
    classical_provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
    #[derive(Debug)]
    struct AcceptAny;
    impl rustls::client::danger::ServerCertVerifier for AcceptAny {
        fn verify_server_cert(
            &self,
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &[rustls::pki_types::CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn verify_tls13_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            vec![rustls::SignatureScheme::ML_DSA_87]
        }
        fn requires_raw_public_keys(&self) -> bool {
            true
        }
    }
    let mut ccfg = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(classical_provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(AcceptAny))
        .with_no_client_auth();
    ccfg.alpn_protocols = vec![bind.alpn_bytes()];
    let conn = tokio_rustls::TlsConnector::from(std::sync::Arc::new(ccfg));
    let sn = rustls::pki_types::ServerName::try_from("upow-peer.invalid").unwrap();
    let res = conn.connect(sn, TcpStream::connect(addr).await.unwrap()).await;
    assert!(res.is_err(), "classical X25519 TLS 1.3 client must be rejected");
    assert!(srv.await.unwrap().is_err());

    // 4. Legacy Noise_XX_25519 initiator -> PQ server rejected
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let params: snow::params::NoiseParams = NOISE_PARAMS.parse().unwrap();
    let kp = snow::Builder::new(params.clone()).generate_keypair().unwrap();
    let mut hs = snow::Builder::new(params).local_private_key(&kp.private).unwrap().build_initiator().unwrap();
    let mut buf = vec![0u8; 256];
    let n = hs.write_message(&[], &mut buf).unwrap();
    sock.write_all(&(n as u16).to_be_bytes()).await.unwrap();
    sock.write_all(&buf[..n]).await.unwrap();
    let mut rbuf = [0u8; 4];
    let _ = tokio::time::timeout(Duration::from_secs(2), sock.read_exact(&mut rbuf)).await;
    assert!(srv.await.unwrap().is_err(), "legacy Noise XX client must be rejected");

    // 5. Truncated frame during handshake rejected
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s_id = srv_id.clone_identity().unwrap();
    let s_bind = bind.clone();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &s_id, &s_bind).await
    });
    {
        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(&[0x16, 0x03, 0x01]).await.unwrap();
        // drop immediately
    }
    assert!(matches!(srv.await.unwrap(), Err(TransportError::Tls(_))));
}

#[test]
fn pq02_identity_persistence_legacy_noise_preserved_rotation_and_cross_provider_vector() {
    let dir = tempfile::tempdir().unwrap();
    let id_path = dir.path().join("peer-identity-v2.json");
    let backup_dir = dir.path().join("retired");

    // 1. Fresh enrollment & reload preserves exact peer_id / key_id
    let enrolled = NodeIdentity::load_or_enroll(&id_path).unwrap();
    let reloaded = NodeIdentity::load_or_enroll(&id_path).unwrap();
    assert_eq!(enrolled.peer_id(), reloaded.peer_id());
    assert_eq!(enrolled.key_id(), reloaded.key_id());

    // 2. Cross-provider interoperability check: aws-lc-rs pubkey verified by fips204::ml_dsa_87
    let fips_pk = upow_crypto::mldsa87::MlDsa87PublicKey::from_bytes(enrolled.public_key()).unwrap();
    assert_eq!(fips_pk.key_id(), enrolled.key_id());

    // 3. Rotation archives old key and writes new identity atomically
    let (old, new_id) = NodeIdentity::rotate(&id_path, &backup_dir).unwrap();
    assert_eq!(old.peer_id(), enrolled.peer_id());
    assert_ne!(new_id.peer_id(), old.peer_id());
    let after_rot = NodeIdentity::load_from_file(&id_path).unwrap();
    assert_eq!(after_rot.peer_id(), new_id.peer_id());

    // 4. Legacy 64-byte Noise file is rejected AND left completely intact on disk
    let legacy_path = dir.path().join("legacy-noise.key");
    let legacy_bytes = vec![0x5a_u8; LEGACY_NOISE_KEY_FILE_LEN];
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();
    let err = NodeIdentity::load_or_enroll(&legacy_path).unwrap_err();
    assert!(matches!(err, IdentityError::LegacyNoiseIdentityFile(_)));
    assert_eq!(std::fs::read(&legacy_path).unwrap(), legacy_bytes, "legacy file MUST stay intact");

    // 5. Corrupt identity file is NOT silently replaced
    let corrupt_path = dir.path().join("corrupt.json");
    std::fs::write(&corrupt_path, b"not valid json").unwrap();
    assert!(matches!(
        NodeIdentity::load_or_enroll(&corrupt_path),
        Err(IdentityError::InvalidKeyFile(_))
    ));
    assert_eq!(std::fs::read(&corrupt_path).unwrap(), b"not valid json");
}

#[tokio::test]
async fn pq01_handshake_benchmark_vs_isolated_noise_baseline() {
    let srv_id = NodeIdentity::generate().unwrap();
    let cli_id = NodeIdentity::generate().unwrap();
    let bind = test_bind(TransportService::P2p);

    // Measure PQ TLS 1.3 handshake latency (simulated loopback)
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let t0 = Instant::now();
    let srv = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        PqTlsTransport::accept(sock, &srv_id, &bind).await.unwrap()
    });
    let _cli = PqTlsTransport::connect(TcpStream::connect(addr).await.unwrap(), &cli_id, &test_bind(TransportService::P2p))
        .await
        .unwrap();
    let _s = srv.await.unwrap();
    let pq_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // Measure isolated Noise_XX_25519 baseline (in-memory)
    let params: snow::params::NoiseParams = NOISE_PARAMS.parse().unwrap();
    let t1 = Instant::now();
    let skp = snow::Builder::new(params.clone()).generate_keypair().unwrap();
    let ckp = snow::Builder::new(params.clone()).generate_keypair().unwrap();
    let mut init = snow::Builder::new(params.clone()).local_private_key(&ckp.private).unwrap().build_initiator().unwrap();
    let mut resp = snow::Builder::new(params).local_private_key(&skp.private).unwrap().build_responder().unwrap();
    let (mut b1, mut b2, mut b3) = ([0u8; 256], [0u8; 256], [0u8; 256]);
    let n1 = init.write_message(&[], &mut b1).unwrap();
    resp.read_message(&b1[..n1], &mut b3).unwrap();
    let n2 = resp.write_message(&[], &mut b2).unwrap();
    init.read_message(&b2[..n2], &mut b3).unwrap();
    let n3 = init.write_message(&[], &mut b1).unwrap();
    resp.read_message(&b1[..n3], &mut b3).unwrap();
    let noise_ms = t1.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "PQ01_BENCH loopback_pq_tls13_ms={pq_ms:.2} isolated_noise_inmem_ms={noise_ms:.2} noise_handshake_bytes={}",
        n1 + n2 + n3
    );
    assert!(pq_ms >= 0.0);
}
