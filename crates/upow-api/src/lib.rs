#![forbid(unsafe_code)]

//! Loopback-only versioned HTTP v1 API for `UPOW-TESTNET-1`.
//!
//! Security boundaries:
//! - Loopback bind ONLY (`127.0.0.1` / `::1`). Public bind is explicitly rejected.
//! - DNS-rebinding & CSRF protection: strict `Host` & `Origin` checks, ZERO wildcard CORS.
//! - `POST /v1/tx/submit` requires Bearer token (or explicit `allow_loopback_submit: true`).
//! - Bounded concurrency (`Semaphore` 8 light / 1 large), `512 KiB` body limit, structured JSON errors.
//! - ZERO direct SQLite access, ZERO private key / wallet endpoints, ZERO internal path/stack leaks.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use upow_node::{node::is_private_pilot_peer, HeaderLookup, NodeError, NodeHandle};
use upow_primitives::{Hash384, OutPoint, MAX_TX_FRAME_BYTES};

#[derive(Clone, Debug)]
pub struct ApiConfig {
    pub bind_addr: SocketAddr,
    /// Optional CSPRNG Bearer token protecting `POST /v1/tx/submit`.
    pub bearer_token: Option<String>,
    /// Explicit opt-in allowing unauthenticated loopback-only `POST /v1/tx/submit` (pilot only).
    pub allow_loopback_submit: bool,
    pub max_light_concurrency: usize,
    pub max_large_concurrency: usize,
    pub request_timeout: Duration,
}

impl ApiConfig {
    pub fn loopback_pilot(bind_addr: SocketAddr) -> Self {
        Self {
            bind_addr,
            bearer_token: None,
            allow_loopback_submit: false,
            max_light_concurrency: 8,
            max_large_concurrency: 1,
            request_timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("public API bind rejected (loopback only)")]
    NonLoopbackBindRejected,
    #[error("bind failed: {0}")]
    BindFailed(String),
}

#[derive(Clone)]
struct ApiState {
    node: NodeHandle,
    bearer_token: Option<Arc<String>>,
    allow_loopback_submit: bool,
    light_sem: Arc<Semaphore>,
    large_sem: Arc<Semaphore>,
    request_timeout: Duration,
}

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
    message: String,
}

fn json_err(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: code,
            message: message.into(),
        }),
    )
        .into_response()
}

fn map_node_err(e: NodeError) -> Response {
    match e {
        NodeError::NotFound => json_err(StatusCode::NOT_FOUND, "not_found", "resource not found"),
        NodeError::Pruned => json_err(StatusCode::GONE, "pruned", "block body pruned locally"),
        NodeError::IndexDisabled => json_err(
            StatusCode::NOT_IMPLEMENTED,
            "index_disabled",
            "owner index is disabled on this node",
        ),
        NodeError::StaleCursor => json_err(
            StatusCode::CONFLICT,
            "stale_cursor",
            "pagination cursor does not match current state_version",
        ),
        NodeError::Backpressure(_) => json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "backpressure",
            "node busy, retry later",
        ),
        NodeError::NotReady => json_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "node state quarantined or poisoned",
        ),
        NodeError::Mempool(me) => {
            json_err(StatusCode::BAD_REQUEST, "mempool_rejected", me.to_string())
        }
        NodeError::Consensus(_) => json_err(
            StatusCode::BAD_REQUEST,
            "invalid_consensus",
            "consensus validation failed",
        ),
        _ => json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "request could not be completed",
        ),
    }
}

fn parse_hash384(s: &str) -> Option<Hash384> {
    if s.len() != 96 {
        return None;
    }
    let bytes = hex::decode(s).ok()?;
    let arr: [u8; 48] = bytes.try_into().ok()?;
    Some(Hash384(arr))
}

