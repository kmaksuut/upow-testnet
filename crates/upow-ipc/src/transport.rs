//! OS-user-private framed local IPC transport (`UPI1`, Phase 8.5A).
//!
//! - Windows: named pipe (`\\.\pipe\upow-testnet-*`) with `reject_remote_clients(true)`.
//!   Accept loop immediately creates the next pipe server instance before spawning the handler.
//! - Unix: Unix domain socket with `0o600` owner-only permissions.
//! - Length-prefixed JSON capped strictly at `MAX_IPC_FRAME_BYTES` (64 KiB) **before allocation**.
//! - Constant-time authentication token comparison.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use rand::rngs::OsRng;
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::{IpcEnvelope, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_IPC_FRAME_BYTES};

pub const DEFAULT_IPC_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_IPC_CONCURRENT_CONNS: usize = 8;
pub const WINDOWS_PIPE_PREFIX: &str = r"\\.\pipe\upow-testnet-";

#[derive(Debug, Error)]
pub enum IpcTransportError {
    #[error("invalid IPC endpoint: {0}")]
    InvalidEndpoint(String),
    #[error("bad IPC frame magic")]
    BadMagic,
    #[error("unsupported IPC protocol version: {0}")]
    BadVersion(u16),
    #[error("IPC frame exceeds cap ({len} > {max})")]
    FrameTooLarge { len: usize, max: usize },
    #[error("IPC timeout")]
    Timeout,
    #[error("IPC JSON error: {0}")]
    Json(String),
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Validates endpoint syntax and enforces local-only prefixes.
pub fn validate_endpoint(endpoint: &str) -> Result<(), IpcTransportError> {
    if endpoint.is_empty()
        || endpoint.len() > 256
        || endpoint.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n')
        || endpoint.contains("..")
    {
        return Err(IpcTransportError::InvalidEndpoint(
            "endpoint contains invalid length or characters".into(),
        ));
    }
    #[cfg(windows)]
    {
        if !endpoint.starts_with(WINDOWS_PIPE_PREFIX) {
            return Err(IpcTransportError::InvalidEndpoint(format!(
                "Windows named pipe must start with {WINDOWS_PIPE_PREFIX}"
            )));
        }
        let suffix = &endpoint[WINDOWS_PIPE_PREFIX.len()..];
        if suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        {
            return Err(IpcTransportError::InvalidEndpoint(
                "pipe suffix must be ASCII [a-zA-Z0-9-_.]".into(),
            ));
        }
    }
    #[cfg(unix)]
    {
        let p = Path::new(endpoint);
        if !p.is_absolute() {
            return Err(IpcTransportError::InvalidEndpoint(
                "Unix socket path must be absolute".into(),
            ));
        }
    }
    Ok(())
}

/// Constant-time comparison of UTF-8 auth tokens (avoids early-exit timing leaks).
pub fn constant_time_eq_token(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generates a fresh 256-bit OS CSPRNG hex token.
pub fn generate_ipc_token() -> String {
    let mut buf = [0u8; 32];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Writes an IPC token file atomically without overwriting existing files (`0o600` on Unix).
pub fn write_token_file_noclobber(path: &Path, token: &str) -> Result<(), IpcTransportError> {
    if path.exists() {
        return Err(IpcTransportError::InvalidEndpoint(
            "token file already exists".into(),
        ));
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix("upow-ipc-tok-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.as_file_mut().write_all(token.as_bytes())?;
    tmp.as_file_mut().flush()?;
    tmp.as_file_mut().sync_all()?;
    tmp.persist_noclobber(path)
        .map_err(|e| IpcTransportError::Io(e.error))?;
    Ok(())
}

/// Reads and validates a trimmed IPC token file (capped at 512 bytes).
pub fn read_token_file(path: &Path) -> Result<String, IpcTransportError> {
    let raw = std::fs::read(path)?;
    if raw.len() > 512 {
        return Err(IpcTransportError::FrameTooLarge {
            len: raw.len(),
            max: 512,
        });
    }
    let s = String::from_utf8(raw)
        .map_err(|_| IpcTransportError::InvalidEndpoint("token file not UTF-8".into()))?;
    let trimmed = s.trim().to_string();
    if trimmed.len() < 16 {
        return Err(IpcTransportError::InvalidEndpoint(
            "IPC token too short (min 16 chars)".into(),
        ));
    }
    Ok(trimmed)
}

pub async fn write_frame<W, T>(
    writer: &mut W,
    env: &IpcEnvelope<T>,
    timeout: Duration,
) -> Result<(), IpcTransportError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let payload = serde_json::to_vec(env).map_err(|e| IpcTransportError::Json(e.to_string()))?;
    if payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(IpcTransportError::FrameTooLarge {
            len: payload.len(),
            max: MAX_IPC_FRAME_BYTES,
        });
    }
    let mut header = [0u8; 8];
    header[0..4].copy_from_slice(IPC_MAGIC);
    header[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    tokio::time::timeout(timeout, async {
        writer.write_all(&header).await?;
        writer.write_all(&payload).await?;
        writer.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| IpcTransportError::Timeout)??;
    Ok(())
}

pub async fn read_frame<R, T>(
    reader: &mut R,
    timeout: Duration,
) -> Result<IpcEnvelope<T>, IpcTransportError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut header = [0u8; 8];
    tokio::time::timeout(timeout, reader.read_exact(&mut header))
        .await
        .map_err(|_| IpcTransportError::Timeout)??;

    if &header[0..4] != IPC_MAGIC {
        return Err(IpcTransportError::BadMagic);
    }
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len == 0 || len > MAX_IPC_FRAME_BYTES {
        return Err(IpcTransportError::FrameTooLarge {
            len,
            max: MAX_IPC_FRAME_BYTES,
        });
    }
    let mut buf = vec![0u8; len];
    tokio::time::timeout(timeout, reader.read_exact(&mut buf))
        .await
        .map_err(|_| IpcTransportError::Timeout)??;

    let env: IpcEnvelope<T> =
        serde_json::from_slice(&buf).map_err(|e| IpcTransportError::Json(e.to_string()))?;
    if env.version != IPC_PROTOCOL_VERSION {
        return Err(IpcTransportError::BadVersion(env.version));
    }
    Ok(env)
}

#[cfg(windows)]
pub mod platform {
    use std::io;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    use super::{validate_endpoint, IpcTransportError};

    pub struct IpcServerListener {
        endpoint: String,
        next_server: NamedPipeServer,
    }

    impl IpcServerListener {
        pub fn bind(endpoint: &str) -> Result<Self, IpcTransportError> {
            validate_endpoint(endpoint)?;
            let next_server = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(endpoint)?;
            Ok(Self {
                endpoint: endpoint.to_string(),
                next_server,
            })
        }

        pub async fn accept(&mut self) -> Result<NamedPipeServer, IpcTransportError> {
            self.next_server.connect().await?;
            // Immediately create the next instance BEFORE returning so concurrent clients
            // never encounter ERROR_PIPE_BUSY.
            let fresh = ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.endpoint)?;
            Ok(std::mem::replace(&mut self.next_server, fresh))
        }
    }

    pub async fn connect(endpoint: &str) -> Result<NamedPipeClient, IpcTransportError> {
        validate_endpoint(endpoint)?;
        // Bounded retry on transient ERROR_PIPE_BUSY (code 231).
        let mut attempts = 0u32;
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(client) => return Ok(client),
                Err(e) if e.raw_os_error() == Some(231) && attempts < 20 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound && attempts < 2 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(e) => return Err(IpcTransportError::Io(e)),
            }
        }
    }
}

#[cfg(unix)]
pub mod platform {
    use std::io::ErrorKind;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream as StdUnixStream;
    use std::path::Path;

