#!/usr/bin/env python3
"""U-PoW Phase 8.8 / 8.8.1 narrow authenticated pilot gateway (stdlib only).

Security properties:
- Proxies strictly to a loopback `upow-cli` HTTP API (`127.0.0.1` / `::1`).
- NEVER exposes the node's Bearer token, wallet keys, raw RPC, or miner controls.
- Optional TLS (`--tls-cert` + `--tls-key`) for authenticated HTTPS over private VPN/LAN.
- Optional read Bearer auth (`--gateway-read-token-file`) for closed pilot status routes.
- Optional `POST /api/tx/submit-signed` requires a SEPARATE gateway submit Bearer token
  (distinct from both node token and read token) and forwards only canonical signed tx bytes.
- Every response includes `source_node_id`, `source_role`, `fetched_at_utc`, and `stale`.
"""

import argparse
import datetime
import hmac
import json
import os
import re
import socket
import ssl
import struct
import tempfile
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

TXID_RE = re.compile(r"^[0-9a-fA-F]{96}$")
OWNER_RE = re.compile(r"^[0-9a-fA-F]{96}$")
COINBASE_MATURITY = 100
_BECH32M_CONST = 0x2BC830A3
_BECH32_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
_IPC_MAGIC = b"UPI1"
_IPC_VERSION = 1
_MAX_IPC_BYTES = 64 * 1024

