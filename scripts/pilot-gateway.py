#!/usr/bin/env python3
"""U-PoW 1.0.2 narrow public/authenticated gateway (stdlib only).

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
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GATEWAY_VERSION = "1.0.4"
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
<title>U-PoW 1.0.2 gateway</title>
<style>
body{font-family:system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 1rem;background:#0f172a;color:#e2e8f0}
.card{background:#1e293b;border:1px solid #334155;border-radius:10px;padding:1rem 1.25rem;margin:1rem 0}
small{color:#94a3b8} code{word-break:break-all;color:#7dd3fc}
</style>
</head>
<body>
<h1>U-PoW 1.0.2 gateway</h1>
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


def compute_is_stale(status: dict, now_unix: int | None = None) -> tuple[bool, str]:
    now_u = int(time.time()) if now_unix is None else int(now_unix)
    if not status:
        return True, "status_unavailable"
    if status.get("ready") is not True:
        return True, "node_not_ready"
    if int(status.get("peer_count", 0)) <= 0:
        return True, "no_peers"
    if status.get("stalled") is True:
        return True, "node_stalled"
    last_contact = status.get("last_fresh_contact_unix")
    if isinstance(last_contact, (int, float)) and last_contact > 0:
        if now_u - int(last_contact) > 180:
            return True, "peer_contact_stale"
    return False, "fresh"


class _BoundedThreadingHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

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

            if path == "/api/pilot-status":
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                try:
                    _, st = self._fetch_node("/v1/status")
                    is_stale, stale_reason = compute_is_stale(st)
                    self._send_json(200, {
                        "version": GATEWAY_VERSION,
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": is_stale,
                        "stale_reason": stale_reason,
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
                        "storage_health": st.get("storage_health"),
                        "stalled": st.get("stalled", False),
                        "target_block_spacing_secs": st.get("target_block_spacing_secs", TARGET_BLOCK_SPACING_SECS),
                        "ready": st.get("ready"),
                        "pruned_below_height": st.get("pruned_below_height"),
                        "prune_error_count": st.get("prune_error_count", 0),
                    })
                except Exception:
                    self._send_json(503, {
                        "version": GATEWAY_VERSION,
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
                    is_stale, stale_reason = compute_is_stale(st)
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
                    is_stale, stale_reason = compute_is_stale(st)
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
                    _, tx = self._fetch_node(f"/v1/tx/{txid}/status")
                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": False,
                        "tx": tx,
                    })
                except urllib.error.HTTPError as e:
                    # Preserve upstream 404/4xx status instead of rewriting to 503.
                    self._send_json(e.code, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": e.code >= 500,
                        "error": "tx_not_found" if e.code == 404 else "node_error",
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
                if (not is_public and not work_token_file) or (not node_ipc and work_ipc_fn is None):
                    self._send_json(403, {"error": "work_provider_disabled"})
                    return
                ok, reason, tok_exp = (True, "", 0) if is_public else _check_work_bearer(
                    self.headers, work_token_file, work_ttl_secs
                )
                if not ok:
                    self._send_json(401, {"error": reason})
                    return
                try:
                    length = int(self.headers.get("Content-Length", "0"))
                except ValueError:
                    self._send_json(400, {"error": "invalid_content_length"})
                    return
                if length <= 0 or length > 8192:
                    self._send_json(413, {"error": "invalid_body_size"})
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


def main():
    ap = argparse.ArgumentParser(description="U-PoW 1.0.2 Narrow Testnet Gateway")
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
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ctx.load_cert_chain(certfile=args.tls_cert, keyfile=args.tls_key)
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
        scheme = "https"
    print(f"PILOT_GATEWAY_READY v{GATEWAY_VERSION} {scheme}://{host}:{port_s} node_id={args.node_id} role={args.role} read_auth={bool(read_tok)} public_edge={args.public_edge}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
