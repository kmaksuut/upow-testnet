//! Canonical binary P2P wire envelope (`UPW1`, `see codec below`).
//! Network envelopes are strictly separate from consensus hashing.
//! Every length is validated BEFORE allocating payload buffers.

use thiserror::Error;
use upow_primitives::{
    BlockHeader, ByteReader, ByteWriter, Hash256, Hash384, HEADER_ENCODED_LEN, MAX_BLOCK_BYTES,
    MAX_TX_FRAME_BYTES, U512,
};

pub const P2P_MAGIC: &[u8; 4] = if upow_primitives::PUBLIC_TESTNET { b"UPT1" } else { b"UPW1" };
pub const P2P_PROTOCOL_VERSION: u16 = 1;
pub const ENVELOPE_HEADER_LEN: usize = 4 + 1 + 8 + 4; // 17 B

pub const SERVICE_ARCHIVE: u64 = 1 << 0;
pub const SERVICE_PRUNED: u64 = 1 << 1;
pub const SERVICE_TX_RELAY: u64 = 1 << 2;

// Strict per-message payload byte caps (Phase 8.4B / B2)
pub const MAX_HELLO_BYTES: usize = 1024;
pub const MAX_PING_BYTES: usize = 128;
pub const MAX_LOCATOR_IDS: usize = 64;
pub const MAX_GET_HEADERS_BYTES: usize = 4 + MAX_LOCATOR_IDS * 48 + 48; // 3124 B
pub const MAX_HEADERS_PER_MSG: usize = 64;
pub const MAX_HEADERS_BYTES: usize = 4 + MAX_HEADERS_PER_MSG * HEADER_ENCODED_LEN; // 14980 B
pub const MAX_GET_BLOCK_BYTES: usize = 256;
pub const MAX_BLOCK_MSG_BYTES: usize = MAX_BLOCK_BYTES + 64;
pub const MAX_INV_IDS: usize = 128;
pub const MAX_INV_BYTES: usize = 4 + MAX_INV_IDS * 97; // 12420 B
pub const MAX_TX_MSG_BYTES: usize = MAX_TX_FRAME_BYTES + 64;
pub const MAX_STATUS_MSG_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MsgKind {
    Hello = 0x01,
    Ping = 0x02,
    Pong = 0x03,
    GetHeaders = 0x04,
    Headers = 0x05,
    GetBlock = 0x06,
    Block = 0x07,
    InvTx = 0x08,
    GetTx = 0x09,
    Tx = 0x0a,
    NotFound = 0x0b,
    Reject = 0x0c,
}

impl MsgKind {
    pub fn from_u8(v: u8) -> Result<Self, NetWireError> {
        match v {
            0x01 => Ok(MsgKind::Hello),
            0x02 => Ok(MsgKind::Ping),
            0x03 => Ok(MsgKind::Pong),
            0x04 => Ok(MsgKind::GetHeaders),
            0x05 => Ok(MsgKind::Headers),
            0x06 => Ok(MsgKind::GetBlock),
            0x07 => Ok(MsgKind::Block),
            0x08 => Ok(MsgKind::InvTx),
            0x09 => Ok(MsgKind::GetTx),
            0x0a => Ok(MsgKind::Tx),
            0x0b => Ok(MsgKind::NotFound),
            0x0c => Ok(MsgKind::Reject),
            other => Err(NetWireError::UnknownMsgKind(other)),
        }
    }