HTML_PAGE = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>U-PoW private network status</title>
<style>
body{font-family:system-ui,sans-serif;max-width:720px;margin:2rem auto;padding:0 1rem;background:#0f172a;color:#e2e8f0}
.card{background:#1e293b;border:1px solid #334155;border-radius:10px;padding:1rem 1.25rem;margin:1rem 0}
small{color:#94a3b8} code{word-break:break-all;color:#7dd3fc}
</style>
</head>
<body>
<h1>U-PoW network monitor</h1>
<div class="card"><small>This view relies on the gateway node. It does not validate blocks independently.</small><pre id="st">Read-only gateway ready. Status requires authorized access to /api/pilot-status.</pre></div>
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


def _decode_udv1_owner_hex(addr: str) -> str:
    s = addr.strip()
    if len(s) != 89 or not s.startswith("udv1") or s != s.lower():
        raise ValueError("invalid devnet udv1 address")
    data = []
    for ch in s[4:]:
        idx = _BECH32_CHARSET.find(ch)
        if idx < 0:
            raise ValueError("invalid bech32m char")
        data.append(idx)
    hrp_exp = [ord(c) >> 5 for c in "udv"] + [0] + [ord(c) & 31 for c in "udv"]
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


def testnet_ready(code, status):
    return (
        code == 200
        and status.get("network") == "UPOW-TESTNET-1"
        and status.get("chain_id") == "7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076"
        and status.get("genesis_id") == "d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6"
        and status.get("ready") is True
        and status.get("peer_count", 0) > 0
        and status.get("active_tip", {}).get("height", 0) > 0
    )


def make_handler(node_api_url: str, node_bearer: str, gateway_read_token: str,
                 gateway_submit_token: str, node_id: str, role: str,
                 node_ipc: str = "", node_ipc_token: str = "",
                 work_token_file: str = "", work_ttl_secs: int = 900,
                 work_ipc_fn=None, tailscale_read: bool = False):
    class GatewayHandler(BaseHTTPRequestHandler):
        def log_message(self, *_): pass

        def _authorized_read(self):
            if tailscale_read:
                return bool(self.headers.get("Tailscale-User-Login", "").strip()) or (
                    bool(gateway_read_token) and _check_bearer(self.headers, gateway_read_token)
                )
            return _check_bearer(self.headers, gateway_read_token)

        def _send_json(self, code: int, obj: dict):
            body = json.dumps(obj).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _fetch_node(self, path: str):
            with urllib.request.urlopen(f"{node_api_url}{path}", timeout=4) as r:
                return r.status, json.loads(r.read().decode("utf-8"))

        def _fetch_owner_utxos(self, owner_hex: str):
            pinned_tip = None
            pinned_sv = None
            tip_height = None
            utxos = []
            for _attempt in range(3):
                cursor = None
                pinned_tip = None
                pinned_sv = None
                utxos = []
                total = immature = count = 0
                ok_snap = True
                while True:
                    q = f"/v1/owners/{owner_hex}/utxos?limit=256"
                    if cursor:
                        q += f"&cursor={cursor}"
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
                    elif p_tip != pinned_tip or p_sv != pinned_sv:
                        ok_snap = False
                        break
                    # Balance covers the entire pinned snapshot. A transaction uses at
                    # most 128 inputs. Bound transfer candidates independently of balance.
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
            raise RuntimeError("stale_snapshot")

        def do_GET(self):
            now_utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
            if self.path == "/":
                body = HTML_PAGE.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.send_header("X-Content-Type-Options", "nosniff")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return

            if self.path == "/readyz":
                try:
                    code, status = self._fetch_node("/v1/status")
                    ok = testnet_ready(code, status)
                except Exception:
                    ok = False
                self._send_json(200 if ok else 503, {"ready": ok})
                return

            if self.path == "/healthz":
                self._send_json(200, {
                    "ok": True,
                    "source_node_id": node_id,
                    "source_role": role,
                    "fetched_at_utc": now_utc,
                })
                return

            if self.path == "/api/pilot-status":
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                try:
                    _, st = self._fetch_node("/v1/status")
                    self._send_json(200, {
                        "source_node_id": node_id,
                        "source_role": role,
                        "fetched_at_utc": now_utc,
                        "stale": False,
                        "trust_notice": "Gateway client does not validate blocks independently",
                        "network": st.get("network"),
                        "active_tip": st.get("active_tip"),
                        "peer_count": st.get("peer_count"),
                        "ready": st.get("ready"),
                        "pruned_below_height": st.get("pruned_below_height"),
                        "prune_error_count": st.get("prune_error_count", 0),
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

            if self.path.startswith("/api/wallet/") and self.path.split("?", 1)[0].endswith("/utxos"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                clean_path = self.path.split("?", 1)[0]
                owner_hex = clean_path[len("/api/wallet/"):-len("/utxos")]
                if not OWNER_RE.match(owner_hex):
                    self._send_json(400, {"error": "invalid_owner"})
                    return
                owner_hex = owner_hex.lower()
                try:
                    st, pinned_tip, pinned_sv, tip_height, utxos, total_atomic, immature_atomic, count = self._fetch_owner_utxos(owner_hex)
                    _, mp = self._fetch_node("/v1/mempool/status")
                    if mp.get("tip_id") != pinned_tip:
                        mp = {}
                    self._send_json(200, {
                        "schema": "upow-remote-utxos-v1",
                        "source_node_id": node_id,
                        "source_role": role,
                        "source_kind": "trusted_remote_gateway",
                        "locally_verified": False,
                        "fetched_at_utc": now_utc,
                        "stale": False,
                        "network": st.get("network"),
                        "chain_id": st.get("chain_id"),
                        "genesis_id": st.get("genesis_id"),
                        "tip_id": pinned_tip,
                        "tip_height": tip_height,
                        "state_version": pinned_sv,
                        "min_fee_per_byte_num": mp.get("min_fee_per_byte_num", 0),
                        "min_fee_per_byte_den": mp.get("min_fee_per_byte_den", 1),
                        "owner_hex": owner_hex,
                        "utxos": utxos, "candidate_subset": count > len(utxos), "utxo_count": count,
                    })
                except urllib.error.HTTPError as e:
                    code = 501 if e.code == 501 else 503
                    self._send_json(code, {"source_node_id": node_id, "source_role": role, "fetched_at_utc": now_utc, "stale": True, "error": "index_disabled" if e.code == 501 else "node_unavailable"})
                except Exception:
                    self._send_json(503, {"source_node_id": node_id, "source_role": role, "fetched_at_utc": now_utc, "stale": True, "error": "node_unavailable"})
                return

            if self.path.startswith("/api/wallet/") and self.path.split("?", 1)[0].endswith("/summary"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                clean_path = self.path.split("?", 1)[0]
                owner_hex = clean_path[len("/api/wallet/"):-len("/summary")]
                if not OWNER_RE.match(owner_hex):
                    self._send_json(400, {"error": "invalid_owner"})
                    return
                owner_hex = owner_hex.lower()
                try:
                    st, pinned_tip, pinned_sv, tip_height, utxos, total_atomic, immature_atomic, count = self._fetch_owner_utxos(owner_hex)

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
                        "stale": False,
                        "network": st.get("network"),
                        "chain_id": st.get("chain_id"),
                        "genesis_id": st.get("genesis_id"),
                        "active_tip": st.get("active_tip"),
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
                    code = 501 if e.code == 501 else 503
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

            if self.path.startswith("/api/tx/"):
                if not self._authorized_read():
                    self._send_json(401, {"error": "unauthorized_read"})
                    return
                txid = self.path[len("/api/tx/"):].split("?", 1)[0]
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
            if self.path in ("/api/work/lease", "/api/work/submit"):
                if not work_token_file or (not node_ipc and work_ipc_fn is None):
                    self._send_json(403, {"error": "work_provider_disabled"})
                    return
                ok, reason, tok_exp = _check_work_bearer(self.headers, work_token_file, work_ttl_secs)
                if not ok:
                    self._send_json(401, {"error": reason})
                    return
                length = int(self.headers.get("Content-Length", "0"))
                if length <= 0 or length > 8192:
                    self._send_json(413, {"error": "invalid_body_size"})
                    return
                try:
                    body = json.loads(self.rfile.read(length).decode("utf-8"))
                except Exception:
                    self._send_json(400, {"error": "invalid_json"})
                    return
                if self.path == "/api/work/lease":
                    payout = str(body.get("payout_address", "")).strip()
                    try:
                        owner_hex = _decode_udv1_owner_hex(payout)
                    except ValueError:
                        self._send_json(400, {"error": "invalid_payout_address"})
                        return
                    lease_secs = max(5, min(60, int(body.get("lease_secs", 30))))
                    nonce_span = max(1, min(1024, int(body.get("nonce_span", 64))))
                    try:
                        ms = self._call_work_ipc({"type": "get_node_mining_status"})
                        if ms.get("type") != "node_mining_status":
                            self._send_json(503, {"error": "node_status_unavailable"})
                            return
                        if ms.get("syncing") or not ms.get("ready"):
                            self._send_json(503, {"error": "node_syncing"})
                            return
                        job_resp = self._call_work_ipc({
                            "type": "get_mining_job",
                            "payout_owner_hex": owner_hex,
                            "lease_secs": lease_secs,
                            "nonce_span": nonce_span,
                        })
                        if job_resp.get("type") != "job_issued":
                            self._send_json(503, {"error": "job_unavailable"})
                            return
                        _, st = self._fetch_node("/v1/status")
                        tip = st.get("active_tip") or {}
                        leased_chain = job_resp.get("chain_id_hex") or st.get("chain_id")
                        if (job_resp.get("parent_id_hex") != tip.get("id")
                                or job_resp.get("height") != tip.get("height", -1) + 1
                                or not st.get("chain_id")
                                or leased_chain != st["chain_id"]):
                            self._send_json(409, {"error": "work_tip_changed"})
                            return
                        out_job = dict(job_resp)
                        out_job.pop("type", None)
                        out_job.update({
                            "payout_address": payout,
                            "chain_id_hex": st["chain_id"],
                            "genesis_id_hex": st.get("genesis_id"),
                            "source_node_id": node_id,
                            "source_role": role,
                            "token_expires_at_unix": tok_exp,
                        })
                        self._send_json(200, out_job)
                    except Exception:
                        self._send_json(503, {"error": "work_provider_unavailable"})
                    return
                job_id = str(body.get("job_id", "")).strip()
                nonce = body.get("nonce")
                if not job_id or not isinstance(nonce, int) or nonce < 0:
                    self._send_json(400, {"error": "invalid_candidate"})
                    return
                try:
                    sub = self._call_work_ipc({
                        "type": "submit_candidate",
                        "job_id": job_id,
                        "nonce": nonce,
                    })
                    out = dict(sub)
                    out.pop("type", None)
                    out["source_node_id"] = node_id
                    self._send_json(200, out)
                except Exception:
                    self._send_json(503, {"error": "work_provider_unavailable"})
                return

            if self.path != "/api/tx/submit-signed":
                self._send_json(404, {"error": "not_found"})
                return
            if not gateway_submit_token:
                self._send_json(403, {"error": "submit_disabled"})
                return
            if not _check_bearer(self.headers, gateway_submit_token):
                self._send_json(401, {"error": "unauthorized"})
                return
            length = int(self.headers.get("Content-Length", "0"))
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
                self._send_json(e.code, {"error": "node_rejected"})
            except Exception:
                self._send_json(503, {"error": "node_unavailable"})

    return GatewayHandler


def _expect_status(req, expected_code: int, label: str):
    try:
        with urllib.request.urlopen(req, timeout=4) as r:
            assert r.status == expected_code, f"{label}: got {r.status}, expected {expected_code}"
            return r.read().decode("utf-8")
    except urllib.error.HTTPError as e:
        assert e.code == expected_code, f"{label}: got {e.code}, expected {expected_code}"
        return e.read().decode("utf-8")


def run_self_test():
    import secrets
    node_secret, gw_read, gw_submit, gw_work = (secrets.token_hex(32) for _ in range(4))
    with tempfile.TemporaryDirectory() as td:
        work_tok_path = os.path.join(td, "work.token")
        with open(work_tok_path, "w", encoding="utf-8") as f:
            json.dump({"token": gw_work, "expires_at_unix": int(time.time()) + 300}, f)

        def mock_ipc(req):
            if req["type"] == "get_node_mining_status":
                return {"type": "node_mining_status", "ready": True, "syncing": False}
            if req["type"] == "get_mining_job":
                return {
                    "type": "job_issued", "job_id": "job123", "node_session_id": "ns1",
                    "chain_id_hex": "1" * 64, "parent_id_hex": "b" * 96, "height": 151,
                    "mining_epoch": 7, "header_hex": "00" * 234, "expected_target_hex": "0f" + "ff" * 31,
                    "nonce_start": 0, "nonce_count": 64,
                    "issued_at_unix": int(time.time()), "expires_at_unix": int(time.time()) + 30,
                    "tx_count": 1, "total_fees_atomic": "0",
                }
            if req["type"] == "submit_candidate":
                return {"type": "candidate_result", "status": "committed", "block_id_hex": "e" * 96, "height": 151, "reason": None}
            return {"type": "error"}

        class MockNode(BaseHTTPRequestHandler):
            def log_message(self, *_): pass
            def do_GET(self):
                if self.path == "/v1/status":
                    body = json.dumps({
                        "network": "UPOW-DEVNET-0.8-A",
                        "chain_id": "1" * 64,
                        "genesis_id": "2" * 96,
                        "active_tip": {"height": 150, "id": "b" * 96},
                        "peer_count": 4, "ready": True, "pruned_below_height": 0, "prune_error_count": 0,
                    }).encode()
                elif self.path == "/v1/mempool/status":
                    body = json.dumps({"min_fee_per_byte_num": 0, "min_fee_per_byte_den": 1}).encode()
                elif self.path.startswith("/v1/owners/" + "a"*96 + "/utxos"):
                    from urllib.parse import parse_qs, urlsplit
                    start = int(parse_qs(urlsplit(self.path).query).get("cursor", ["0"])[0])
                    end = min(start + 256, 18021)
                    body = json.dumps({
                        "tip_id": "b"*96, "tip_height": 150, "state_version": 150,
                        "items": [{"txid": f"{i:096x}", "vout": 0, "amount_atomic": str(i+1),
                                   "created_height": 10, "is_coinbase": True} for i in range(start, end)],
                        "next_cursor": str(end) if end < 18021 else None,
                    }).encode()
                elif self.path.startswith("/v1/owners/") and "/utxos" in self.path:
                    body = json.dumps({
                        "tip_id": "b" * 96, "tip_height": 150, "state_version": 150,
                        "items": [
                            {"txid": "d" * 96, "vout": 0, "amount_atomic": "1000000000", "created_height": 10, "is_coinbase": True},
                            {"txid": "e" * 96, "vout": 0, "amount_atomic": "1000000000", "created_height": 120, "is_coinbase": True},
                        ],
                        "next_cursor": None,
                    }).encode()
                elif self.path.startswith("/v1/owners/") and "/activity" in self.path:
                    body = json.dumps({
                        "tip_id": "b" * 96, "tip_height": 150, "history_complete": True,
                        "source": "node_verified", "activity": [],
                    }).encode()
                elif self.path.startswith("/v1/tx/"):
                    body = json.dumps({"status": "confirmed", "confirmations": 3, "block_id": "c" * 96}).encode()
                else:
                    self.send_response(404); self.end_headers(); return
                self.send_response(200); self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
            def do_POST(self):
                assert self.headers.get("Authorization") == f"Bearer {node_secret}"
                body = json.dumps({"status": "accepted"}).encode()
                self.send_response(200); self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

        ns = HTTPServer(("127.0.0.1", 0), MockNode)
        nt = threading.Thread(target=ns.serve_forever, daemon=True); nt.start()
        gs = HTTPServer(("127.0.0.1", 0), make_handler(
            f"http://127.0.0.1:{ns.server_address[1]}", node_secret, gw_read, gw_submit, "node-1", "archive",
            work_token_file=work_tok_path, work_ttl_secs=300, work_ipc_fn=mock_ipc
        ))
        gt = threading.Thread(target=gs.serve_forever, daemon=True); gt.start()
        try:
            base = f"http://127.0.0.1:{gs.server_address[1]}"
            _expect_status(urllib.request.Request(f"{base}/api/pilot-status"), 401, "unauth read")
            st_raw = _expect_status(urllib.request.Request(
                f"{base}/api/pilot-status", headers={"Authorization": f"Bearer {gw_read}"}
            ), 200, "auth read")
            for sec in (node_secret, gw_read, gw_submit, gw_work):
                assert sec not in st_raw, "token leaked!"
            st = json.loads(st_raw)
            assert st["source_node_id"] == "node-1" and st["stale"] is False

            tx_raw = _expect_status(urllib.request.Request(
                f"{base}/api/tx/{'a'*96}", headers={"Authorization": f"Bearer {gw_read}"}
            ), 200, "auth tx read")
            assert json.loads(tx_raw)["tx"]["status"] == "confirmed"

            _expect_status(urllib.request.Request(f"{base}/api/wallet/{'f'*96}/utxos"), 401, "unauth utxos")
            _expect_status(urllib.request.Request(
                f"{base}/api/wallet/{'f'*96}/utxos", headers={"Authorization": f"Bearer {gw_work}"}
            ), 401, "work token rejected on utxos")
            u_raw = _expect_status(urllib.request.Request(
                f"{base}/api/wallet/{'f'*96}/utxos", headers={"Authorization": f"Bearer {gw_read}"}
            ), 200, "auth utxos")
            u_obj = json.loads(u_raw)
            assert u_obj["locally_verified"] is False and len(u_obj["utxos"]) == 2

            _expect_status(urllib.request.Request(f"{base}/api/wallet/{'f'*96}/summary"), 401, "unauth wallet summary")
            _expect_status(urllib.request.Request(
                f"{base}/api/wallet/badowner/summary", headers={"Authorization": f"Bearer {gw_read}"}
            ), 400, "invalid owner wallet summary")
            w_raw = _expect_status(urllib.request.Request(
                f"{base}/api/wallet/{'f'*96}/summary", headers={"Authorization": f"Bearer {gw_read}"}
            ), 200, "auth wallet summary")
            for sec in (node_secret, gw_read, gw_submit, gw_work):
                assert sec not in w_raw, "token leaked in wallet summary!"
            w = json.loads(w_raw)
            assert w["locally_verified"] is False
            assert w["balance"]["total_atomic"] == "2000000000"
            assert w["balance"]["spendable_atomic"] == "1000000000"
            assert w["balance"]["immature_atomic"] == "1000000000"
            for suffix in ("summary", "utxos"):
                data = json.loads(_expect_status(urllib.request.Request(
                    f"{base}/api/wallet/{'a'*96}/{suffix}", headers={"Authorization": f"Bearer {gw_read}"}
                ), 200, "large wallet pagination"))
                if suffix == "summary":
                    assert data["balance"]["utxo_count"] == 18021
                    assert int(data["balance"]["total_atomic"]) == 18021 * 18022 // 2
                else:
                    assert len(data["utxos"]) == 128 and data["candidate_subset"]
                    assert data["utxos"][0]["amount_atomic"] == "18021"

            _expect_status(urllib.request.Request(f"{base}/api/tx/submit-signed", data=b"x", method="POST"), 401, "unauth submit")
            _expect_status(urllib.request.Request(
                f"{base}/api/tx/submit-signed", data=b"x", method="POST",
                headers={"Authorization": f"Bearer {node_secret}"},
            ), 401, "node token submit")
            _expect_status(urllib.request.Request(
                f"{base}/api/tx/submit-signed", data=b"x", method="POST",
                headers={"Authorization": f"Bearer {gw_read}"},
            ), 401, "read token submit")
            _expect_status(urllib.request.Request(
                f"{base}/api/tx/submit-signed", data=b"x", method="POST",
                headers={"Authorization": f"Bearer {gw_work}"},
            ), 401, "work token submit")
            _expect_status(urllib.request.Request(
                f"{base}/api/tx/submit-signed", data=b"\x01\x02", method="POST",
                headers={"Authorization": f"Bearer {gw_submit}", "Content-Type": "application/octet-stream"},
            ), 200, "auth submit")

            payout = "udv1qyh70h4u3jfvg2e4p6g2vp6knwwyl7gxj0rpaawvadnn5alhegdr6usalvtwnjnafyfnp5y9nr4vhaq5pled3"
            assert len(_decode_udv1_owner_hex(payout)) == 96
            lease_body = json.dumps({"payout_address": payout, "lease_secs": 20, "nonce_span": 64}).encode()
            for bad_tok in (node_secret, gw_read, gw_submit):
                _expect_status(urllib.request.Request(
                    f"{base}/api/work/lease", data=lease_body, method="POST",
                    headers={"Authorization": f"Bearer {bad_tok}", "Content-Type": "application/json"},
                ), 401, "wrong token rejected on work lease")
            lease_raw = _expect_status(urllib.request.Request(
                f"{base}/api/work/lease", data=lease_body, method="POST",
                headers={"Authorization": f"Bearer {gw_work}", "Content-Type": "application/json"},
            ), 200, "auth work lease")
            lease = json.loads(lease_raw)
            assert lease["job_id"] == "job123" and lease["chain_id_hex"] == "1" * 64
            sub_body = json.dumps({"job_id": "job123", "nonce": 7}).encode()
            sub_raw = _expect_status(urllib.request.Request(
                f"{base}/api/work/submit", data=sub_body, method="POST",
                headers={"Authorization": f"Bearer {gw_work}", "Content-Type": "application/json"},
            ), 200, "auth work submit")
            assert json.loads(sub_raw)["status"] == "committed"

            with open(work_tok_path, "w", encoding="utf-8") as f:
                json.dump({"token": gw_work, "expires_at_unix": int(time.time()) - 10}, f)
            _expect_status(urllib.request.Request(
                f"{base}/api/work/lease", data=lease_body, method="POST",
                headers={"Authorization": f"Bearer {gw_work}", "Content-Type": "application/json"},
            ), 401, "expired work token rejected")

            os.remove(work_tok_path)
            _expect_status(urllib.request.Request(
                f"{base}/api/work/lease", data=lease_body, method="POST",
                headers={"Authorization": f"Bearer {gw_work}", "Content-Type": "application/json"},
            ), 401, "revoked work token rejected")

            print("PILOT_GATEWAY_SELFTEST_PASS zero_token_leak=true read_auth=strict submit_auth=strict work_auth=strict work_revoke=ok work_expiry=ok separate_tokens=verified")
        finally:
            gs.shutdown(); ns.shutdown()


def main():
    ap = argparse.ArgumentParser(description="U-PoW Phase 8.8 / 8.8.1 Narrow Pilot Gateway")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--listen", default="127.0.0.1:8443")
    ap.add_argument("--node-api", default="http://127.0.0.1:4201")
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
    args = ap.parse_args()
    if args.self_test:
        run_self_test()
        return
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
    srv = HTTPServer((host, int(port_s)), make_handler(
        args.node_api.rstrip("/"), node_tok, read_tok, gw_tok, args.node_id, args.role,
        node_ipc=args.node_ipc, node_ipc_token=node_ipc_tok,
        work_token_file=args.miner_work_token_file, work_ttl_secs=args.miner_work_ttl_secs,
        tailscale_read=args.tailscale_read,
    ))
    scheme = "http"
    if args.tls_cert and args.tls_key:
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ctx.load_cert_chain(certfile=args.tls_cert, keyfile=args.tls_key)
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
        scheme = "https"
    print(f"PILOT_GATEWAY_READY {scheme}://{host}:{port_s} node_id={args.node_id} role={args.role} read_auth={bool(read_tok)} submit_enabled={bool(gw_tok)}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
