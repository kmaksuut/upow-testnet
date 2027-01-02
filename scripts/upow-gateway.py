#!/usr/bin/env python3
"""U-PoW narrow public/authenticated gateway (stdlib only, canonical `upow-gateway.py`).

Security & reliability properties:
- Threaded (`ThreadingHTTPServer`) with bounded concurrency semaphore and shared lock (K15).
- Proxies strictly to a loopback `upow-cli` HTTP API (`127.0.0.1` / `::1`).
- NEVER exposes the node's Bearer token, wallet keys, raw RPC, or miner controls.
- Pinned to `UPOW-TESTNET-2` (`ut21...` Bech32m addresses, explicit chain_id + genesis_id).
- Height-0 genesis bootstrap works when `ready=True` and `peer_count >= 1` (never bypasses 0 peers).
- Fair 512-lease work store with randomized opaque handles, per-client quotas, HTTP 429 Retry-After,
  no silent FIFO eviction, lossless K08 decimal string nonces, and K12 coinbase proof forwarding.
- Real `stale` computation (never hardcoded False), pinned `/summary` + `/utxos`, preserved HTTP 404
  on `/api/tx/{txid}`, and `GET /api/network/hashrate`.
"""

import argparse
import collections
import datetime
import hmac
import ipaddress
import json
import os
import re
import secrets
import socket
import ssl
import struct
import subprocess
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GATEWAY_VERSION = "1.0.9"


def _resolve_git_revision() -> str:
    env_rev = os.environ.get("UPOW_BUILD_GIT_SHA", "").strip()
    if env_rev and env_rev.lower() != "staging":
        return env_rev
    try:
        repo_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        out = subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=repo_dir,
            stderr=subprocess.DEVNULL,
            timeout=2,
        )
        rev = out.decode("utf-8", errors="ignore").strip()
        if rev:
            return rev
    except Exception:
        pass
    return "Unknown"


BUILD_GIT_REV = _resolve_git_revision()
STATUS_SCHEMA_V2 = "upow-status-v2"
HEALTH_SCHEMA_V1 = "upow-health-v1"
EXPECTED_NETWORK = "UPOW-TESTNET-2"
EXPECTED_CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"
EXPECTED_GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
TARGET_BLOCK_SPACING_SECS = 120
ACTIVE_HRP = "ut2"

TXID_RE = re.compile(r"^[0-9a-fA-F]{96}$")
OWNER_RE = re.compile(r"^[0-9a-fA-F]{96}$")
COINBASE_MATURITY = 100
_BECH32M_CONST = 0x2BC830A3
_BECH32_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
_IPC_MAGIC = b"UPI1"
_IPC_VERSION = 1
_MAX_IPC_BYTES = 128 * 1024

MAX_GLOBAL_LEASES = 512
MAX_LEASES_PER_CLIENT = 16
MAX_CONCURRENT_REQUESTS = 64
U64_MAX = (1 << 64) - 1

