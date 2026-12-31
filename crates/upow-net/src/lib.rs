#![forbid(unsafe_code)]

//! Bounded P2P wire codec, PQ TLS 1.3 transport (SecP384r1MLKEM1024 + mutual ML-DSA-87), and peer management (`UPT2`).

pub mod identity;
pub mod peer;
pub mod transport;
pub mod wire;

pub use identity::{
    extract_mldsa87_raw_pk_from_spki, mldsa87_raw_pk_to_spki_der, IdentityError, NodeIdentity,
    PeerId, LEGACY_NOISE_KEY_FILE_LEN, MLDSA87_RAW_PK_LEN, MLDSA87_SPKI_LEN, NOISE_PARAMS,
    PEER_IDENTITY_FORMAT_VERSION, PEER_IDENTITY_PROFILE_ID, PEER_ID_DOMAIN_V2,
};
pub use peer::{AbuseKind, AdmissionError, ChainEvidenceKind, PeerLimits, PeerObservation, PeerRegistry};
pub use transport::{
    pq_crypto_provider, NegotiatedSessionInfo, PeerAuthPolicy, PqTlsReader, PqTlsTransport,
    PqTlsWriter, TransportBindContext, TransportError, TransportService, BODY_MSG_TIMEOUT,
    HANDSHAKE_TIMEOUT, IDLE_TIMEOUT, MAX_APP_FRAME_BYTES, MAX_CONCURRENT_HANDSHAKES,
    SMALL_MSG_TIMEOUT,
};
pub use wire::{
    decode_envelope_header, Envelope, HelloMsg, MsgKind, NetMessage, NetWireError, NotFoundReason,
    RejectCode, ENVELOPE_HEADER_LEN, MAX_BLOCK_MSG_BYTES, MAX_GET_HEADERS_BYTES, MAX_HEADERS_BYTES,
    MAX_HEADERS_PER_MSG, MAX_HELLO_BYTES, MAX_INV_IDS, MAX_LOCATOR_IDS, MAX_TX_MSG_BYTES,
    P2P_MAGIC, P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE, SERVICE_PRUNED, SERVICE_TX_RELAY,
};
