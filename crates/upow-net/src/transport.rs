//! Post-quantum TLS 1.3 transport for P2P and Stratum v2 (PQ01, PQ02, PQ05).
//!
//! Profile: `transport-tls13-secp384r1mlkem1024-mldsa87-v2`
//! - Protocol: TLS 1.3 strictly (no TLS 1.2, no early data, no session resumption/tickets)
//! - Key Exchange: RFC 10024 `SecP384r1MLKEM1024` hybrid strictly (no classical-only fallback)
//! - Cipher Suite: `TLS13_AES_256_GCM_SHA384` strictly
//! - Mutual Authentication: RFC 7250 Raw Public Keys using FIPS 204 `ML-DSA-87` strictly
//! - Session Binding: ALPN binds protocol version, service (`p2p`/`stratum`), chain ID, and genesis ID
//!
//! Preserves bounded frames, timeouts, split read/write halves, pre-allocation envelope header
//! checks, and concurrency admission bounds. Legacy `Noise_XX_25519_ChaChaPoly_SHA256` is NOT
//! compiled into production builds.

use crate::identity::{
    extract_mldsa87_raw_pk_from_spki, NodeIdentity, PeerId, MLDSA87_SPKI_LEN,
};
use crate::wire::{decode_envelope_header, Envelope, NetWireError, ENVELOPE_HEADER_LEN};
use aws_lc_rs::signature::{UnparsedPublicKey, ML_DSA_87};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, ClientConfig, Resumption};
use rustls::crypto::{aws_lc_rs as rustls_aws, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage, ServerConfig};
use rustls::sign::CertifiedKey;
use rustls::{
    CipherSuite, DigitallySignedStruct, Error as TlsError, NamedGroup, ProtocolVersion,
    SignatureScheme,
};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};
use upow_crypto::agility::PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2;
use upow_primitives::{Hash256, Hash384};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const SMALL_MSG_TIMEOUT: Duration = Duration::from_secs(10);
pub const BODY_MSG_TIMEOUT: Duration = Duration::from_secs(60);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_APP_FRAME_BYTES: usize = 256 * 1024;
pub const MAX_CONCURRENT_HANDSHAKES: usize = 32;

/// Logical service bound into the TLS 1.3 ALPN protocol token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportService {
    P2p,
    Stratum,
    Sharechain,
}

impl TransportService {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::P2p => "p2p",
            Self::Stratum => "stratum",
            Self::Sharechain => "sharechain",
        }
    }
}

/// Network, version, and service binding enforced during the TLS 1.3 handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportBindContext {
    pub service: TransportService,
    pub protocol_version: u16,
    pub chain_id: Hash256,
    pub genesis_id: Hash384,
}

impl TransportBindContext {
    pub fn p2p_active(protocol_version: u16) -> Self {
        Self {
            service: TransportService::P2p,
            protocol_version,
            chain_id: Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
            genesis_id: Hash384::ZERO,
        }
    }

    pub fn p2p_with_genesis(protocol_version: u16, chain_id: Hash256, genesis_id: Hash384) -> Self {
        Self {
            service: TransportService::P2p,
            protocol_version,
            chain_id,
            genesis_id,
        }
    }

    pub fn stratum_with_genesis(protocol_version: u16, chain_id: Hash256, genesis_id: Hash384) -> Self {
        Self {
            service: TransportService::Stratum,
            protocol_version,
            chain_id,
            genesis_id,
        }
    }

    pub fn stratum_active(protocol_version: u16) -> Self {
        Self {
            service: TransportService::Stratum,
            protocol_version,
            chain_id: Hash256(upow_primitives::ACTIVE_CHAIN_ID_BYTES),
            genesis_id: Hash384::ZERO,
        }
    }