    use tokio::net::{UnixListener, UnixStream};

    use super::{validate_endpoint, IpcTransportError};

    pub struct IpcServerListener {
        endpoint: String,
        inode: (u64, u64),
        listener: UnixListener,
    }

    fn current_euid_via_tempfile(parent: &Path) -> Result<u32, IpcTransportError> {
        let probe = tempfile::NamedTempFile::new_in(parent)?;
        Ok(std::fs::symlink_metadata(probe.path())?.uid())
    }

    impl IpcServerListener {
        pub fn bind(endpoint: &str) -> Result<Self, IpcTransportError> {
            validate_endpoint(endpoint)?;
            let path = Path::new(endpoint);
            let parent = match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => {
                    return Err(IpcTransportError::InvalidEndpoint(
                        "Unix socket path must have a parent directory".into(),
                    ))
                }
            };
            if !parent.exists() {
                std::fs::create_dir_all(parent)?;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                if !meta.file_type().is_socket() {
                    return Err(IpcTransportError::InvalidEndpoint(
                        "existing path is not a Unix domain socket".into(),
                    ));
                }
                let my_uid = current_euid_via_tempfile(parent)?;
                if meta.uid() != my_uid {
                    return Err(IpcTransportError::InvalidEndpoint(
                        "existing socket owned by another user".into(),
                    ));
                }
                match StdUnixStream::connect(path) {
                    Ok(_) => {
                        return Err(IpcTransportError::Io(std::io::Error::new(
                            ErrorKind::AddrInUse,
                            "active IPC listener already bound to socket",
                        )));
                    }
                    Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                        std::fs::remove_file(path)?;
                    }
                    Err(e) => {
                        return Err(IpcTransportError::Io(e));
                    }
                }
            }
            let listener = UnixListener::bind(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            let meta = std::fs::symlink_metadata(path)?;
            Ok(Self {
                endpoint: endpoint.to_string(),
                inode: (meta.dev(), meta.ino()),
                listener,
            })
        }

        pub async fn accept(&mut self) -> Result<UnixStream, IpcTransportError> {
            let (stream, _) = self.listener.accept().await?;
            Ok(stream)
        }
    }

    impl Drop for IpcServerListener {
        fn drop(&mut self) {
            let path = Path::new(&self.endpoint);
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                if meta.file_type().is_socket() && (meta.dev(), meta.ino()) == self.inode {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    pub async fn connect(endpoint: &str) -> Result<UnixStream, IpcTransportError> {
        validate_endpoint(endpoint)?;
        Ok(UnixStream::connect(endpoint).await?)
    }
}

pub use platform::{connect, IpcServerListener};