/// Strict loopback Host check to block browser DNS-rebinding attacks.
fn is_allowed_host(host: &str) -> bool {
    let h = host.trim();
    if let Some(rest) = h.strip_prefix("[::1]") {
        return rest.is_empty()
            || rest
                .strip_prefix(':')
                .map(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or(false);
    }
    let (bare, port_opt) = match h.split_once(':') {
        Some((b, p)) => (b, Some(p)),
        None => (h, None),
    };
    let port_ok = port_opt
        .map(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(true);
    port_ok && (bare == "127.0.0.1" || bare.eq_ignore_ascii_case("localhost"))
}

/// Exact Origin parsing (`scheme://host[:port]`) rejecting prefix tricks like `http://127.0.0.1.evil.com`.
fn is_allowed_origin(origin: &str) -> bool {
    let o = origin.trim();
    let Some(rest) = o.strip_prefix("http://") else {
        return false;
    };
    // Disallow userinfo, path, query, fragment in Origin header
    if rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return false;
    }
    is_allowed_host(rest)
}

async fn security_headers_and_host_guard(req: Request, next: Next) -> Response {
    if let Some(host) = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
    {
        if !is_allowed_host(host) {
            return json_err(
                StatusCode::FORBIDDEN,
                "invalid_host",
                "non-loopback Host header rejected",
            );
        }
    }
    if req.method() == Method::POST {
        if let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
        {
            if !is_allowed_origin(origin) {
                return json_err(
                    StatusCode::FORBIDDEN,
                    "invalid_origin",
                    "cross-origin write rejected",
                );
            }
        }
    }
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub fn build_router(node: NodeHandle, cfg: &ApiConfig) -> Router {
    let st = ApiState {
        node,
        bearer_token: cfg.bearer_token.clone().map(Arc::new),
        allow_loopback_submit: cfg.allow_loopback_submit,
        light_sem: Arc::new(Semaphore::new(cfg.max_light_concurrency.max(1))),
        large_sem: Arc::new(Semaphore::new(cfg.max_large_concurrency.max(1))),
        request_timeout: cfg.request_timeout,
    };

    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/v1/status", get(status_v1))
        .route("/v1/network/hashrate", get(network_hashrate_v1))
        .route("/v1/chain/tip", get(chain_tip_v1))
        .route("/v1/headers/{height_or_id}", get(get_header_v1))
        .route("/v1/blocks/recent", get(list_recent_blocks_v1))
        .route("/v1/blocks/{id}/detail", get(get_block_detail_v1))
        .route("/v1/blocks/{id}", get(get_block_meta_v1))
        .route("/v1/blocks/{id}/raw", get(get_block_raw_v1))
        .route("/v1/utxo/{txid}/{vout}", get(get_utxo_v1))
        .route("/v1/tx/{txid}/status", get(get_tx_status_v1))
        .route("/v1/owners/{owner}/utxos", get(list_owner_utxos_v1))
        .route("/v1/owners/{owner}/activity", get(list_owner_activity_v1))
        .route("/v1/mempool/status", get(mempool_status_v1))
        .route("/v1/mempool/fee-tiers", get(mempool_fee_tiers_v1))
        .route("/v1/mempool/txs", get(list_mempool_txs_v1))
        .route("/v1/tx/submit", post(submit_tx_v1))
        .route("/v1/peers/connect", post(connect_peer_v1))
        .route("/v1/storage/status", get(storage_status_v1))
        .route("/v1/storage/prune", post(prune_storage_v1))
        .route("/v1/events", get(events_v1))
        .layer(DefaultBodyLimit::max(MAX_TX_FRAME_BYTES))
        .layer(middleware::from_fn(security_headers_and_host_guard))
        .with_state(st)
}

pub struct RunningApi {
    pub local_addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl RunningApi {
    pub fn abort(&self) {
        self.task.abort();
    }
}

pub async fn start_api_server(node: NodeHandle, cfg: ApiConfig) -> Result<RunningApi, ApiError> {
    if !cfg.bind_addr.ip().is_loopback() {
        return Err(ApiError::NonLoopbackBindRejected);
    }
    let listener = TcpListener::bind(cfg.bind_addr)
        .await
        .map_err(|e| ApiError::BindFailed(e.to_string()))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| ApiError::BindFailed(e.to_string()))?;
    let router = build_router(node, &cfg);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(RunningApi { local_addr, task })
}

async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(serde_json::json!({ "ok": true })))
}