    /// ALPN token binding version, service, chain ID, and genesis ID (<= 255 bytes).
    /// Format: `upow/v<ver>/<svc>/<sha3_256_hex>` where the digest is computed over
    /// `b"UPOW-ALPN-BIND-v2" || version_le || service || chain_id(32B) || genesis_id(48B)`.
    /// Uses full SHA3-256 commitment over the exact tuple so all 32+48 bytes contribute!
    pub fn alpn_bytes(&self) -> Vec<u8> {
        let mut mat = Vec::with_capacity(96);
        mat.extend_from_slice(b"UPOW-ALPN-BIND-v2");
        mat.extend_from_slice(&self.protocol_version.to_le_bytes());
        mat.extend_from_slice(self.service.as_str().as_bytes());
        mat.extend_from_slice(&self.chain_id.0);
        mat.extend_from_slice(&self.genesis_id.0);
        let digest = upow_crypto::sha3_256(&mat);
        format!(
            "upow/v{}/{}/{}",
            self.protocol_version,
            self.service.as_str(),
            digest.to_hex()
        )
        .into_bytes()
    }
}

/// Optional peer authentication policy (pinning / revocation) enforced during handshake.
#[derive(Clone, Debug, Default)]
pub struct PeerAuthPolicy {
    pub expected_peer_id: Option<PeerId>,
    pub revoked_peer_ids: BTreeSet<PeerId>,
}

/// Non-secret metadata recorded for every admitted transport session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NegotiatedSessionInfo {
    pub profile_id: &'static str,
    pub tls_version: String,
    pub cipher_suite: String,
    pub key_exchange_group: String,
    pub peer_signature_scheme: String,
    pub alpn: String,
    pub service: TransportService,
    pub remote_peer_id: PeerId,
}

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS handshake or transport error: {0}")]
    Tls(String),
    #[error("wire decode error: {0}")]
    Wire(#[from] NetWireError),
    #[error("timeout during {0}")]
    Timeout(&'static str),
    #[error("peer disconnected (eof)")]
    Eof,
    #[error("oversized frame: {0}")]
    OversizedFrame(usize),
    #[error("missing or invalid remote ML-DSA-87 public key")]
    MissingRemoteKey,
    #[error("security policy rejected negotiated session: {0}")]
    PolicyRejected(String),
    #[error("handshake concurrency limit reached")]
    HandshakeLimitReached,
}

/// Strict ML-DSA-87 + SecP384r1MLKEM1024 + TLS13_AES_256_GCM_SHA384 `CryptoProvider`.
/// Peer signature verification is additionally enforced strictly as `ML_DSA_87` by `UpowMlDsa87RpkVerifier`.
pub fn pq_crypto_provider() -> Arc<CryptoProvider> {
    build_strict_provider()
}

/// Returns a `CryptoProvider` using `rustls`'s `default_provider()` narrowed strictly to
/// TLS 1.3 `AES-256-GCM-SHA384` and `SECP384R1MLKEM1024` (zero classical-only KX fallback).
fn build_strict_provider() -> Arc<CryptoProvider> {
    let mut p = rustls_aws::default_provider();
    p.cipher_suites = vec![rustls_aws::cipher_suite::TLS13_AES_256_GCM_SHA384];
    p.kx_groups = vec![rustls_aws::kx_group::SECP384R1MLKEM1024];
    Arc::new(p)
}

#[derive(Debug)]
struct UpowMlDsa87RpkVerifier {
    policy: PeerAuthPolicy,
}

impl UpowMlDsa87RpkVerifier {
    fn verify_spki_and_policy(&self, spki_der: &[u8]) -> Result<(), TlsError> {
        if spki_der.len() > 4096 || spki_der.len() != MLDSA87_SPKI_LEN {
            return Err(TlsError::General(format!(
                "rejected SPKI length {} (expected {MLDSA87_SPKI_LEN})",
                spki_der.len()
            )));
        }
        let raw_pk = extract_mldsa87_raw_pk_from_spki(spki_der)
            .map_err(|e| TlsError::General(format!("invalid ML-DSA-87 SPKI: {e}")))?;
        let peer_id = PeerId::from_mldsa87_pubkey(&raw_pk)
            .map_err(|e| TlsError::General(format!("peer_id derivation failed: {e}")))?;
        if self.policy.revoked_peer_ids.contains(&peer_id) {
            return Err(TlsError::General(format!("peer {peer_id} is revoked")));
        }
        if let Some(expected) = self.policy.expected_peer_id {
            if peer_id != expected {
                return Err(TlsError::General(format!(
                    "peer pin mismatch: got {peer_id}, expected {expected}"
                )));
            }
        }
        Ok(())
    }

    fn verify_mldsa87_tls13_sig(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        if dss.scheme != SignatureScheme::ML_DSA_87 {
            return Err(TlsError::General(format!(
                "rejected signature scheme {:?} (only ML_DSA_87 allowed)",
                dss.scheme
            )));
        }
        let raw_pk = extract_mldsa87_raw_pk_from_spki(cert.as_ref())
            .map_err(|e| TlsError::General(format!("invalid ML-DSA-87 SPKI: {e}")))?;
        UnparsedPublicKey::new(&ML_DSA_87, &raw_pk)
            .verify(message, dss.signature())
            .map_err(|_| TlsError::General("ML-DSA-87 TLS 1.3 handshake signature invalid".into()))?;
        Ok(HandshakeSignatureValid::assertion())
    }
}

impl ServerCertVerifier for UpowMlDsa87RpkVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if !intermediates.is_empty() {
            return Err(TlsError::General("RPK must not carry intermediate certs".into()));
        }
        self.verify_spki_and_policy(end_entity.as_ref())?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 is strictly forbidden".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.verify_mldsa87_tls13_sig(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_87]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for UpowMlDsa87RpkVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        if !intermediates.is_empty() {
            return Err(TlsError::General("RPK must not carry intermediate certs".into()));
        }
        self.verify_spki_and_policy(end_entity.as_ref())?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::General("TLS 1.2 is strictly forbidden".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.verify_mldsa87_tls13_sig(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_87]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

fn build_certified_rpk(identity: &NodeIdentity) -> Result<Arc<CertifiedKey>, TransportError> {
    let signing_key = rustls_aws::sign::any_supported_type(&identity.private_key_der_owned())
        .map_err(|e| TransportError::Tls(format!("load ML-DSA-87 signing key failed: {e}")))?;
    let cert_chain = vec![CertificateDer::from(identity.spki_der().to_vec())];
    Ok(Arc::new(CertifiedKey::new(cert_chain, signing_key)))
}

fn build_client_config(
    identity: &NodeIdentity,
    bind: &TransportBindContext,
    policy: PeerAuthPolicy,
) -> Result<Arc<ClientConfig>, TransportError> {
    let provider = build_strict_provider();
    let verifier = Arc::new(UpowMlDsa87RpkVerifier { policy });
    let certified = build_certified_rpk(identity)?;
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| TransportError::Tls(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(certified)));
    cfg.enable_early_data = false;
    cfg.resumption = Resumption::disabled();
    cfg.alpn_protocols = vec![bind.alpn_bytes()];
    Ok(Arc::new(cfg))
}

