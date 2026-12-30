#![forbid(unsafe_code)]

//! Bounded P2P wire codec, Noise_XX TCP transport, and peer management (`UPW1`).

pub mod identity;
pub mod peer;
pub mod transport;
pub mod wire;

pub use identity::{IdentityError, NodeIdentity, PeerId, NOISE_PARAMS};
pub use peer::{AbuseKind, AdmissionError, ChainEvidenceKind, PeerLimits, PeerObservation, PeerRegistry};
pub use transport::{
    NoiseReader, NoiseTransport, NoiseWriter, TransportError, BODY_MSG_TIMEOUT, HANDSHAKE_TIMEOUT,
    IDLE_TIMEOUT, MAX_APP_FRAME_BYTES, SMALL_MSG_TIMEOUT,
};
pub use wire::{
    decode_envelope_header, Envelope, HelloMsg, MsgKind, NetMessage, NetWireError, NotFoundReason,
    RejectCode, ENVELOPE_HEADER_LEN, MAX_BLOCK_MSG_BYTES, MAX_GET_HEADERS_BYTES, MAX_HEADERS_BYTES,
    MAX_HEADERS_PER_MSG, MAX_HELLO_BYTES, MAX_INV_IDS, MAX_LOCATOR_IDS, MAX_TX_MSG_BYTES,
    P2P_MAGIC, P2P_PROTOCOL_VERSION, SERVICE_ARCHIVE, SERVICE_PRUNED, SERVICE_TX_RELAY,
};