HTML_PAGE = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>U-PoW {GATEWAY_VERSION} gateway</title>
<style>
body{font-family:system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 1rem;background:#0f172a;color:#e2e8f0}
.card{background:#1e293b;border:1px solid #334155;border-radius:10px;padding:1rem 1.25rem;margin:1rem 0}
small{color:#94a3b8} code{word-break:break-all;color:#7dd3fc}
</style>
</head>
<body>
<h1>U-PoW {GATEWAY_VERSION} gateway</h1>
<div class="card"><small>Testnet gateway (UPOW-TESTNET-2). Clients relying on this gateway do not validate blocks independently.</small></div>
</body></html>"""


def _check_bearer(headers, expected_token: str) -> bool:
    if not expected_token:
        return True
    auth = headers.get("Authorization", "")
    expected = f"Bearer {expected_token}"
    return hmac.compare_digest(auth.encode("utf-8"), expected.encode("utf-8"))


def _bech32_polymod(values):
    gen = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
    chk = 1
    for v in values:
        b = chk >> 25
        chk = ((chk & 0x1FFFFFF) << 5) ^ v
        for i in range(5):
            if (b >> i) & 1:
                chk ^= gen[i]
    return chk


def _decode_ut21_owner_hex(addr: str) -> str:
    s = addr.strip()
    if s.startswith("utn1"):
        raise ValueError("retired UPOW-TESTNET-1 (utn1) address is not valid on UPOW-TESTNET-2")
    prefix = f"{ACTIVE_HRP}1"
    if len(s) != 89 or not s.startswith(prefix) or s != s.lower():
        raise ValueError(f"invalid {prefix} address")
    data = []
    for ch in s[len(prefix):]:
        idx = _BECH32_CHARSET.find(ch)
        if idx < 0:
            raise ValueError("invalid bech32m char")
        data.append(idx)
    hrp_exp = [ord(c) >> 5 for c in ACTIVE_HRP] + [0] + [ord(c) & 31 for c in ACTIVE_HRP]
    if _bech32_polymod(hrp_exp + data) != _BECH32M_CONST:
        raise ValueError("bad bech32m checksum")
    acc = bits = 0
    out = []
    for v in data[:-6]:
        acc = ((acc << 5) | v) & 0xFFF
        bits += 5
        while bits >= 8:
            bits -= 8
            out.append((acc >> bits) & 0xFF)
    if bits >= 5 or ((acc << (8 - bits)) & 0xFF):
        raise ValueError("invalid padding")
    if len(out) != 49 or out[0] != 1:
        raise ValueError("invalid address version/length")
    return bytes(out[1:]).hex()


def parse_lossless_u64(val) -> int:
    """Strictly parse canonical unsigned decimal string or lossless non-negative int (K08)."""
    if isinstance(val, bool):
        raise ValueError("boolean is not a valid uint64")
    if isinstance(val, int):
        if 0 <= val <= U64_MAX:
            return val
        raise ValueError("uint64 out of range")
    if isinstance(val, str):
        if not val or not val.isdigit() or not val.isascii():
            raise ValueError("invalid unsigned decimal string")
        if len(val) > 1 and val.startswith("0"):
            raise ValueError("non-canonical leading zero")
        n = int(val)
        if 0 <= n <= U64_MAX:
            return n
        raise ValueError("uint64 out of range")
    raise ValueError("expected unsigned decimal string or integer")


def _load_work_token_state(token_file: str, ttl_secs: int):
    if not token_file or not os.path.isfile(token_file):
        return None, 0
    try:
        raw = open(token_file, encoding="utf-8").read().strip()
        if not raw:
            return None, 0
        if raw.startswith("{"):
            obj = json.loads(raw)
            tok = str(obj.get("token", "")).strip()
            exp = int(obj.get("expires_at_unix", 0))
            if not tok:
                return None, 0
            return tok, exp
        mtime = int(os.path.getmtime(token_file))
        return raw, (mtime + ttl_secs if ttl_secs > 0 else 0)
    except Exception:
        return None, 0


def _check_work_bearer(headers, token_file: str, ttl_secs: int):
    tok, exp = _load_work_token_state(token_file, ttl_secs)
    if not tok:
        return False, "work_token_revoked", 0
    now = int(time.time())
    if exp > 0 and now >= exp:
        return False, "work_token_expired", exp
    auth = headers.get("Authorization", "")
    expected = f"Bearer {tok}"
    if not hmac.compare_digest(auth.encode("utf-8"), expected.encode("utf-8")):
        return False, "unauthorized_work", exp
    return True, "", exp


def _ipc_exchange(stream, req_id: int, payload: dict) -> dict:
    env = json.dumps({"version": _IPC_VERSION, "req_id": req_id, "payload": payload}).encode("utf-8")
    frame = _IPC_MAGIC + struct.pack("<I", len(env)) + env
    if hasattr(stream, "sendall"):
        stream.sendall(frame)
        def recv_exact(n):
            buf = bytearray()
            while len(buf) < n:
                chunk = stream.recv(n - len(buf))
                if not chunk:
                    raise EOFError("ipc closed")
                buf.extend(chunk)
            return bytes(buf)
    else:
        stream.write(frame)
        stream.flush()
        def recv_exact(n):
            buf = bytearray()
            while len(buf) < n:
                chunk = stream.read(n - len(buf))
                if not chunk:
                    raise EOFError("ipc closed")
                buf.extend(chunk)
            return bytes(buf)
    hdr = recv_exact(8)
    if hdr[:4] != _IPC_MAGIC:
        raise ValueError("bad ipc magic")
    length = struct.unpack("<I", hdr[4:8])[0]
    if length == 0 or length > _MAX_IPC_BYTES:
        raise ValueError("ipc frame out of bounds")
    resp = json.loads(recv_exact(length).decode("utf-8"))
    return resp["payload"]


def _node_miner_ipc_call(endpoint: str, node_ipc_token: str, req_payload: dict) -> dict:
    if os.name == "nt" or endpoint.startswith(r"\\.\pipe"):
        with open(endpoint, "r+b", buffering=0) as f:
            ack = _ipc_exchange(f, 1, {
                "type": "hello",
                "channel": "node-miner-v1",
                "auth_token": node_ipc_token,
                "client_name": "pilot-gateway-work",
            })
            if ack.get("type") != "hello_ack":
                raise PermissionError(f"ipc hello rejected: {ack}")
            return _ipc_exchange(f, 2, req_payload)
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(5)
    try:
        s.connect(endpoint)
        ack = _ipc_exchange(s, 1, {
            "type": "hello",
            "channel": "node-miner-v1",
            "auth_token": node_ipc_token,
            "client_name": "pilot-gateway-work",
        })
        if ack.get("type") != "hello_ack":
            raise PermissionError(f"ipc hello rejected: {ack}")
        return _ipc_exchange(s, 2, req_payload)
    finally:
        s.close()


def testnet_ready(code, status, expected_chain_id=EXPECTED_CHAIN_ID, expected_genesis_id=EXPECTED_GENESIS_ID):
    # Height-0 bootstrap is permitted when ready=True and peer_count >= 1 (never when isolated).
    return (
        code == 200
        and status.get("network") == EXPECTED_NETWORK
        and status.get("chain_id") == expected_chain_id
        and status.get("genesis_id") == expected_genesis_id
        and status.get("ready") is True
        and int(status.get("peer_count", 0)) >= 1
    )


def _valid_past_unix(ts, now_u: int, max_future_skew: int = 300) -> int | None:
    if isinstance(ts, bool) or not isinstance(ts, (int, float)):
        return None
    val = int(ts)
    if val <= 0 or val > now_u + max_future_skew:
        return None
    return val


def compute_health(status: dict, now_unix: int | None = None, max_fresh_secs: int = 180) -> dict:
    """Unified upow-health-v1 contract evaluator separating storage, transport pong,
    validated chain agreement, and last accepted block age."""
    now_u = int(time.time()) if now_unix is None else int(now_unix)
    base = {
        "schema": HEALTH_SCHEMA_V1,
        "read_ready": False,
        "tx_ready": False,
        "work_ready": False,
        "stale": True,
        "stale_reason": "status_unavailable",
        "recovery_hint": "Check local node connectivity.",
        "observation_confidence": "degraded",
        "local_storage_health": "unknown",
        "candidate_diverged": False,
        "archive_coverage": "unknown",
        "clock_skew_secs": None,
        "build_version": GATEWAY_VERSION,
        "git_revision": BUILD_GIT_REV,
    }
    if not status or not isinstance(status, dict):
        return base

    storage_health = str(status.get("storage_health") or ("healthy" if status.get("ready") is True else "unknown"))
    pruned_below = int(status.get("pruned_below_height") or 0)
    archive_cov = "full_archive" if pruned_below == 0 else f"pruned_below_{pruned_below}"
    read_ready = status.get("ready") is True and storage_health != "poisoned" and status.get("poisoned") is not True
    base["local_storage_health"] = storage_health
    base["archive_coverage"] = archive_cov
    base["read_ready"] = read_ready

    if not read_ready:
        base["stale_reason"] = "storage_unhealthy" if storage_health == "poisoned" else "node_not_ready"
        base["recovery_hint"] = "Verify local database health before serving fresh reads or work."
        return base

    # Check candidate divergence
    active_tip = status.get("active_tip") or {}
    cand_tip = status.get("candidate_header_tip")
    candidate_diverged = bool(
        isinstance(cand_tip, dict)
        and cand_tip.get("id")
        and active_tip.get("id")
        and cand_tip.get("id") != active_tip.get("id")
    )
    base["candidate_diverged"] = candidate_diverged

    peer_count = int(status.get("peer_count") or 0)
    if peer_count <= 0:
        base["stale_reason"] = "no_peers"
        base["observation_confidence"] = "isolated_local_only"
        base["recovery_hint"] = "Serving dated read-only snapshot; connect at least one validator peer for fresh status or work."
        return base

    if status.get("stalled") is True or candidate_diverged:
        base["stale_reason"] = "candidate_diverged" if candidate_diverged else "node_stalled"
        base["observation_confidence"] = "degraded"
        base["recovery_hint"] = "Node is converging on a candidate branch; wait for tip agreement."
        return base

    # Prefer structured upow-health-v1 telemetry when emitted by node
    node_health = status.get("health") if isinstance(status.get("health"), dict) else None
    pong_ts = _valid_past_unix(status.get("last_transport_pong_unix"), now_u)
    chain_ts = _valid_past_unix(status.get("last_chain_check_unix"), now_u)
    raw_contact = status.get("last_fresh_contact_unix")
    valid_contact = _valid_past_unix(raw_contact, now_u)

    if node_health and node_health.get("schema") == HEALTH_SCHEMA_V1:
        skew = node_health.get("clock_skew_secs")
        base["clock_skew_secs"] = skew
        if isinstance(skew, (int, float)) and abs(skew) > 300:
            base["stale_reason"] = "clock_skew_invalid"
            base["observation_confidence"] = "transport_only"
            base["recovery_hint"] = "System UTC clock differs from peer advisory by over 300s."
            return base
        if pong_ts is not None and chain_ts is not None:
            pong_fresh = (now_u - pong_ts) <= max_fresh_secs
            chain_fresh = (now_u - chain_ts) <= max_fresh_secs
            if not pong_fresh:
                base["stale_reason"] = "peer_unresponsive"
                base["observation_confidence"] = "isolated_local_only"
                base["recovery_hint"] = "Connected peer did not answer recent Ping challenge."
                return base
            if not chain_fresh:
                base["stale_reason"] = "chain_check_stale"
                base["observation_confidence"] = "transport_only"
                base["tx_ready"] = True
                base["recovery_hint"] = "Peer responds to Ping; waiting for compatible chain check."
                return base
            base["stale"] = False
            base["stale_reason"] = "fresh"
            base["tx_ready"] = True
            base["work_ready"] = True
            base["observation_confidence"] = "verified_peer_agreement"
            base["recovery_hint"] = "Healthy peer agreement."
            return base
        # Trust node's explicit monotonic evaluation when timestamps absent only if clearly fresh
        if node_health.get("stale") is False and node_health.get("work_ready") is True:
            base["stale"] = False
            base["stale_reason"] = "fresh"
            base["tx_ready"] = True
            base["work_ready"] = True
            base["observation_confidence"] = str(node_health.get("observation_confidence") or "verified_peer_agreement")
            base["recovery_hint"] = "Healthy peer agreement."
            return base
        base["stale_reason"] = str(node_health.get("stale_reason") or "timestamp_unknown")
        base["observation_confidence"] = str(node_health.get("observation_confidence") or "isolated_local_only")
        base["tx_ready"] = bool(node_health.get("tx_ready"))
        base["recovery_hint"] = str(node_health.get("recovery_hint") or "Verify peer connectivity.")
        return base

    # Quiet healthy peer reporting separate pong + chain check timestamps (compatible with v1.0.5 nodes & tests)
    if pong_ts is not None and chain_ts is not None:
        if (now_u - pong_ts) <= max_fresh_secs and (now_u - chain_ts) <= max_fresh_secs:
            base["stale"] = False
            base["stale_reason"] = "fresh"
            base["tx_ready"] = True
            base["work_ready"] = True
            base["observation_confidence"] = "verified_peer_agreement"
            base["recovery_hint"] = "Healthy peer agreement."
            return base
        base["stale_reason"] = "peer_unresponsive" if (now_u - pong_ts) > max_fresh_secs else "chain_check_stale"
        base["observation_confidence"] = "transport_only" if (now_u - pong_ts) <= max_fresh_secs else "isolated_local_only"
        base["recovery_hint"] = "Peer did not complete recent liveness or chain-agreement check."
        return base

    # Legacy fallback: treat missing, zero, negative, or impossible future timestamps as UNKNOWN (stale!)
    if valid_contact is None:
        base["stale_reason"] = "timestamp_unknown"
        base["observation_confidence"] = "isolated_local_only"
        base["recovery_hint"] = "Peer contact timestamp is missing, zero, or out of valid UTC bounds."
        return base
    if now_u - valid_contact > max_fresh_secs:
        base["stale_reason"] = "peer_contact_stale"
        base["observation_confidence"] = "isolated_local_only"
        base["recovery_hint"] = "Legacy node peer contact expired; upgrade node for active Ping/chain-check probes."
        return base
    base["stale"] = False
    base["stale_reason"] = "fresh"
    base["tx_ready"] = True
    base["work_ready"] = True
    base["observation_confidence"] = "limited_legacy"
    base["recovery_hint"] = "Fresh under legacy peer-contact metric."
    return base


def compute_is_stale(status: dict, now_unix: int | None = None) -> tuple[bool, str]:
    h = compute_health(status, now_unix=now_unix)
    return bool(h["stale"]), str(h["stale_reason"])


class _BoundedThreadingHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 128

    def __init__(self, server_address, handler_class, max_concurrent=MAX_CONCURRENT_REQUESTS):
        self._sem = threading.BoundedSemaphore(max_concurrent)
        super().__init__(server_address, handler_class)

    def process_request(self, request, client_address):
        if not self._sem.acquire(blocking=False):
            try:
                request.settimeout(2)
                request.sendall(
                    b"HTTP/1.1 429 Too Many Requests\r\n"
                    b"Content-Type: application/json\r\n"
                    b"Retry-After: 2\r\n"
                    b"Content-Length: 26\r\n\r\n"
                    b'{"error":"server_busy"}\n'
                )
            except OSError:
                pass
            self.shutdown_request(request)
            return
        t = threading.Thread(
            target=self._run_guarded,
            args=(request, client_address),
            daemon=True,
        )
        t.start()

    def _run_guarded(self, request, client_address):
        try:
            request.settimeout(12)
            self.process_request_thread(request, client_address)
        finally:
            self._sem.release()


def make_handler(
    node_api_url: str,
    node_bearer: str,
    gateway_read_token: str,
    gateway_submit_token: str,
    node_id: str,
    role: str,
    node_ipc: str = "",
    node_ipc_token: str = "",
    work_token_file: str = "",
    work_ttl_secs: int = 900,
    work_ipc_fn=None,
    tailscale_read: bool = False,
    public_edge: bool = False,
    trust_proxy: bool = False,
    expected_chain_id: str = EXPECTED_CHAIN_ID,
    expected_genesis_id: str = EXPECTED_GENESIS_ID,
    max_global_leases: int = MAX_GLOBAL_LEASES,
    max_leases_per_client: int = MAX_LEASES_PER_CLIENT,
):
    state_lock = threading.Lock()
    # Maps opaque handle -> (client_key, deadline_monotonic, real_job_id)
    leases: dict[str, tuple[str, float, str]] = {}
    submit_hits: dict[str, collections.deque] = {}

    class GatewayHandler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def _client_key(self) -> str:
            peer_ip = self.client_address[0]
            if peer_ip in ("127.0.0.1", "::1"):
                if public_edge:
                    hdr = self.headers.get("X-Upow-Client", "").strip()
                    if hdr:
                        try:
                            return str(ipaddress.ip_address(hdr))
                        except ValueError:
                            pass
                if trust_proxy:
                    xff = self.headers.get("X-Forwarded-For", "").split(",")[0].strip()
                    if xff:
                        try:
                            return str(ipaddress.ip_address(xff))
                        except ValueError:
                            pass
            return peer_ip

        def _is_trusted_public_edge(self) -> bool:
            return public_edge and self.client_address[0] in ("127.0.0.1", "::1")

        def _authorized_read(self) -> bool:
            if self._is_trusted_public_edge():
                return True
            if tailscale_read:
                return bool(self.headers.get("Tailscale-User-Login", "").strip()) or (
                    bool(gateway_read_token) and _check_bearer(self.headers, gateway_read_token)
                )
            return _check_bearer(self.headers, gateway_read_token)

        def _send_json(self, code: int, obj: dict, extra_headers: dict | None = None):
            body = json.dumps(obj).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, str(v))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if not getattr(self, "_head_only", False):
                self.wfile.write(body)

        def _fetch_node(self, path: str):
            with urllib.request.urlopen(f"{node_api_url}{path}", timeout=5) as r:
                return r.status, json.loads(r.read().decode("utf-8"))

        def _rate_allow(self, bucket_key: str, max_per_min: int = 30) -> bool:
            now_m = time.monotonic()
            with state_lock:
                dq = submit_hits.setdefault(bucket_key, collections.deque())
                while dq and now_m - dq[0] > 60.0:
                    dq.popleft()
                if len(dq) >= max_per_min:
                    return False
                dq.append(now_m)
                if len(submit_hits) > 4096:
                    # Drop oldest empty buckets
                    stale_keys = [k for k, v in submit_hits.items() if not v or now_m - v[-1] > 120.0]
                    for k in stale_keys[:1024]:
                        submit_hits.pop(k, None)
                return True

        def _fetch_owner_utxos(self, owner_hex: str, req_tip_id: str | None = None, req_sv: int | None = None):
            for _attempt in range(3):
                cursor = None
                pinned_tip = req_tip_id
                pinned_sv = req_sv
                tip_height = None
                utxos = []
                total = immature = count = 0
                seen_outpoints = set()
                ok_snap = True
                while True:
                    q = f"/v1/owners/{owner_hex}/utxos?limit=256"
                    if cursor:
                        q += f"&cursor={urllib.parse.quote(cursor, safe='')}"
                    try:
                        _, page = self._fetch_node(q)
                    except urllib.error.HTTPError as e:
                        if e.code == 409:
                            ok_snap = False
                            break
                        raise
                    p_tip = page.get("tip_id")
                    p_sv = page.get("state_version")
                    if pinned_tip is None:
                        pinned_tip = p_tip
                        pinned_sv = p_sv
                        tip_height = int(page["tip_height"])
                    elif p_tip != pinned_tip or (pinned_sv is not None and p_sv != pinned_sv):
                        if req_tip_id is not None:
                            return None  # Caller explicitly pinned a state that has moved -> 409
                        ok_snap = False
                        break
                    else:
                        if tip_height is None:
                            tip_height = int(page["tip_height"])

                    def mature(u):
                        return not u["is_coinbase"] or int(u["created_height"]) + COINBASE_MATURITY <= tip_height + 1

                    rows = page["items"]
                    if len(rows) > 256 or (not rows and page.get("next_cursor")):
                        raise RuntimeError("invalid_page")
                    for u in rows:
                        op_key = (str(u.get("txid", "")).lower(), int(u.get("vout", -1)))
                        if op_key[0] and op_key[1] >= 0:
                            if op_key in seen_outpoints:
                                raise RuntimeError("duplicate_outpoint")
                            seen_outpoints.add(op_key)
                        amount = int(u["amount_atomic"])
                        if amount < 0:
                            raise RuntimeError("invalid_amount")
                        total += amount
                        count += 1
                        if not mature(u):
                            immature += amount
                    utxos.extend(rows)
                    if len(utxos) > 128:
                        utxos.sort(key=lambda u: (mature(u), int(u["amount_atomic"])), reverse=True)
                        del utxos[128:]
                    if count > 262144:
                        raise RuntimeError("summary_scan_budget_exceeded")
                    cursor = page.get("next_cursor")
                    if not cursor:
                        break
                if ok_snap:
                    _, st = self._fetch_node("/v1/status")
                    tip = st.get("active_tip") or {}
                    if tip.get("id") == pinned_tip and tip.get("height") == tip_height:
                        return st, pinned_tip, pinned_sv, tip_height, utxos, total, immature, count
                    if req_tip_id is not None:
                        return None
            raise RuntimeError("stale_snapshot")

        def do_HEAD(self):
            self._head_only = True
            try:
                self.do_GET()
            finally:
                self._head_only = False

        def do_GET(self):
            now_utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
            parsed = urllib.parse.urlsplit(self.path)
            path = parsed.path
            qs = urllib.parse.parse_qs(parsed.query)

            if path == "/":
                body = HTML_PAGE.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return

            if path == "/readyz":
                try:
                    code, status = self._fetch_node("/v1/status")
                    ok = testnet_ready(code, status, expected_chain_id, expected_genesis_id)
                except Exception:
                    ok = False
                self._send_json(200 if ok else 503, {"ready": ok, "version": GATEWAY_VERSION})
                return

            if path == "/healthz":
                self._send_json(200, {
                    "ok": True,
                    "version": GATEWAY_VERSION,
                    "network": EXPECTED_NETWORK,
                    "source_node_id": node_id,
                    "source_role": role,
                    "fetched_at_utc": now_utc,
                })
                return

            if path == "/api/network/hashrate":
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                try:
                    _, hr = self._fetch_node("/v1/network/hashrate")
                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "hashrate": hr,
                    })
                except urllib.error.HTTPError as e:
                    self._send_json(e.code, {"error": "hashrate_unavailable", "fetched_at_utc": now_utc})
                except Exception:
                    self._send_json(503, {"error": "node_unavailable", "fetched_at_utc": now_utc})
                return

            if path in ("/api/v1/gateway-status", "/api/pilot-status", "/api/status"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                try:
                    _, st = self._fetch_node("/v1/status")
                    health = compute_health(st)
                    is_stale, stale_reason = bool(health["stale"]), str(health["stale_reason"])
                    resp = {
                        "schema_version": STATUS_SCHEMA_V2,
                        "observation_scope": "single_node_gateway",
                        "version": GATEWAY_VERSION,
                        "git_revision": BUILD_GIT_REV,
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": is_stale,
                        "stale_reason": stale_reason,
                        "health": health,
                        "trust_notice": "Gateway client does not validate blocks independently",
                        "network": st.get("network"),
                        "chain_id": st.get("chain_id"),
                        "genesis_id": st.get("genesis_id"),
                        "active_tip": st.get("active_tip"),
                        "peer_count": st.get("peer_count"),
                        "active_nodes_count": st.get("active_nodes_count", st.get("peer_count")),
                        "active_nodes_scope": st.get("active_nodes_scope", "directly_connected_to_this_node"),
                        "best_peer_work_hex": st.get("best_peer_work_hex"),
                        "last_fresh_contact_unix": st.get("last_fresh_contact_unix"),
                        "last_transport_pong_unix": st.get("last_transport_pong_unix"),
                        "last_chain_check_unix": st.get("last_chain_check_unix"),
                        "last_accepted_block_unix": st.get("last_accepted_block_unix"),
                        "responsive_peer_count": st.get("responsive_peer_count"),
                        "storage_health": st.get("storage_health"),
                        "stalled": st.get("stalled", False),
                        "target_block_spacing_secs": st.get("target_block_spacing_secs", TARGET_BLOCK_SPACING_SECS),
                        "ready": st.get("ready"),
                        "pruned_below_height": st.get("pruned_below_height"),
                        "prune_error_count": st.get("prune_error_count", 0),
                    }
                    if path == "/api/pilot-status":
                        resp["deprecated_alias"] = True
                        resp["canonical_path"] = "/api/v1/gateway-status"
                    elif path == "/api/status":
                        resp["deprecated_alias"] = True
                        resp["canonical_path"] = "/api/v1/gateway-status"
                    self._send_json(200, resp)
                except Exception:
                    self._send_json(503, {
                        "schema_version": STATUS_SCHEMA_V2,
                        "observation_scope": "single_node_gateway",
                        "version": GATEWAY_VERSION,
                        "git_revision": BUILD_GIT_REV,
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "stale_reason": "node_unavailable",
                        "error": "node_unavailable",
                    })
                return

            if path.startswith("/api/wallet/") and path.endswith("/utxos"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                owner_hex = path[len("/api/wallet/"):-len("/utxos")]
                if not OWNER_RE.match(owner_hex):
                    self._send_json(400, {"error": "invalid_owner"})
                    return
                owner_hex = owner_hex.lower()
                req_tip = qs.get("tip_id", [None])[0]
                req_sv_s = qs.get("state_version", [None])[0]
                req_sv = None
                if req_sv_s is not None:
                    try:
                        req_sv = int(req_sv_s)
                    except ValueError:
                        self._send_json(400, {"error": "invalid_state_version"})
                        return
                try:
                    req_offset = max(0, int(qs.get("offset", ["0"])[0]))
                    req_limit = max(1, min(256, int(qs.get("limit", ["128"])[0])))
                except ValueError:
                    self._send_json(400, {"error": "invalid_pagination"})
                    return
                try:
                    snap = self._fetch_owner_utxos(owner_hex, req_tip, req_sv)
                    if snap is None:
                        self._send_json(409, {"error": "pinned_state_moved", "fetched_at_utc": now_utc})
                        return
                    st, pinned_tip, pinned_sv, tip_height, utxos, total_atomic, immature_atomic, count = snap
                    health = compute_health(st)
                    is_stale, stale_reason = bool(health["stale"]), str(health["stale_reason"])
                    _, mp = self._fetch_node("/v1/mempool/status")
                    if mp.get("tip_id") != pinned_tip:
                        mp = {}
                    page_utxos = utxos[req_offset:req_offset + req_limit]
                    next_off = req_offset + len(page_utxos) if req_offset + len(page_utxos) < len(utxos) else None
                    self._send_json(200, {
                        "schema": "upow-remote-utxos-v2",
                        "source_node_id": node_id,
                        "source_role": role,
                        "source_kind": "trusted_remote_gateway",
                        "locally_verified": False,
                        "fetched_at_utc": now_utc,
                        "stale": is_stale,
                        "stale_reason": stale_reason,
                        "health": health,
                        "observation_confidence": health["observation_confidence"],
                        "spendable_status": "stale_read_only" if is_stale else "fresh",
                        "recovery_hint": health["recovery_hint"],
                        "network": st.get("network"),
                        "chain_id": st.get("chain_id"),
                        "genesis_id": st.get("genesis_id"),
                        "tip_id": pinned_tip,
                        "tip_height": tip_height,
                        "state_version": pinned_sv,
                        "min_fee_per_byte_num": mp.get("min_fee_per_byte_num", 0),
                        "min_fee_per_byte_den": mp.get("min_fee_per_byte_den", 1),
                        "owner_hex": owner_hex,
                        "utxos": page_utxos,
                        "offset": req_offset,
                        "limit": req_limit,
                        "next_offset": next_off,
                        "total_confirmed_atomic": str(total_atomic),
                        "immature_atomic": str(immature_atomic),
                        "candidate_subset": count > len(utxos),
                        "utxo_count": count,
                    })
                except urllib.error.HTTPError as e:
                    code = 501 if e.code == 501 else (409 if e.code == 409 else 503)
                    self._send_json(code, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "index_disabled" if e.code == 501 else "node_unavailable",
                    })
                except Exception:
                    self._send_json(503, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "node_unavailable",
                    })
                return

            if path.startswith("/api/wallet/") and path.endswith("/activity"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                owner_hex = path[len("/api/wallet/"):-len("/activity")]
                if not OWNER_RE.match(owner_hex):
                    self._send_json(400, {"error": "invalid_owner"})
                    return
                owner_hex = owner_hex.lower()
                direction = str(qs.get("direction", ["all"])[0]).strip().lower()
                if direction not in ("all", "incoming", "outgoing", "reward"):
                    self._send_json(400, {"error": "invalid_direction"})
                    return
                try:
                    req_offset = max(0, int(qs.get("offset", ["0"])[0]))
                    req_limit = max(1, min(100, int(qs.get("limit", ["25"])[0])))
                except ValueError:
                    self._send_json(400, {"error": "invalid_pagination"})
                    return
                try:
                    _, st = self._fetch_node("/v1/status")
                    health = compute_health(st)
                    _, act = self._fetch_node(
                        f"/v1/owners/{owner_hex}/activity?direction={direction}&offset={req_offset}&limit={req_limit}"
                    )
                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "source_kind": "trusted_remote_gateway",
                        "locally_verified": False,
                        "fetched_at_utc": now_utc,
                        "stale": bool(health["stale"]),
                        "stale_reason": str(health["stale_reason"]),
                        "owner": act.get("owner", owner_hex),
                        "tip_id": act.get("tip_id"),
                        "tip_height": act.get("tip_height"),
                        "direction": direction,
                        "offset": req_offset,
                        "limit": req_limit,
                        "next_offset": act.get("next_offset"),
                        "history_complete": bool(act.get("history_complete", False)),
                        "activity": act.get("activity", []),
                    })
                except urllib.error.HTTPError as e:
                    code = 501 if e.code == 501 else (409 if e.code == 409 else 503)
                    self._send_json(code, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "index_disabled" if e.code == 501 else "node_unavailable",
                    })
                except Exception:
                    self._send_json(503, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "node_unavailable",
                    })
                return

            if path.startswith("/api/wallet/") and path.endswith("/summary"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                owner_hex = path[len("/api/wallet/"):-len("/summary")]
                if not OWNER_RE.match(owner_hex):
                    self._send_json(400, {"error": "invalid_owner"})
                    return
                owner_hex = owner_hex.lower()
                req_tip = qs.get("tip_id", [None])[0]
                req_sv_s = qs.get("state_version", [None])[0]
                req_sv = None
                if req_sv_s is not None:
                    try:
                        req_sv = int(req_sv_s)
                    except ValueError:
                        self._send_json(400, {"error": "invalid_state_version"})
                        return
                try:
                    snap = self._fetch_owner_utxos(owner_hex, req_tip, req_sv)
                    if snap is None:
                        self._send_json(409, {"error": "pinned_state_moved", "fetched_at_utc": now_utc})
                        return
                    st, pinned_tip, pinned_sv, tip_height, utxos, total_atomic, immature_atomic, count = snap
                    health = compute_health(st)
                    is_stale, stale_reason = bool(health["stale"]), str(health["stale_reason"])
                    recent_activity = None
                    try:
                        _, act = self._fetch_node(f"/v1/owners/{owner_hex}/activity?direction=all&offset=0&limit=25")
                        if act.get("tip_id") == pinned_tip:
                            recent_activity = act
                    except Exception:
                        recent_activity = None

                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "source_kind": "trusted_remote_gateway",
                        "locally_verified": False,
                        "trust_notice": "Trusted remote data, not verified locally",
                        "fetched_at_utc": now_utc,
                        "stale": is_stale,
                        "stale_reason": stale_reason,
                        "health": health,
                        "observation_confidence": health["observation_confidence"],
                        "spendable_status": "stale_read_only" if is_stale else "fresh",
                        "recovery_hint": health["recovery_hint"],
                        "network": st.get("network"),
                        "chain_id": st.get("chain_id"),
                        "genesis_id": st.get("genesis_id"),
                        "active_tip": st.get("active_tip"),
                        "tip_id": pinned_tip,
                        "tip_height": tip_height,
                        "state_version": pinned_sv,
                        "owner_hex": owner_hex,
                        "balance": {
                            "total_atomic": str(total_atomic),
                            "spendable_atomic": str(total_atomic - immature_atomic),
                            "immature_atomic": str(immature_atomic),
                            "utxo_count": count,
                        },
                        "recent_activity": recent_activity,
                    })
                except urllib.error.HTTPError as e:
                    code = 501 if e.code == 501 else (409 if e.code == 409 else 503)
                    self._send_json(code, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "index_disabled" if e.code == 501 else "node_unavailable",
                    })
                except Exception:
                    self._send_json(503, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "node_unavailable",
                    })
                return

            if path.startswith("/api/tx/"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                txid = path[len("/api/tx/"):]
                if not TXID_RE.match(txid):
                    self._send_json(400, {"error": "invalid_txid"})
                    return
                try:
                    _, st = self._fetch_node("/v1/status")
                    health = compute_health(st)
                    _, tx = self._fetch_node(f"/v1/tx/{txid}/status")
                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": bool(health["stale"]),
                        "stale_reason": str(health["stale_reason"]),
                        "health": health,
                        "archive_coverage": health["archive_coverage"],
                        "tx": tx,
                    })
                except urllib.error.HTTPError as e:
                    # Preserve upstream 404/4xx status and annotate missing history vs pruned.
                    self._send_json(e.code, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": e.code >= 500,
                        "error": "tx_not_found" if e.code == 404 else "node_error",
                        "reason": "tx_not_found_or_pruned" if e.code == 404 else "node_error",
                        "note": "HTTP 404 may indicate missing history on a pruned node or an unknown transaction." if e.code == 404 else "",
                    })
                except Exception:
                    self._send_json(503, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": True,
                        "error": "node_unavailable",
                    })
                return

            self._send_json(404, {"error": "not_found"})

        def _call_work_ipc(self, req_payload: dict) -> dict:
            if work_ipc_fn is not None:
                return work_ipc_fn(req_payload)
            return _node_miner_ipc_call(node_ipc, node_ipc_token, req_payload)

        def do_POST(self):
            path = urllib.parse.urlsplit(self.path).path
            if path in ("/api/work/lease", "/api/work/submit"):
                is_public = self._is_trusted_public_edge()
                client = self._client_key()
                if not self._rate_allow(f"work:{client}", max_per_min=120):
                    self._send_json(
                        429,
                        {"error": "work_rate_limited"},
                        extra_headers={"Retry-After": "2"},
                    )
                    return
                if (not is_public and not work_token_file) or (not node_ipc and work_ipc_fn is None):
                    self._send_json(403, {"error": "work_provider_disabled"})
                    return
                ok, reason, tok_exp = (True, "", 0) if is_public else _check_work_bearer(
                    self.headers, work_token_file, work_ttl_secs
                )
                if not ok:
                    self._send_json(401, {"error": reason})
                    return
                if self.headers.get("Transfer-Encoding"):
                    self._send_json(400, {"error": "transfer_encoding_unsupported"})
                    return
                cl_vals = self.headers.get_all("Content-Length") or []
                if len(cl_vals) > 1:
                    self._send_json(400, {"error": "duplicate_content_length"})
                    return
                try:
                    length = int(cl_vals[0]) if cl_vals else 0
                except ValueError:
                    self._send_json(400, {"error": "invalid_content_length"})
                    return
                if length <= 0:
                    self._send_json(400, {"error": "empty_body"})
                    return
                if length > 8192:
                    self._send_json(413, {"error": "body_too_large"})
                    return
                try:
                    body = json.loads(self.rfile.read(length).decode("utf-8"))
                except Exception:
                    self._send_json(400, {"error": "invalid_json"})
                    return
                if not isinstance(body, dict) or any(
                    type(body.get(k, 1)) is not int for k in ("nonce_span", "lease_secs")
                ):
                    self._send_json(400, {"error": "invalid_request"})
                    return

                now = time.monotonic()
                with state_lock:
                    expired_keys = [k for k, (_, dl, _) in leases.items() if dl <= now]
                    for k in expired_keys:
                        leases.pop(k, None)

                if path == "/api/work/lease":
                    payout = str(body.get("payout_address", "")).strip()
                    try:
                        owner_hex = _decode_ut21_owner_hex(payout)
                    except ValueError as e:
                        self._send_json(400, {"error": "invalid_payout_address", "detail": str(e)})
                        return
                    lease_secs = max(5, min(60, int(body.get("lease_secs", 30))))
                    nonce_span = max(1, min(1024, int(body.get("nonce_span", 64))))
                    # Reserve a placeholder slot atomically under state_lock BEFORE IPC (prevents TOCTOU race!)
                    placeholder = f"__pending__{secrets.token_hex(12)}"
                    with state_lock:
                        if len(leases) >= max_global_leases:
                            self._send_json(
                                429,
                                {"error": "work_capacity_full"},
                                extra_headers={"Retry-After": "2"},
                            )
                            return
                        client_active = sum(1 for (c, _, _) in leases.values() if c == client)
                        if client_active >= max_leases_per_client:
                            self._send_json(
                                429,
                                {"error": "client_lease_limit"},
                                extra_headers={"Retry-After": "2"},
                            )
                            return
                        leases[placeholder] = (client, now + 15.0, "")
                    promoted = False
                    try:
                        ms = self._call_work_ipc({"type": "get_node_mining_status"})
                        if ms.get("type") != "node_mining_status":
                            self._send_json(503, {"error": "node_status_unavailable"})
                            return
                        ready_reason = str(ms.get("ready_reason") or "").strip()
                        if int(ms.get("peer_count", 1)) <= 0 or ready_reason == "no_connected_peers":
                            self._send_json(503, {"error": "no_connected_peers", "reason": "no_connected_peers"})
                            return
                        if ready_reason == "storage_not_ready":
                            self._send_json(503, {"error": "storage_not_ready", "reason": "storage_not_ready"})
                            return
                        if ms.get("syncing") or not ms.get("ready"):
                            reason = ready_reason if ready_reason and ready_reason != "ready" else "syncing_candidate_branch"
                            self._send_json(503, {"error": reason, "reason": reason})
                            return
                        job_resp = self._call_work_ipc({
                            "type": "get_mining_job",
                            "payout_owner_hex": owner_hex,
                            "lease_secs": lease_secs,
                            "nonce_span": nonce_span,
                        })
                        if job_resp.get("type") != "job_issued":
                            self._send_json(
                                429 if job_resp.get("type") == "busy" else 503,
                                {"error": "job_unavailable"},
                                extra_headers={"Retry-After": "2"},
                            )
                            return
                        _, st = self._fetch_node("/v1/status")
                        tip = st.get("active_tip") or {}
                        leased_chain = job_resp.get("chain_id_hex") or st.get("chain_id")
                        if (
                            job_resp.get("parent_id_hex") != tip.get("id")
                            or job_resp.get("height") != tip.get("height", -1) + 1
                            or not st.get("chain_id")
                            or leased_chain != st["chain_id"]
                        ):
                            self._send_json(409, {"error": "work_tip_changed"})
                            return

                        real_job_id = str(job_resp["job_id"])
                        opaque_handle = secrets.token_urlsafe(24)
                        ns_int = parse_lossless_u64(
                            job_resp.get("nonce_start_str", job_resp.get("nonce_start", 0))
                        )
                        nc_int = parse_lossless_u64(
                            job_resp.get("nonce_count_str", job_resp.get("nonce_count", nonce_span))
                        )
                        out_job = dict(job_resp)
                        out_job.pop("type", None)
                        out_job.update({
                            "schema_version": 2,
                            "job_id": opaque_handle,
                            "nonce_start_str": str(ns_int),
                            "nonce_count_str": str(nc_int),
                            "nonce_start": str(ns_int),
                            "nonce_count": str(nc_int),
                            "payout_address": payout,
                            "expected_payout_owner_hex": owner_hex,
                            "chain_id_hex": st["chain_id"],
                            "genesis_id_hex": st.get("genesis_id"),
                            "source_node_id": node_id,
                            "source_role": role,
                            "token_expires_at_unix": tok_exp,
                        })
                        with state_lock:
                            leases.pop(placeholder, None)
                            leases[opaque_handle] = (client, time.monotonic() + lease_secs, real_job_id)
                            promoted = True
                        self._send_json(200, out_job)
                    except Exception:
                        self._send_json(503, {"error": "work_provider_unavailable"})
                    finally:
                        if not promoted:
                            with state_lock:
                                leases.pop(placeholder, None)
                    return

                # /api/work/submit
                handle = str(body.get("job_id", "")).strip()
                nonce_raw = body.get("nonce_str") if "nonce_str" in body else body.get("nonce")
                if not handle:
                    self._send_json(400, {"error": "invalid_candidate"})
                    return
                try:
                    nonce = parse_lossless_u64(nonce_raw)
                except ValueError:
                    self._send_json(400, {"error": "invalid_nonce"})
                    return
                with state_lock:
                    entry = leases.get(handle)
                    if not entry or entry[0] != client:
                        self._send_json(200, {"status": "expired_or_unknown_job"})
                        return
                    leases.pop(handle, None)
                    real_job_id = entry[2]
                try:
                    sub = self._call_work_ipc({
                        "type": "submit_candidate",
                        "job_id": real_job_id,
                        "nonce": nonce,
                        "nonce_str": str(nonce),
                    })
                    out = dict(sub)
                    out.pop("type", None)
                    out["source_node_id"] = node_id
                    self._send_json(200, out)
                except Exception:
                    self._send_json(503, {"error": "work_provider_unavailable"})
                return

            if path != "/api/tx/submit-signed":
                self._send_json(404, {"error": "not_found"})
                return
            is_public = self._is_trusted_public_edge()
            if not node_bearer or (not is_public and not gateway_submit_token):
                self._send_json(403, {"error": "submit_disabled"})
                return
            if not is_public and not _check_bearer(self.headers, gateway_submit_token):
                self._send_json(401, {"error": "unauthorized"})
                return
            client = self._client_key()
            if not self._rate_allow(f"tx:{client}", max_per_min=30):
                self._send_json(429, {"error": "rate_limited"}, extra_headers={"Retry-After": "2"})
                return
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                self._send_json(400, {"error": "invalid_content_length"})
                return
            if length <= 0 or length > 512 * 1024:
                self._send_json(413, {"error": "invalid_body_size"})
                return
            raw = self.rfile.read(length)
            # LIVE02 / K02: Gate submit-signed strictly on live tx_ready && !stale.
            try:
                _, st = self._fetch_node("/v1/status")
                health = compute_health(st)
            except Exception:
                self._send_json(
                    503,
                    {
                        "error": "node_unavailable",
                        "tx_ready": False,
                        "stale": True,
                        "stale_reason": "node_unavailable",
                        "recovery_hint": "Retry after node connectivity recovers.",
                    },
                    extra_headers={"Retry-After": "5"},
                )
                return
            if not health["tx_ready"] or health["stale"]:
                self._send_json(
                    503,
                    {
                        "error": "node_not_tx_ready",
                        "tx_ready": bool(health["tx_ready"]),
                        "stale": bool(health["stale"]),
                        "stale_reason": str(health["stale_reason"]),
                        "recovery_hint": str(health["recovery_hint"]),
                    },
                    extra_headers={"Retry-After": "5"},
                )
                return
            req = urllib.request.Request(
                f"{node_api_url}/v1/tx/submit",
                data=raw,
                method="POST",
                headers={
                    "Content-Type": "application/octet-stream",
                    "Authorization": f"Bearer {node_bearer}",
                },
            )
            try:
                with urllib.request.urlopen(req, timeout=5) as r:
                    self._send_json(r.status, json.loads(r.read().decode("utf-8")))
            except urllib.error.HTTPError as e:
                detail = "node_rejected"
                try:
                    detail = json.loads(e.read().decode("utf-8")).get("error", detail)
                except Exception:
                    pass
                self._send_json(e.code, {"error": detail})
            except Exception:
                self._send_json(503, {"error": "node_unavailable"})

    return GatewayHandler


def build_tls_server_context(cert_path: str | None = None, key_path: str | None = None) -> ssl.SSLContext:
    """Create hardened TLS server context preferring TLS 1.3 with TLS 1.2 minimum (PQ04)."""
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    if hasattr(ssl.TLSVersion, "TLSv1_3"):
        ctx.maximum_version = ssl.TLSVersion.TLSv1_3
    ctx.options |= getattr(ssl, "OP_NO_COMPRESSION", 0)
    ctx.options |= getattr(ssl, "OP_CIPHER_SERVER_PREFERENCE", 0)
    try:
        ctx.set_ciphers(
            "ECDHE-ECDSA-AES256-GCM-SHA384:ECDHE-RSA-AES256-GCM-SHA384:"
            "ECDHE-ECDSA-CHACHA20-POLY1305:ECDHE-RSA-CHACHA20-POLY1305:"
            "ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256"
        )
    except ssl.SSLError:
        pass
    if cert_path and key_path:
        ctx.load_cert_chain(certfile=cert_path, keyfile=key_path)
    return ctx


def main():
    ap = argparse.ArgumentParser(description=f"U-PoW {GATEWAY_VERSION} Narrow Testnet Gateway")
    ap.add_argument("--listen", default="127.0.0.1:8443")
    ap.add_argument("--node-api", default="http://127.0.0.1:14202")
    ap.add_argument("--node-token-file")
    ap.add_argument("--gateway-read-token-file")
    ap.add_argument("--tailscale-read", action="store_true",
                    help="Allow read-only calls authenticated by a local Tailscale Serve proxy")
    ap.add_argument("--gateway-submit-token-file")
    ap.add_argument("--node-ipc", default="")
    ap.add_argument("--node-ipc-token-file", default="")
    ap.add_argument("--miner-work-token-file", default="")
    ap.add_argument("--miner-work-ttl-secs", type=int, default=900)
    ap.add_argument("--tls-cert")
    ap.add_argument("--tls-key")
    ap.add_argument("--node-id", default="node-1")
    ap.add_argument("--role", default="archive")
    ap.add_argument("--public-edge", action="store_true",
                    help="Allow public clients through a rate-limited loopback proxy setting X-Upow-Client")
    ap.add_argument("--trust-proxy", action="store_true",
                    help="Trust X-Forwarded-For strictly from loopback connections")
    args = ap.parse_args()
    if not (args.node_api.startswith("http://127.0.0.1:") or args.node_api.startswith("http://[::1]:")):
        raise SystemExit("ERROR: --node-api must be loopback only")
    if bool(args.tls_cert) != bool(args.tls_key):
        raise SystemExit("ERROR: --tls-cert and --tls-key must be provided together")
    node_tok = open(args.node_token_file, encoding="utf-8").read().strip() if args.node_token_file else ""
    read_tok = open(args.gateway_read_token_file, encoding="utf-8").read().strip() if args.gateway_read_token_file else ""
    gw_tok = open(args.gateway_submit_token_file, encoding="utf-8").read().strip() if args.gateway_submit_token_file else ""
    node_ipc_tok = open(args.node_ipc_token_file, encoding="utf-8").read().strip() if args.node_ipc_token_file else ""
    host, port_s = args.listen.rsplit(":", 1)
    if args.tailscale_read and host != "127.0.0.1":
        raise SystemExit("ERROR: --tailscale-read requires a loopback listener")
    if host != "127.0.0.1":
        raise SystemExit("Use a loopback gateway behind the TLS router")
    with urllib.request.urlopen(args.node_api.rstrip("/") + "/v1/status", timeout=4) as response:
        st = json.load(response)
    if st.get("chain_id") != EXPECTED_CHAIN_ID or st.get("genesis_id") != EXPECTED_GENESIS_ID:
        raise SystemExit("Wrong gateway network (expected UPOW-TESTNET-2)")
    srv = _BoundedThreadingHTTPServer(
        (host, int(port_s)),
        make_handler(
            args.node_api.rstrip("/"),
            node_tok,
            read_tok,
            gw_tok,
            args.node_id,
            args.role,
            node_ipc=args.node_ipc,
            node_ipc_token=node_ipc_tok,
            work_token_file=args.miner_work_token_file,
            work_ttl_secs=args.miner_work_ttl_secs,
            tailscale_read=args.tailscale_read,
            public_edge=args.public_edge,
            trust_proxy=args.trust_proxy,
        ),
    )
    scheme = "http"
    if args.tls_cert and args.tls_key:
        ctx = build_tls_server_context(args.tls_cert, args.tls_key)
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
        scheme = "https"
    print(f"PILOT_GATEWAY_READY v{GATEWAY_VERSION} {scheme}://{host}:{port_s} node_id={args.node_id} role={args.role} read_auth={bool(read_tok)} public_edge={args.public_edge}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