fn build_server_config(
    identity: &NodeIdentity,
    bind: &TransportBindContext,
    policy: PeerAuthPolicy,
) -> Result<Arc<ServerConfig>, TransportError> {
    let provider = build_strict_provider();
    let verifier = Arc::new(UpowMlDsa87RpkVerifier { policy });
    let certified = build_certified_rpk(identity)?;
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| TransportError::Tls(e.to_string()))?
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(certified)));
    cfg.max_early_data_size = 0;
    cfg.send_tls13_tickets = 0;
    cfg.session_storage = Arc::new(NoServerSessionStorage {});
    cfg.alpn_protocols = vec![bind.alpn_bytes()];
    Ok(Arc::new(cfg))
}

fn validate_negotiated_connection(
    conn: &rustls::CommonState,
    bind: &TransportBindContext,
) -> Result<NegotiatedSessionInfo, TransportError> {
    if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
        return Err(TransportError::PolicyRejected(format!(
            "unexpected TLS version {:?}",
            conn.protocol_version()
        )));
    }
    let cs = conn
        .negotiated_cipher_suite()
        .ok_or_else(|| TransportError::PolicyRejected("missing cipher suite".into()))?;
    if cs.suite() != CipherSuite::TLS13_AES_256_GCM_SHA384 {
        return Err(TransportError::PolicyRejected(format!(
            "unexpected cipher suite {:?}",
            cs.suite()
        )));
    }
    let kx = conn
        .negotiated_key_exchange_group()
        .ok_or_else(|| TransportError::PolicyRejected("missing key exchange group".into()))?;
    if kx.name() != NamedGroup::secp384r1MLKEM1024 {
        return Err(TransportError::PolicyRejected(format!(
            "unexpected key exchange group {:?} (SecP384r1MLKEM1024 required)",
            kx.name()
        )));
    }
    let expected_alpn = bind.alpn_bytes();
    if conn.alpn_protocol() != Some(expected_alpn.as_slice()) {
        return Err(TransportError::PolicyRejected(
            "ALPN network/service binding mismatch".into(),
        ));
    }
    let peer_certs = conn
        .peer_certificates()
        .ok_or(TransportError::MissingRemoteKey)?;
    if peer_certs.len() != 1 {
        return Err(TransportError::MissingRemoteKey);
    }
    let raw_pk = extract_mldsa87_raw_pk_from_spki(peer_certs[0].as_ref())
        .map_err(|_| TransportError::MissingRemoteKey)?;
    let remote_peer_id =
        PeerId::from_mldsa87_pubkey(&raw_pk).map_err(|_| TransportError::MissingRemoteKey)?;

    Ok(NegotiatedSessionInfo {
        profile_id: PROFILE_TRANSPORT_TLS13_SECP384R1MLKEM1024_MLDSA87_V2,
        tls_version: "TLSv1.3".to_string(),
        cipher_suite: "TLS13_AES_256_GCM_SHA384".to_string(),
        key_exchange_group: "SecP384r1MLKEM1024".to_string(),
        peer_signature_scheme: "ML-DSA-87".to_string(),
        alpn: String::from_utf8_lossy(&expected_alpn).to_string(),
        service: bind.service,
        remote_peer_id,
    })
}