async fn readyz(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.status()).await {
        Ok(Ok(s)) if s.ready => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ready": true,
                "validation_origin": s.validation_origin,
                "active_height": s.active_tip.height
            })),
        )
            .into_response(),
        Ok(Ok(s)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "ready": false,
                "validation_origin": s.validation_origin,
                "poisoned": s.poisoned
            })),
        )
            .into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn status_v1(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.status()).await {
        Ok(Ok(s)) => (StatusCode::OK, Json(s)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn chain_tip_v1(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.chain_tip()).await {
        Ok(Ok(t)) => (StatusCode::OK, Json(t)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn get_header_v1(State(st): State<ApiState>, Path(height_or_id): Path<String>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let lookup = if height_or_id.len() == 96 {
        match parse_hash384(&height_or_id) {
            Some(id) => HeaderLookup::BlockId(id),
            None => {
                return json_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_id",
                    "invalid block_id hex",
                )
            }
        }
    } else {
        match height_or_id.parse::<u64>() {
            Ok(h) => HeaderLookup::Height(h),
            Err(_) => {
                return json_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_param",
                    "expected height u64 or 96-char hex block_id",
                )
            }
        }
    };
    match tokio::time::timeout(st.request_timeout, st.node.get_header(lookup)).await {
        Ok(Ok(Some(h))) => (StatusCode::OK, Json(h)).into_response(),
        Ok(Ok(None)) => json_err(StatusCode::NOT_FOUND, "not_found", "header not found"),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn get_block_meta_v1(State(st): State<ApiState>, Path(id): Path<String>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let Some(bid) = parse_hash384(&id) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_id",
            "expected 96-char hex block_id",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.get_block_meta(bid)).await {
        Ok(Ok(b)) => (StatusCode::OK, Json(b)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn get_block_raw_v1(State(st): State<ApiState>, Path(id): Path<String>) -> Response {
    let Ok(_permit) = st.large_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "large response concurrency cap reached",
        );
    };
    let Some(bid) = parse_hash384(&id) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_id",
            "expected 96-char hex block_id",
        );
    };
    // Materialized BEFORE sending response so slow HTTP clients NEVER hold SQLite read txs.
    match tokio::time::timeout(st.request_timeout, st.node.get_block_raw(bid)).await {
        Ok(Ok(raw)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream")],
            raw,
        )
            .into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn get_utxo_v1(
    State(st): State<ApiState>,
    Path((txid, vout)): Path<(String, u32)>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let Some(tid) = parse_hash384(&txid) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_txid",
            "expected 96-char hex txid",
        );
    };
    let op = OutPoint {
        txid: tid,
        output_index: vout,
    };
    match tokio::time::timeout(st.request_timeout, st.node.get_utxo(op)).await {
        Ok(Ok(Some(u))) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "confirmed_unspent", "utxo": u })),
        )
            .into_response(),
        Ok(Ok(None)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "status": "not_found_unknown_or_spent",
                "message": "missing UTXO does not distinguish never-existed from spent"
            })),
        )
            .into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct TxStatusQuery {
    hint_block_id: Option<String>,
    hint_height: Option<u64>,
    since_height: Option<u64>,
}

async fn get_tx_status_v1(
    State(st): State<ApiState>,
    Path(txid): Path<String>,
    Query(q): Query<TxStatusQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let Some(tid) = parse_hash384(&txid) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_txid",
            "expected 96-char hex txid",
        );
    };
    let hint_bid = match q.hint_block_id.as_deref() {
        Some(s) if !s.trim().is_empty() => match parse_hash384(s.trim()) {
            Some(bid) => Some(bid),
            None => {
                return json_err(
                    StatusCode::BAD_REQUEST,
                    "invalid_hint_block_id",
                    "expected 96-char hex hint_block_id",
                )
            }
        },
        _ => None,
    };
    match tokio::time::timeout(
        st.request_timeout,
        st.node
            .get_tx_status(tid, hint_bid, q.hint_height, q.since_height),
    )
    .await
    {
        Ok(Ok(view)) => (StatusCode::OK, Json(view)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct OwnerQuery {
    limit: Option<usize>,
    cursor: Option<String>,
    include_mempool: Option<bool>,
}

async fn list_owner_utxos_v1(
    State(st): State<ApiState>,
    Path(owner): Path<String>,
    Query(q): Query<OwnerQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let Some(own) = parse_hash384(&owner) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_owner",
            "expected 96-char hex owner",
        );
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 256);
    let include_mempool = q.include_mempool.unwrap_or(false);
    match tokio::time::timeout(
        st.request_timeout,
        st.node
            .list_owner_utxos_with_mempool(own, limit, q.cursor, include_mempool),
    )
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, Json(page)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct OwnerActivityQuery {
    direction: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn list_owner_activity_v1(
    State(st): State<ApiState>,
    Path(owner): Path<String>,
    Query(q): Query<OwnerActivityQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let Some(own) = parse_hash384(&owner) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_owner",
            "expected 96-char hex owner",
        );
    };
    let direction = q.direction.unwrap_or_else(|| "all".into());
    if !matches!(
        direction.as_str(),
        "all" | "incoming" | "outgoing" | "reward"
    ) {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_direction",
            "expected all|incoming|outgoing|reward",
        );
    }
    let offset = q.offset.unwrap_or(0).min(1_000_000);
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    match tokio::time::timeout(
        st.request_timeout,
        st.node.list_owner_activity(own, direction, offset, limit),
    )
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, Json(page)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct RecentBlocksQuery {
    before: Option<u64>,
    limit: Option<usize>,
}

