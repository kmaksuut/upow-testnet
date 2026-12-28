//! Authenticated Noise_XX encrypted TCP framing with strict per-message bounds,
//! handshake deadline (10 s), small/body deadlines (10 s / 60 s), and idle timeout (120 s).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use crate::identity::{NodeIdentity, PeerId, NOISE_PARAMS};
use crate::wire::{
    decode_envelope_header, Envelope, NetMessage, NetWireError, ENVELOPE_HEADER_LEN,
};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const SMALL_MSG_TIMEOUT: Duration = Duration::from_secs(10);
pub const BODY_MSG_TIMEOUT: Duration = Duration::from_secs(60);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

const MAX_NOISE_FRAME: usize = 65_535;
const MAX_NOISE_PLAINTEXT: usize = 65_000;
/// Maximum length-prefixed application payload carried over a Noise_XX stream (e.g. Stratum v2).
pub const MAX_APP_FRAME_BYTES: usize = 256 * 1024;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("noise error: {0}")]
    Noise(String),
    #[error("wire error: {0}")]
    Wire(#[from] NetWireError),
    #[error("timeout during {0}")]
    Timeout(&'static str),
    #[error("unexpected EOF")]
    Eof,
    #[error("oversized noise frame: {0}")]
    OversizedNoiseFrame(usize),
    #[error("missing remote static key after Noise_XX handshake")]
    MissingRemoteKey,
}

pub struct NoiseTransport {
    stream: TcpStream,
    noise: snow::TransportState,
    remote_peer_id: PeerId,
    read_buf: VecDeque<u8>,
}

impl NoiseTransport {
    pub async fn connect(
        mut stream: TcpStream,
        identity: &NodeIdentity,
    ) -> Result<Self, TransportError> {
        stream.set_nodelay(true)?;
        let params: snow::params::NoiseParams = NOISE_PARAMS
            .parse()
            .map_err(|e: snow::Error| TransportError::Noise(e.to_string()))?;
        let mut hs = snow::Builder::new(params)
            .local_private_key(identity.private_key())
            .map_err(|e| TransportError::Noise(e.to_string()))?
            .build_initiator()
            .map_err(|e| TransportError::Noise(e.to_string()))?;

        let mut tx = vec![0u8; MAX_NOISE_FRAME];
        let mut rx = vec![0u8; MAX_NOISE_FRAME];

        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            // -> e
            let len = hs.write_message(&[], &mut tx).map_err(n_err)?;
            write_raw_frame(&mut stream, &tx[..len]).await?;
            // <- e, ee, s, es
            let n = read_raw_frame(&mut stream, &mut rx).await?;
            hs.read_message(&rx[..n], &mut tx).map_err(n_err)?;
            // -> s, se
            let len = hs.write_message(&[], &mut tx).map_err(n_err)?;
            write_raw_frame(&mut stream, &tx[..len]).await?;
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("noise_handshake_initiator"))??;

        let remote_pk = hs
            .get_remote_static()
            .ok_or(TransportError::MissingRemoteKey)?;
        let remote_peer_id = PeerId::from_noise_pubkey(remote_pk);
        let noise = hs.into_transport_mode().map_err(n_err)?;
        Ok(Self {
            stream,
            noise,
            remote_peer_id,
            read_buf: VecDeque::new(),
        })
    }

    pub async fn accept(
        mut stream: TcpStream,
        identity: &NodeIdentity,
    ) -> Result<Self, TransportError> {
        stream.set_nodelay(true)?;
        let params: snow::params::NoiseParams = NOISE_PARAMS
            .parse()
            .map_err(|e: snow::Error| TransportError::Noise(e.to_string()))?;
        let mut hs = snow::Builder::new(params)
            .local_private_key(identity.private_key())
            .map_err(|e| TransportError::Noise(e.to_string()))?
            .build_responder()
            .map_err(|e| TransportError::Noise(e.to_string()))?;

        let mut tx = vec![0u8; MAX_NOISE_FRAME];
        let mut rx = vec![0u8; MAX_NOISE_FRAME];

        tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            // <- e
            let n = read_raw_frame(&mut stream, &mut rx).await?;
            hs.read_message(&rx[..n], &mut tx).map_err(n_err)?;
            // -> e, ee, s, es
            let len = hs.write_message(&[], &mut tx).map_err(n_err)?;
            write_raw_frame(&mut stream, &tx[..len]).await?;
            // <- s, se
            let n = read_raw_frame(&mut stream, &mut rx).await?;
            hs.read_message(&rx[..n], &mut tx).map_err(n_err)?;
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("noise_handshake_responder"))??;

        let remote_pk = hs
            .get_remote_static()
            .ok_or(TransportError::MissingRemoteKey)?;
        let remote_peer_id = PeerId::from_noise_pubkey(remote_pk);
        let noise = hs.into_transport_mode().map_err(n_err)?;
        Ok(Self {
            stream,
            noise,
            remote_peer_id,
            read_buf: VecDeque::new(),
        })
    }

    pub async fn send_app_frame(&mut self, payload: &[u8]) -> Result<(), TransportError> {
        if payload.len() > MAX_APP_FRAME_BYTES {
            return Err(TransportError::OversizedNoiseFrame(payload.len()));
        }
        let mut framed = Vec::with_capacity(4 + payload.len());
        framed.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        framed.extend_from_slice(payload);
        let mut enc_buf = vec![0u8; MAX_NOISE_FRAME];
        tokio::time::timeout(SMALL_MSG_TIMEOUT, async {
            for chunk in framed.chunks(MAX_NOISE_PLAINTEXT) {
                let n = self
                    .noise
                    .write_message(chunk, &mut enc_buf)
                    .map_err(n_err)?;
                write_raw_frame(&mut self.stream, &enc_buf[..n]).await?;
            }
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("send_app_frame"))?
    }

    pub async fn recv_app_frame(
        &mut self,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        let cap = max_len.min(MAX_APP_FRAME_BYTES);
        tokio::time::timeout(timeout, async {
            let mut len_vec = Vec::with_capacity(4);
            self.read_exact_plaintext(4, &mut len_vec).await?;
            let len_arr: [u8; 4] = len_vec.try_into().unwrap();
            let len = usize::try_from(u32::from_le_bytes(len_arr))
                .map_err(|_| TransportError::OversizedNoiseFrame(usize::MAX))?;
            if len == 0 || len > cap {
                return Err(TransportError::OversizedNoiseFrame(len));
            }
            let mut out = Vec::with_capacity(len);
            self.read_exact_plaintext(len, &mut out).await?;
            Ok(out)
        })
        .await
        .map_err(|_| TransportError::Timeout("recv_app_frame"))?
    }

    pub fn remote_peer_id(&self) -> PeerId {
        self.remote_peer_id
    }

    pub fn peer_addr(&self) -> Option<std::net::SocketAddr> {
        self.stream.peer_addr().ok()
    }

    /// Splits the authenticated Noise transport into independent full-duplex reader and writer
    /// halves so outbound writes never cancel an in-flight `recv_envelope` inside `select!`.
    pub fn into_split(self) -> (NoiseReader, NoiseWriter) {
        let (rh, wh) = self.stream.into_split();
        let noise = Arc::new(Mutex::new(self.noise));
        (
            NoiseReader {
                stream: rh,
                noise: Arc::clone(&noise),
                read_buf: self.read_buf,
            },
            NoiseWriter { stream: wh, noise },
        )
    }

    pub async fn send_envelope(&mut self, env: &Envelope) -> Result<(), TransportError> {
        let bytes = env.encode()?;
        let timeout = if bytes.len() > 65_536 {
            BODY_MSG_TIMEOUT
        } else {
            SMALL_MSG_TIMEOUT
        };
        let mut enc_buf = vec![0u8; MAX_NOISE_FRAME];
        tokio::time::timeout(timeout, async {
            for chunk in bytes.chunks(MAX_NOISE_PLAINTEXT) {
                let n = self
                    .noise
                    .write_message(chunk, &mut enc_buf)
                    .map_err(n_err)?;
                write_raw_frame(&mut self.stream, &enc_buf[..n]).await?;
            }
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("send_envelope"))?
    }

    async fn read_exact_plaintext(
        &mut self,
        len: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), TransportError> {
        let mut rx = vec![0u8; MAX_NOISE_FRAME];
        let mut pt = vec![0u8; MAX_NOISE_FRAME];
        out.clear();
        out.reserve_exact(len);
        while out.len() < len {
            let need = len - out.len();
            if !self.read_buf.is_empty() {
                let take = need.min(self.read_buf.len());
                for _ in 0..take {
                    out.push(self.read_buf.pop_front().unwrap());
                }
                continue;
            }
            let n = read_raw_frame(&mut self.stream, &mut rx).await?;
            let dec_len = self.noise.read_message(&rx[..n], &mut pt).map_err(n_err)?;
            self.read_buf.extend(&pt[..dec_len]);
        }
        Ok(())
    }

    /// Reads one envelope checking the 17-byte header & per-type cap BEFORE allocating payload!
    pub async fn recv_envelope(&mut self, timeout: Duration) -> Result<Envelope, TransportError> {
        tokio::time::timeout(timeout, async {
            let mut hdr_vec = Vec::with_capacity(ENVELOPE_HEADER_LEN);
            self.read_exact_plaintext(ENVELOPE_HEADER_LEN, &mut hdr_vec)
                .await?;
            let hdr: [u8; ENVELOPE_HEADER_LEN] = hdr_vec.try_into().unwrap();
            let (kind, req_id, payload_len) = decode_envelope_header(&hdr)?;

            let mut payload = Vec::new();
            if payload_len > 0 {
                let body_timeout = if payload_len > 65_536 {
                    BODY_MSG_TIMEOUT
                } else {
                    SMALL_MSG_TIMEOUT
                };
                tokio::time::timeout(
                    body_timeout,
                    self.read_exact_plaintext(payload_len, &mut payload),
                )
                .await
                .map_err(|_| TransportError::Timeout("recv_envelope_payload"))??;
            }
            let msg = NetMessage::decode_payload(kind, &payload)?;
            Ok(Envelope { req_id, msg })
        })
        .await
        .map_err(|_| TransportError::Timeout("recv_envelope"))?
    }
}

/// Independent full-duplex Noise receive half.
/// The `Mutex<snow::TransportState>` guard is ONLY held synchronously around `read_message`.
pub struct NoiseReader {
    stream: OwnedReadHalf,
    noise: Arc<Mutex<snow::TransportState>>,
    read_buf: VecDeque<u8>,
}

impl NoiseReader {
    async fn read_exact_plaintext(
        &mut self,
        len: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), TransportError> {
        let mut rx = vec![0u8; MAX_NOISE_FRAME];
        let mut pt = vec![0u8; MAX_NOISE_FRAME];
        out.clear();
        out.reserve_exact(len);
        while out.len() < len {
            let need = len - out.len();
            if !self.read_buf.is_empty() {
                let take = need.min(self.read_buf.len());
                for _ in 0..take {
                    out.push(self.read_buf.pop_front().unwrap());
                }
                continue;
            }
            let n = read_raw_frame(&mut self.stream, &mut rx).await?;
            let dec_len = {
                let mut noise = self.noise.lock().unwrap_or_else(|e| e.into_inner());
                noise.read_message(&rx[..n], &mut pt).map_err(n_err)?
            };
            self.read_buf.extend(&pt[..dec_len]);
        }
        Ok(())
    }

    pub async fn recv_app_frame(
        &mut self,
        max_len: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, TransportError> {
        let cap = max_len.min(MAX_APP_FRAME_BYTES);
        tokio::time::timeout(timeout, async {
            let mut len_vec = Vec::with_capacity(4);
            self.read_exact_plaintext(4, &mut len_vec).await?;
            let len_arr: [u8; 4] = len_vec.try_into().unwrap();
            let len = usize::try_from(u32::from_le_bytes(len_arr))
                .map_err(|_| TransportError::OversizedNoiseFrame(usize::MAX))?;
            if len == 0 || len > cap {
                return Err(TransportError::OversizedNoiseFrame(len));
            }
            let mut out = Vec::with_capacity(len);
            self.read_exact_plaintext(len, &mut out).await?;
            Ok(out)
        })
        .await
        .map_err(|_| TransportError::Timeout("recv_app_frame"))?
    }

    pub async fn recv_envelope(&mut self, timeout: Duration) -> Result<Envelope, TransportError> {
        tokio::time::timeout(timeout, async {
            let mut hdr_vec = Vec::with_capacity(ENVELOPE_HEADER_LEN);
            self.read_exact_plaintext(ENVELOPE_HEADER_LEN, &mut hdr_vec)
                .await?;
            let hdr: [u8; ENVELOPE_HEADER_LEN] = hdr_vec.try_into().unwrap();
            let (kind, req_id, payload_len) = decode_envelope_header(&hdr)?;

            let mut payload = Vec::new();
            if payload_len > 0 {
                let body_timeout = if payload_len > 65_536 {
                    BODY_MSG_TIMEOUT
                } else {
                    SMALL_MSG_TIMEOUT
                };
                tokio::time::timeout(
                    body_timeout,
                    self.read_exact_plaintext(payload_len, &mut payload),
                )
                .await
                .map_err(|_| TransportError::Timeout("recv_envelope_payload"))??;
            }
            let msg = NetMessage::decode_payload(kind, &payload)?;
            Ok(Envelope { req_id, msg })
        })
        .await
        .map_err(|_| TransportError::Timeout("recv_envelope"))?
    }
}

/// Independent full-duplex Noise send half.
/// The `Mutex<snow::TransportState>` guard is ONLY held synchronously around `write_message`.
pub struct NoiseWriter {
    stream: OwnedWriteHalf,
    noise: Arc<Mutex<snow::TransportState>>,
}

impl NoiseWriter {
    pub async fn send_app_frame(&mut self, payload: &[u8]) -> Result<(), TransportError> {
        if payload.len() > MAX_APP_FRAME_BYTES {
            return Err(TransportError::OversizedNoiseFrame(payload.len()));
        }
        let mut framed = Vec::with_capacity(4 + payload.len());
        framed.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        framed.extend_from_slice(payload);
        let mut enc_buf = vec![0u8; MAX_NOISE_FRAME];
        tokio::time::timeout(SMALL_MSG_TIMEOUT, async {
            for chunk in framed.chunks(MAX_NOISE_PLAINTEXT) {
                let n = {
                    let mut noise = self.noise.lock().unwrap_or_else(|e| e.into_inner());
                    noise.write_message(chunk, &mut enc_buf).map_err(n_err)?
                };
                write_raw_frame(&mut self.stream, &enc_buf[..n]).await?;
            }
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("send_app_frame"))?
    }

    pub async fn send_envelope(&mut self, env: &Envelope) -> Result<(), TransportError> {
        let bytes = env.encode()?;
        let timeout = if bytes.len() > 65_536 {
            BODY_MSG_TIMEOUT
        } else {
            SMALL_MSG_TIMEOUT
        };
        let mut enc_buf = vec![0u8; MAX_NOISE_FRAME];
        tokio::time::timeout(timeout, async {
            for chunk in bytes.chunks(MAX_NOISE_PLAINTEXT) {
                let n = {
                    let mut noise = self.noise.lock().unwrap_or_else(|e| e.into_inner());
                    noise.write_message(chunk, &mut enc_buf).map_err(n_err)?
                };
                write_raw_frame(&mut self.stream, &enc_buf[..n]).await?;
            }
            Ok::<(), TransportError>(())
        })
        .await
        .map_err(|_| TransportError::Timeout("send_envelope"))?
    }
}

async fn write_raw_frame<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    data: &[u8],
) -> Result<(), TransportError> {
    let len =
        u16::try_from(data.len()).map_err(|_| TransportError::OversizedNoiseFrame(data.len()))?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(data).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_raw_frame<R: AsyncReadExt + Unpin>(
    stream: &mut R,
    buf: &mut [u8],
) -> Result<usize, TransportError> {
    let mut len_b = [0u8; 2];
    match stream.read_exact(&mut len_b).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Err(TransportError::Eof),
        Err(e) => return Err(TransportError::Io(e)),
    }
    let len = usize::from(u16::from_be_bytes(len_b));
    if len == 0 || len > buf.len() {
        return Err(TransportError::OversizedNoiseFrame(len));
    }
    stream.read_exact(&mut buf[..len]).await?;
    Ok(len)
}

fn n_err(e: snow::Error) -> TransportError {
    TransportError::Noise(e.to_string())
}