/// Global bounded handshake gate preventing pre-auth CPU/memory exhaustion.
fn handshake_gate() -> &'static Semaphore {
    static GATE: std::sync::OnceLock<Semaphore> = std::sync::OnceLock::new();
    GATE.get_or_init(|| Semaphore::new(MAX_CONCURRENT_HANDSHAKES))
}

/// Authenticated PQ TLS 1.3 transport carrying bounded P2P envelopes or Stratum app frames.
pub struct PqTlsTransport {
    stream: TlsStream<TcpStream>,
    session_info: NegotiatedSessionInfo,
}

/// Split read half of an authenticated PQ TLS 1.3 session.
pub struct PqTlsReader {
    stream: ReadHalf<TlsStream<TcpStream>>,
    remote_peer_id: PeerId,
}

/// Split write half of an authenticated PQ TLS 1.3 session.
pub struct PqTlsWriter {
    stream: WriteHalf<TlsStream<TcpStream>>,
    remote_peer_id: PeerId,
}

impl PqTlsTransport {
    /// Outbound PQ TLS 1.3 handshake with explicit service/chain/genesis binding and peer policy.
    pub async fn connect_with_policy(
        stream: TcpStream,
        identity: &NodeIdentity,
        bind: &TransportBindContext,
        policy: PeerAuthPolicy,
    ) -> Result<Self, TransportError> {
        stream.set_nodelay(true)?;
        let _permit = handshake_gate()
            .try_acquire()
            .map_err(|_| TransportError::HandshakeLimitReached)?;
        let cfg = build_client_config(identity, bind, policy)?;
        let connector = TlsConnector::from(cfg);
        let server_name =
            ServerName::try_from("upow-peer.invalid").map_err(|e| TransportError::Tls(e.to_string()))?;
        let tls_stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(server_name, stream))
            .await
            .map_err(|_| TransportError::Timeout("tls_connect_handshake"))?
            .map_err(|e| TransportError::Tls(e.to_string()))?;
        let session_info = validate_negotiated_connection(tls_stream.get_ref().1, bind)?;
        Ok(Self {
            stream: TlsStream::Client(tls_stream),
            session_info,
        })
    }

    /// Inbound PQ TLS 1.3 handshake with explicit service/chain/genesis binding and peer policy.
    pub async fn accept_with_policy(
        stream: TcpStream,
        identity: &NodeIdentity,
        bind: &TransportBindContext,
        policy: PeerAuthPolicy,
    ) -> Result<Self, TransportError> {
        stream.set_nodelay(true)?;
        let _permit = handshake_gate()
            .try_acquire()
            .map_err(|_| TransportError::HandshakeLimitReached)?;
        let cfg = build_server_config(identity, bind, policy)?;
        let acceptor = TlsAcceptor::from(cfg);
        let tls_stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream))
            .await
            .map_err(|_| TransportError::Timeout("tls_accept_handshake"))?
            .map_err(|e| TransportError::Tls(e.to_string()))?;
        let session_info = validate_negotiated_connection(tls_stream.get_ref().1, bind)?;
        Ok(Self {
            stream: TlsStream::Server(tls_stream),
            session_info,
        })
    }

    pub async fn connect(
        stream: TcpStream,
        identity: &NodeIdentity,
        bind: &TransportBindContext,
    ) -> Result<Self, TransportError> {
        Self::connect_with_policy(stream, identity, bind, PeerAuthPolicy::default()).await
    }

    pub async fn accept(
        stream: TcpStream,
        identity: &NodeIdentity,
        bind: &TransportBindContext,
    ) -> Result<Self, TransportError> {
        Self::accept_with_policy(stream, identity, bind, PeerAuthPolicy::default()).await
    }

    pub fn remote_peer_id(&self) -> PeerId {
        self.session_info.remote_peer_id
    }

    pub fn session_info(&self) -> &NegotiatedSessionInfo {
        &self.session_info
    }

    pub fn into_split(self) -> (PqTlsReader, PqTlsWriter) {
        let remote_peer_id = self.session_info.remote_peer_id;
        let (r, w) = tokio::io::split(self.stream);
        (
            PqTlsReader {
                stream: r,
                remote_peer_id,
            },
            PqTlsWriter {
                stream: w,
                remote_peer_id,
            },
        )
    }

    pub async fn send_envelope(&mut self, env: &Envelope) -> Result<(), TransportError> {
        let bytes = env.encode()?;
        let timeout = if bytes.len() > 65_536 {
            BODY_MSG_TIMEOUT
        } else {
            SMALL_MSG_TIMEOUT
        };
        tokio::time::timeout(timeout, async {
            self.stream.write_all(&bytes).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| TransportError::Timeout("send_envelope"))??;
        Ok(())
    }

    pub async fn recv_envelope(&mut self, first_byte_timeout: Duration) -> Result<Envelope, TransportError> {
        let mut hdr = [0u8; ENVELOPE_HEADER_LEN];
        read_exact_with_timeout(&mut self.stream, &mut hdr, first_byte_timeout, "recv_envelope_hdr").await?;
        let (_kind, _req_id, payload_len) = decode_envelope_header(&hdr)?;
        let mut full = Vec::with_capacity(ENVELOPE_HEADER_LEN + payload_len);
        full.extend_from_slice(&hdr);
        if payload_len > 0 {
            full.resize(ENVELOPE_HEADER_LEN + payload_len, 0);
            let body_timeout = if payload_len > 65_536 {
                BODY_MSG_TIMEOUT
            } else {
                SMALL_MSG_TIMEOUT
            };
            read_exact_with_timeout(
                &mut self.stream,
                &mut full[ENVELOPE_HEADER_LEN..],
                body_timeout,
                "recv_envelope_body",
            )
            .await?;
        }
        Ok(Envelope::decode(&full)?)
    }

    pub async fn send_app_frame(&mut self, payload: &[u8]) -> Result<(), TransportError> {
        if payload.is_empty() || payload.len() > MAX_APP_FRAME_BYTES {
            return Err(TransportError::OversizedFrame(payload.len()));
        }
        let len_bytes = (payload.len() as u32).to_le_bytes();
        tokio::time::timeout(SMALL_MSG_TIMEOUT, async {
            self.stream.write_all(&len_bytes).await?;
            self.stream.write_all(payload).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| TransportError::Timeout("send_app_frame"))??;
        Ok(())
    }

    pub async fn recv_app_frame(
        &mut self,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        let cap = max_len.min(MAX_APP_FRAME_BYTES);
        let mut len_buf = [0u8; 4];
        read_exact_with_timeout(&mut self.stream, &mut len_buf, timeout, "recv_app_frame_len").await?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > cap {
            return Err(TransportError::OversizedFrame(len));
        }
        let mut buf = vec![0u8; len];
        read_exact_with_timeout(&mut self.stream, &mut buf, SMALL_MSG_TIMEOUT, "recv_app_frame_body").await?;
        Ok(buf)
    }
}

impl PqTlsReader {
    pub fn remote_peer_id(&self) -> PeerId {
        self.remote_peer_id
    }

    pub async fn recv_envelope(&mut self, first_byte_timeout: Duration) -> Result<Envelope, TransportError> {
        let mut hdr = [0u8; ENVELOPE_HEADER_LEN];
        read_exact_with_timeout(&mut self.stream, &mut hdr, first_byte_timeout, "recv_envelope_hdr").await?;
        let (_kind, _req_id, payload_len) = decode_envelope_header(&hdr)?;
        let mut full = Vec::with_capacity(ENVELOPE_HEADER_LEN + payload_len);
        full.extend_from_slice(&hdr);
        if payload_len > 0 {
            full.resize(ENVELOPE_HEADER_LEN + payload_len, 0);
            let body_timeout = if payload_len > 65_536 {
                BODY_MSG_TIMEOUT
            } else {
                SMALL_MSG_TIMEOUT
            };
            read_exact_with_timeout(
                &mut self.stream,
                &mut full[ENVELOPE_HEADER_LEN..],
                body_timeout,
                "recv_envelope_body",
            )
            .await?;
        }
        Ok(Envelope::decode(&full)?)
    }

    pub async fn recv_app_frame(
        &mut self,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        let cap = max_len.min(MAX_APP_FRAME_BYTES);
        let mut len_buf = [0u8; 4];
        read_exact_with_timeout(&mut self.stream, &mut len_buf, timeout, "recv_app_frame_len").await?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > cap {
            return Err(TransportError::OversizedFrame(len));
        }
        let mut buf = vec![0u8; len];
        read_exact_with_timeout(&mut self.stream, &mut buf, SMALL_MSG_TIMEOUT, "recv_app_frame_body").await?;
        Ok(buf)
    }
}

impl PqTlsWriter {
    pub fn remote_peer_id(&self) -> PeerId {
        self.remote_peer_id
    }

    pub async fn send_envelope(&mut self, env: &Envelope) -> Result<(), TransportError> {
        let bytes = env.encode()?;
        let timeout = if bytes.len() > 65_536 {
            BODY_MSG_TIMEOUT
        } else {
            SMALL_MSG_TIMEOUT
        };
        tokio::time::timeout(timeout, async {
            self.stream.write_all(&bytes).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| TransportError::Timeout("send_envelope"))??;
        Ok(())
    }

    pub async fn send_app_frame(&mut self, payload: &[u8]) -> Result<(), TransportError> {
        if payload.is_empty() || payload.len() > MAX_APP_FRAME_BYTES {
            return Err(TransportError::OversizedFrame(payload.len()));
        }
        let len_bytes = (payload.len() as u32).to_le_bytes();
        tokio::time::timeout(SMALL_MSG_TIMEOUT, async {
            self.stream.write_all(&len_bytes).await?;
            self.stream.write_all(payload).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| TransportError::Timeout("send_app_frame"))??;
        Ok(())
    }

    pub async fn shutdown(&mut self) -> Result<(), TransportError> {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.stream.shutdown()).await;
        Ok(())
    }
}

async fn read_exact_with_timeout<R: AsyncReadExt + Unpin>(
    r: &mut R,
    buf: &mut [u8],
    timeout: Duration,
    label: &'static str,
) -> Result<(), TransportError> {
    tokio::time::timeout(timeout, r.read_exact(buf))
        .await
        .map_err(|_| TransportError::Timeout(label))?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                TransportError::Eof
            } else {
                TransportError::Io(e)
            }
        })?;
    Ok(())
}