    pub fn max_payload_bytes(self) -> usize {
        match self {
            MsgKind::Hello => MAX_HELLO_BYTES,
            MsgKind::Ping | MsgKind::Pong => MAX_PING_BYTES,
            MsgKind::GetHeaders => MAX_GET_HEADERS_BYTES,
            MsgKind::Headers => MAX_HEADERS_BYTES,
            MsgKind::GetBlock => MAX_GET_BLOCK_BYTES,
            MsgKind::Block => MAX_BLOCK_MSG_BYTES,
            MsgKind::InvTx | MsgKind::GetTx => MAX_INV_BYTES,
            MsgKind::Tx => MAX_TX_MSG_BYTES,
            MsgKind::NotFound | MsgKind::Reject => MAX_STATUS_MSG_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NotFoundReason {
    Unknown = 0x01,
    Pruned = 0x02,
    Busy = 0x03,
}

impl NotFoundReason {
    pub fn from_u8(v: u8) -> Result<Self, NetWireError> {
        match v {
            0x01 => Ok(NotFoundReason::Unknown),
            0x02 => Ok(NotFoundReason::Pruned),
            0x03 => Ok(NotFoundReason::Busy),
            other => Err(NetWireError::InvalidEnum("NotFoundReason", other)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RejectCode {
    Malformed = 0x01,
    WrongNetwork = 0x02,
    UnsupportedVersion = 0x03,
    InvalidConsensus = 0x04,
    PolicyRejected = 0x05,
    RateLimited = 0x06,
}

impl RejectCode {
    pub fn from_u8(v: u8) -> Result<Self, NetWireError> {
        match v {
            0x01 => Ok(RejectCode::Malformed),
            0x02 => Ok(RejectCode::WrongNetwork),
            0x03 => Ok(RejectCode::UnsupportedVersion),
            0x04 => Ok(RejectCode::InvalidConsensus),
            0x05 => Ok(RejectCode::PolicyRejected),
            0x06 => Ok(RejectCode::RateLimited),
            other => Err(NetWireError::InvalidEnum("RejectCode", other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelloMsg {
    pub protocol_version: u16,
    pub chain_id: Hash256,
    pub genesis_id: Hash384,
    pub services: u64,
    pub tip_id: Hash384,
    pub tip_height: u64,
    pub tip_work: U512,
    pub pruned_below_height: u64,
    pub nonce: u64,
    pub unix_time_advisory: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetMessage {
    Hello(HelloMsg),
    Ping(u64),
    Pong(u64),
    GetHeaders {
        locator: Vec<Hash384>,
        stop_id: Hash384,
    },
    Headers(Vec<BlockHeader>),
    GetBlock(Hash384),
    Block {
        block_id: Hash384,
        raw_block: Vec<u8>,
    },
    InvTx(Vec<(Hash384, Hash384)>), // (txid, witness_id)
    GetTx(Vec<Hash384>),
    Tx {
        txid: Hash384,
        raw_tx_framed: Vec<u8>,
    },
    NotFound {
        reason: NotFoundReason,
        id: Hash384,
        retry_after_ms: u32,
    },
    Reject {
        code: RejectCode,
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub req_id: u64,
    pub msg: NetMessage,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum NetWireError {
    #[error("bad P2P magic")]
    BadMagic,
    #[error("unknown P2P message kind: 0x{0:02x}")]
    UnknownMsgKind(u8),
    #[error("payload exceeds cap for {0:?}: {1} > {2}")]
    PayloadTooLarge(MsgKind, usize, usize),
    #[error("count out of range for {0}: {1} > {2}")]
    CountOutOfRange(&'static str, usize, usize),
    #[error("invalid enum {0}: 0x{1:02x}")]
    InvalidEnum(&'static str, u8),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("trailing bytes ({0})")]
    TrailingBytes(usize),
}

impl NetMessage {
    pub fn kind(&self) -> MsgKind {
        match self {
            NetMessage::Hello(_) => MsgKind::Hello,
            NetMessage::Ping(_) => MsgKind::Ping,
            NetMessage::Pong(_) => MsgKind::Pong,
            NetMessage::GetHeaders { .. } => MsgKind::GetHeaders,
            NetMessage::Headers(_) => MsgKind::Headers,
            NetMessage::GetBlock(_) => MsgKind::GetBlock,
            NetMessage::Block { .. } => MsgKind::Block,
            NetMessage::InvTx(_) => MsgKind::InvTx,
            NetMessage::GetTx(_) => MsgKind::GetTx,
            NetMessage::Tx { .. } => MsgKind::Tx,
            NetMessage::NotFound { .. } => MsgKind::NotFound,
            NetMessage::Reject { .. } => MsgKind::Reject,
        }
    }

    pub fn encode_payload(&self) -> Result<Vec<u8>, NetWireError> {
        let kind = self.kind();
        let mut w = ByteWriter::new();
        match self {
            NetMessage::Hello(h) => {
                w.write_u16_le(h.protocol_version);
                w.write_bytes(&h.chain_id.0);
                w.write_bytes(&h.genesis_id.0);
                w.write_u64_le(h.services);
                w.write_bytes(&h.tip_id.0);
                w.write_u64_le(h.tip_height);
                w.write_bytes(&h.tip_work.to_be_bytes_64());
                w.write_u64_le(h.pruned_below_height);
                w.write_u64_le(h.nonce);
                w.write_u64_le(h.unix_time_advisory);
            }
            NetMessage::Ping(tok) | NetMessage::Pong(tok) => {
                w.write_u64_le(*tok);
            }
            NetMessage::GetHeaders { locator, stop_id } => {
                if locator.len() > MAX_LOCATOR_IDS {
                    return Err(NetWireError::CountOutOfRange(
                        "locator",
                        locator.len(),
                        MAX_LOCATOR_IDS,
                    ));
                }
                w.write_u32_le(locator.len() as u32);
                for id in locator {
                    w.write_bytes(&id.0);
                }
                w.write_bytes(&stop_id.0);
            }
            NetMessage::Headers(headers) => {
                if headers.len() > MAX_HEADERS_PER_MSG {
                    return Err(NetWireError::CountOutOfRange(
                        "headers",
                        headers.len(),
                        MAX_HEADERS_PER_MSG,
                    ));
                }
                w.write_u32_le(headers.len() as u32);
                for h in headers {
                    let raw = h
                        .encode_checked()
                        .map_err(|e| NetWireError::Codec(e.to_string()))?;
                    w.write_bytes(&raw);
                }
            }
            NetMessage::GetBlock(bid) => {
                w.write_bytes(&bid.0);
            }
            NetMessage::Block {
                block_id,
                raw_block,
            } => {
                if raw_block.len() > MAX_BLOCK_BYTES {
                    return Err(NetWireError::PayloadTooLarge(
                        kind,
                        raw_block.len(),
                        MAX_BLOCK_BYTES,
                    ));
                }
                w.write_bytes(&block_id.0);
                w.write_frame(raw_block);
            }
            NetMessage::InvTx(items) => {
                if items.len() > MAX_INV_IDS {
                    return Err(NetWireError::CountOutOfRange(
                        "inv_tx",
                        items.len(),
                        MAX_INV_IDS,
                    ));
                }
                w.write_u32_le(items.len() as u32);
                for (tid, wid) in items {
                    w.write_bytes(&tid.0);
                    w.write_bytes(&wid.0);
                }
            }
            NetMessage::GetTx(ids) => {
                if ids.len() > MAX_INV_IDS {
                    return Err(NetWireError::CountOutOfRange(
                        "get_tx",
                        ids.len(),
                        MAX_INV_IDS,
                    ));
                }
                w.write_u32_le(ids.len() as u32);
                for tid in ids {
                    w.write_bytes(&tid.0);
                }
            }
            NetMessage::Tx {
                txid,
                raw_tx_framed,
            } => {
                if raw_tx_framed.len() > MAX_TX_FRAME_BYTES {
                    return Err(NetWireError::PayloadTooLarge(
                        kind,
                        raw_tx_framed.len(),
                        MAX_TX_FRAME_BYTES,
                    ));
                }
                w.write_bytes(&txid.0);
                w.write_frame(raw_tx_framed);
            }
            NetMessage::NotFound {
                reason,
                id,
                retry_after_ms,
            } => {
                w.write_u8(*reason as u8);
                w.write_bytes(&id.0);
                w.write_u32_le(*retry_after_ms);
            }
            NetMessage::Reject { code, detail } => {
                let bytes = detail.as_bytes();
                let trunc = bytes.len().min(180);
                w.write_u8(*code as u8);
                w.write_u16_le(trunc as u16);
                w.write_bytes(&bytes[..trunc]);
            }
        }
        let out = w.into_vec();
        let max = kind.max_payload_bytes();
        if out.len() > max {
            return Err(NetWireError::PayloadTooLarge(kind, out.len(), max));
        }
        Ok(out)
    }

    pub fn decode_payload(kind: MsgKind, payload: &[u8]) -> Result<Self, NetWireError> {
        let max = kind.max_payload_bytes();
        if payload.len() > max {
            return Err(NetWireError::PayloadTooLarge(kind, payload.len(), max));
        }
        let mut r = ByteReader::new(payload);
        let msg = match kind {
            MsgKind::Hello => NetMessage::Hello(HelloMsg {
                protocol_version: r.read_u16_le().map_err(c_err)?,
                chain_id: Hash256(r.read_array::<32>().map_err(c_err)?),
                genesis_id: Hash384(r.read_array::<48>().map_err(c_err)?),
                services: r.read_u64_le().map_err(c_err)?,
                tip_id: Hash384(r.read_array::<48>().map_err(c_err)?),
                tip_height: r.read_u64_le().map_err(c_err)?,
                tip_work: U512::from_be_bytes_64(&r.read_array::<64>().map_err(c_err)?),
                pruned_below_height: r.read_u64_le().map_err(c_err)?,
                nonce: r.read_u64_le().map_err(c_err)?,
                unix_time_advisory: r.read_u64_le().map_err(c_err)?,
            }),
            MsgKind::Ping => NetMessage::Ping(r.read_u64_le().map_err(c_err)?),
            MsgKind::Pong => NetMessage::Pong(r.read_u64_le().map_err(c_err)?),
            MsgKind::GetHeaders => {
                let cnt = r.read_u32_le().map_err(c_err)? as usize;
                if cnt > MAX_LOCATOR_IDS {
                    return Err(NetWireError::CountOutOfRange(
                        "locator",
                        cnt,
                        MAX_LOCATOR_IDS,
                    ));
                }
                if r.remaining() < cnt.saturating_mul(48).saturating_add(48) {
                    return Err(NetWireError::Codec("truncated GetHeaders".into()));
                }
                let mut locator = Vec::with_capacity(cnt);
                for _ in 0..cnt {
                    locator.push(Hash384(r.read_array::<48>().map_err(c_err)?));
                }
                let stop_id = Hash384(r.read_array::<48>().map_err(c_err)?);
                NetMessage::GetHeaders { locator, stop_id }
            }
            MsgKind::Headers => {
                let cnt = r.read_u32_le().map_err(c_err)? as usize;
                if cnt > MAX_HEADERS_PER_MSG {
                    return Err(NetWireError::CountOutOfRange(
                        "headers",
                        cnt,
                        MAX_HEADERS_PER_MSG,
                    ));
                }
                if r.remaining() < cnt.saturating_mul(HEADER_ENCODED_LEN) {
                    return Err(NetWireError::Codec("truncated Headers".into()));
                }
                let mut headers = Vec::with_capacity(cnt);
                for _ in 0..cnt {
                    let s = r.read_slice(HEADER_ENCODED_LEN).map_err(c_err)?;
                    headers.push(BlockHeader::decode(s).map_err(c_err)?);
                }
                NetMessage::Headers(headers)
            }
            MsgKind::GetBlock => {
                NetMessage::GetBlock(Hash384(r.read_array::<48>().map_err(c_err)?))
            }
            MsgKind::Block => {
                let block_id = Hash384(r.read_array::<48>().map_err(c_err)?);
                let raw_block = r.read_frame(MAX_BLOCK_BYTES).map_err(c_err)?.to_vec();
                NetMessage::Block {
                    block_id,
                    raw_block,
                }
            }
            MsgKind::InvTx => {
                let cnt = r.read_u32_le().map_err(c_err)? as usize;
                if cnt > MAX_INV_IDS {
                    return Err(NetWireError::CountOutOfRange("inv_tx", cnt, MAX_INV_IDS));
                }
                if r.remaining() < cnt.saturating_mul(96) {
                    return Err(NetWireError::Codec("truncated InvTx".into()));
                }
                let mut items = Vec::with_capacity(cnt);
                for _ in 0..cnt {
                    let tid = Hash384(r.read_array::<48>().map_err(c_err)?);
                    let wid = Hash384(r.read_array::<48>().map_err(c_err)?);
                    items.push((tid, wid));
                }
                NetMessage::InvTx(items)
            }
            MsgKind::GetTx => {
                let cnt = r.read_u32_le().map_err(c_err)? as usize;
                if cnt > MAX_INV_IDS {
                    return Err(NetWireError::CountOutOfRange("get_tx", cnt, MAX_INV_IDS));
                }
                if r.remaining() < cnt.saturating_mul(48) {
                    return Err(NetWireError::Codec("truncated GetTx".into()));
                }
                let mut ids = Vec::with_capacity(cnt);
                for _ in 0..cnt {
                    ids.push(Hash384(r.read_array::<48>().map_err(c_err)?));
                }
                NetMessage::GetTx(ids)
            }
            MsgKind::Tx => {
                let txid = Hash384(r.read_array::<48>().map_err(c_err)?);
                let raw_tx_framed = r.read_frame(MAX_TX_FRAME_BYTES).map_err(c_err)?.to_vec();
                NetMessage::Tx {
                    txid,
                    raw_tx_framed,
                }
            }
            MsgKind::NotFound => NetMessage::NotFound {
                reason: NotFoundReason::from_u8(r.read_u8().map_err(c_err)?)?,
                id: Hash384(r.read_array::<48>().map_err(c_err)?),
                retry_after_ms: r.read_u32_le().map_err(c_err)?,
            },
            MsgKind::Reject => {
                let code = RejectCode::from_u8(r.read_u8().map_err(c_err)?)?;
                let dlen = usize::from(r.read_u16_le().map_err(c_err)?);
                let dbytes = r.read_slice(dlen).map_err(c_err)?;
                let detail = String::from_utf8(dbytes.to_vec())
                    .map_err(|_| NetWireError::Codec("non-utf8 reject detail".into()))?;
                NetMessage::Reject { code, detail }
            }
        };
        if r.remaining() != 0 {
            return Err(NetWireError::TrailingBytes(r.remaining()));
        }
        Ok(msg)
    }
}

pub fn decode_envelope_header(
    hdr: &[u8; ENVELOPE_HEADER_LEN],
) -> Result<(MsgKind, u64, usize), NetWireError> {
    if &hdr[0..4] != P2P_MAGIC {
        return Err(NetWireError::BadMagic);
    }
    let kind = MsgKind::from_u8(hdr[4])?;
    let req_id = u64::from_le_bytes(hdr[5..13].try_into().unwrap());
    let len = u32::from_le_bytes(hdr[13..17].try_into().unwrap()) as usize;
    let max = kind.max_payload_bytes();
    if len > max {
        return Err(NetWireError::PayloadTooLarge(kind, len, max));
    }
    Ok((kind, req_id, len))
}

impl Envelope {
    pub fn encode(&self) -> Result<Vec<u8>, NetWireError> {
        let payload = self.msg.encode_payload()?;
        let mut out = Vec::with_capacity(ENVELOPE_HEADER_LEN + payload.len());
        out.extend_from_slice(P2P_MAGIC);
        out.push(self.msg.kind() as u8);
        out.extend_from_slice(&self.req_id.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, NetWireError> {
        if bytes.len() < ENVELOPE_HEADER_LEN {
            return Err(NetWireError::Codec("truncated envelope header".into()));
        }
        let hdr: [u8; ENVELOPE_HEADER_LEN] = bytes[..ENVELOPE_HEADER_LEN].try_into().unwrap();
        let (kind, req_id, len) = decode_envelope_header(&hdr)?;
        let body = &bytes[ENVELOPE_HEADER_LEN..];
        if body.len() != len {
            return if body.len() < len {
                Err(NetWireError::Codec("truncated envelope payload".into()))
            } else {
                Err(NetWireError::TrailingBytes(body.len() - len))
            };
        }
        let msg = NetMessage::decode_payload(kind, body)?;
        Ok(Self { req_id, msg })
    }
}

fn c_err(e: upow_primitives::CodecError) -> NetWireError {
    NetWireError::Codec(e.to_string())
}