async fn list_recent_blocks_v1(
    State(st): State<ApiState>,
    Query(q): Query<RecentBlocksQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let limit = q.limit.unwrap_or(24).clamp(1, 50);
    match tokio::time::timeout(
        st.request_timeout,
        st.node.list_recent_blocks(q.before, limit),
    )
    .await
    {
        Ok(Ok(page)) => (StatusCode::OK, Json(page)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct BlockDetailQuery {
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn get_block_detail_v1(
    State(st): State<ApiState>,
    Path(id_or_height): Path<String>,
    Query(q): Query<BlockDetailQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let lookup = if let Some(bid) = parse_hash384(&id_or_height) {
        HeaderLookup::BlockId(bid)
    } else if let Ok(h) = id_or_height.parse::<u64>() {
        HeaderLookup::Height(h)
    } else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_block_ref",
            "expected height or 96-char hex block_id",
        );
    };
    let offset = q.offset.unwrap_or(0).min(100_000);
    let limit = q.limit.unwrap_or(50).clamp(1, 50);
    match tokio::time::timeout(
        st.request_timeout,
        st.node.get_block_detail(lookup, offset, limit),
    )
    .await
    {
        Ok(Ok(detail)) => (StatusCode::OK, Json(detail)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct MempoolTxsQuery {
    offset: Option<usize>,
    limit: Option<usize>,
}

async fn list_mempool_txs_v1(
    State(st): State<ApiState>,
    Query(q): Query<MempoolTxsQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let offset = q.offset.unwrap_or(0).min(100_000);
    let limit = q.limit.unwrap_or(25).clamp(1, 50);
    match tokio::time::timeout(st.request_timeout, st.node.list_mempool_txs(offset, limit)).await {
        Ok(Ok(page)) => (StatusCode::OK, Json(page)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct PruneReq {
    keep_blocks: u64,
}

async fn prune_storage_v1(State(st): State<ApiState>, req: Request) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    if st.bearer_token.is_none() {
        return json_err(
            StatusCode::FORBIDDEN,
            "prune_disabled",
            "a local Bearer token is required",
        );
    }
    let auth = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if let Err(resp) = check_write_auth(&st, auth.as_deref()) {
        return resp;
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), 256).await else {
        return json_err(StatusCode::BAD_REQUEST, "invalid_body", "invalid JSON");
    };
    let Ok(pr) = serde_json::from_slice::<PruneReq>(&body) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid_body", "expected keep_blocks");
    };
    if pr.keep_blocks < 512 {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_keep_blocks",
            "keep_blocks must be >= 512",
        );
    }
    match tokio::time::timeout(st.request_timeout, st.node.prune_now(pr.keep_blocks)).await {
        Ok(Ok(report)) => (StatusCode::OK, Json(report)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn mempool_status_v1(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.mempool_status()).await {
        Ok(Ok(ms)) => (StatusCode::OK, Json(ms)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct FeeTiersQuery {
    bytes: Option<usize>,
}

async fn mempool_fee_tiers_v1(
    State(st): State<ApiState>,
    Query(q): Query<FeeTiersQuery>,
) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let framed_bytes = q.bytes.unwrap_or(4096).clamp(128, MAX_TX_FRAME_BYTES);
    match tokio::time::timeout(st.request_timeout, st.node.mempool_fee_tiers(framed_bytes)).await {
        Ok(Ok(est)) => (StatusCode::OK, Json(est)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    since_seq: Option<u64>,
    limit: Option<usize>,
}

async fn events_v1(State(st): State<ApiState>, Query(q): Query<EventsQuery>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let since_seq = q.since_seq.unwrap_or(0);
    let limit = q.limit.unwrap_or(200).clamp(1, 1024);
    let events = st.node.list_events(since_seq, limit);
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "boot_id": st.node.boot_id(),
            "events": events,
        })),
    )
        .into_response()
}

async fn storage_status_v1(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.storage_status()).await {
        Ok(Ok(ss)) => (StatusCode::OK, Json(ss)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

async fn network_hashrate_v1(State(st): State<ApiState>) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    match tokio::time::timeout(st.request_timeout, st.node.network_hashrate()).await {
        Ok(Ok(hr)) => (StatusCode::OK, Json(hr)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn check_write_auth(st: &ApiState, req_auth: Option<&str>) -> Result<(), Response> {
    if let Some(ref expected) = st.bearer_token {
        let provided = req_auth.and_then(|v| v.strip_prefix("Bearer "));
        if let Some(tok) = provided {
            if constant_time_eq_bytes(tok.as_bytes(), expected.as_bytes()) {
                return Ok(());
            }
        }
        return Err(json_err(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid Bearer token",
        ));
    }
    if st.allow_loopback_submit {
        return Ok(());
    }
    Err(json_err(
        StatusCode::FORBIDDEN,
        "submit_disabled",
        "transaction submission requires Bearer token or explicit loopback opt-in",
    ))
}

async fn submit_tx_v1(State(st): State<ApiState>, req: Request) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let auth = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if let Err(resp) = check_write_auth(&st, auth.as_deref()) {
        return resp;
    }
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if content_type != "application/octet-stream" {
        return json_err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "expected Content-Type: application/octet-stream",
        );
    }
    let body: Bytes = match axum::body::to_bytes(req.into_body(), MAX_TX_FRAME_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return json_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "tx_too_large",
                "transaction frame exceeds MAX_TX_FRAME_BYTES",
            )
        }
    };
    match tokio::time::timeout(
        st.request_timeout,
        st.node.submit_raw_tx(body.to_vec(), None),
    )
    .await
    {
        Ok(Ok(receipt)) => (StatusCode::OK, Json(receipt)).into_response(),
        Ok(Err(e)) => map_node_err(e),
        Err(_) => json_err(StatusCode::GATEWAY_TIMEOUT, "timeout", "request timed out"),
    }
}

#[derive(Deserialize)]
struct ConnectPeer {
    address: SocketAddr,
}

async fn connect_peer_v1(State(st): State<ApiState>, req: Request) -> Response {
    let Ok(_permit) = st.light_sem.try_acquire() else {
        return json_err(
            StatusCode::TOO_MANY_REQUESTS,
            "busy",
            "concurrency cap reached",
        );
    };
    let auth = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    if st.bearer_token.is_none() {
        return json_err(
            StatusCode::FORBIDDEN,
            "peer_management_disabled",
            "a local Bearer token is required",
        );
    }
    if let Err(response) = check_write_auth(&st, auth) {
        return response;
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), 256).await else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_peer",
            "expected a numeric peer IP:port",
        );
    };
    let Ok(peer) = serde_json::from_slice::<ConnectPeer>(&body) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_peer",
            "expected a numeric peer IP:port",
        );
    };
    let peer_allowed = if upow_primitives::PUBLIC_TESTNET {
        peer.address.port() != 0
            && match peer.address.ip() {
                std::net::IpAddr::V4(ip) => {
                    !ip.is_unspecified()
                        && !ip.is_multicast()
                        && !ip.is_broadcast()
                        && !ip.is_link_local()
                }
                std::net::IpAddr::V6(ip) => !ip.is_unspecified() && !ip.is_multicast(),
            }
    } else {
        is_private_pilot_peer(peer.address)
    };
    if !peer_allowed {
        return json_err(
            StatusCode::BAD_REQUEST,
            "invalid_peer",
            if upow_primitives::PUBLIC_TESTNET {
                "expected a valid unicast peer IP:port"
            } else {
                "only private pilot endpoints are accepted"
            },
        );
    }
    match tokio::time::timeout(st.request_timeout, st.node.dial_peer(peer.address)).await {
        Ok(Ok(())) => {
            Json(serde_json::json!({"status":"connected","address":peer.address})).into_response()
        }
        Ok(Err(error)) => map_node_err(error),
        Err(_) => json_err(
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            "peer connection timed out",
        ),
    }
}
