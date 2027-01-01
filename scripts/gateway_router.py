"""Testnet-only loopback router (U-PoW 1.0.2).

Remote backends must use authenticated private tunnels.
Supports `--public-edge` for public read/work/tx-submit routes without requiring a Bearer token,
preserves `X-Upow-Client` and full query strings on GET, and NEVER auto-replays POST requests.
"""
import argparse
import http.client
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

EXPECTED_NETWORK = "UPOW-TESTNET-2"
EXPECTED_CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"
EXPECTED_GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"

READ = re.compile(
    r"/api/(?:wallet/[0-9a-fA-F]{96}/(?:summary|utxos|activity)|tx/[0-9a-fA-F]{96}|v1/gateway-status|status|pilot-status|network/hashrate)(?:\?[A-Za-z0-9_=&.%-]*)?"
)
WRITE = {"/api/tx/submit-signed", "/api/work/lease", "/api/work/submit"}
LIMIT = 4 * 1024 * 1024


def fetch(port, method, path, data=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2 if path == "/readyz" else 12)
    try:
        conn.request(method, path, body=data, headers=headers or {})
        response = conn.getresponse()
        body = response.read(LIMIT + 1)
        if len(body) > LIMIT or 300 <= response.status < 400:
            raise ValueError("invalid gateway response")
        resp_headers = {}
        ra = response.getheader("Retry-After")
        if ra:
            resp_headers["Retry-After"] = ra
        return response.status, body, resp_headers
    finally:
        conn.close()


class Router:
    def __init__(self, ports, request=fetch):
        self.ports = tuple(ports)
        self.request = request
        self.lock = threading.Lock()
        self.expires = 0.0
        self.healthy = ()

    def candidates(self):
        with self.lock:
            if time.monotonic() >= self.expires:
                live = []
                for port in self.ports:
                    try:
                        res = self.request(port, "GET", "/readyz")
                        status, body = res[0], res[1]
                        if status == 200 and json.loads(body).get("ready") is True:
                            live.append(port)
                    except (OSError, ValueError, AttributeError, http.client.HTTPException):
                        continue
                self.healthy = tuple(live)
                self.expires = time.monotonic() + 4.0
            return self.healthy

    def _evaluate_get_payload(self, body: bytes) -> tuple[int, dict | None]:
        """Rank GET payloads by semantic health, network identity, and freshness.
        Returns (rank, parsed_json). Higher rank is better; -1 means reject."""
        try:
            obj = json.loads(body.decode("utf-8"))
        except Exception:
            return 0, None
        if not isinstance(obj, dict):
            return 0, None
        if obj.get("network") not in (None, EXPECTED_NETWORK):
            return -1, obj
        if obj.get("chain_id") not in (None, EXPECTED_CHAIN_ID):
            return -1, obj
        if obj.get("genesis_id") not in (None, EXPECTED_GENESIS_ID):
            return -1, obj
        health = obj.get("health") if isinstance(obj.get("health"), dict) else {}
        stale = obj.get("stale")
        read_ready = health.get("read_ready", True)
        conf = str(health.get("observation_confidence") or "")
        if stale is False:
            return 3 if conf == "verified_peer_agreement" else 2, obj
        if read_ready is True:
            return 1, obj
        return 0, obj

    def forward(self, method, path, data, headers):
        if not ((method == "GET" and READ.fullmatch(path)) or (method == "POST" and path in WRITE)):
            return 404, b'{"error":"route"}', {}
        if method != "GET":
            for port in self.candidates():
                try:
                    res = self.request(port, method, path, data, headers)
                    status, body = res[0], res[1]
                    rheaders = res[2] if len(res) > 2 and isinstance(res[2], dict) else {}
                    if status < 500:
                        return status, body, rheaders
                except (OSError, ValueError, http.client.HTTPException):
                    pass
                with self.lock:
                    self.expires = 0.0
                # Never auto-replay POST requests (avoid ambiguous duplicate commits).
                return 502, b'{"error":"outcome_unknown_check_status"}', {}
            return 503, b'{"error":"no_ready_gateway"}', {}

        # Health-aware GET failover: a reachable stale HTTP 200 provider must NOT suppress
        # a healthier fresh provider. Tracks distinct logical source_node_ids.
        best = None  # (rank, tip_height, status, body, rheaders)
        seen_sources = set()
        for port in self.candidates():
            try:
                res = self.request(port, method, path, data, headers)
                status, body = res[0], res[1]
                rheaders = res[2] if len(res) > 2 and isinstance(res[2], dict) else {}
                if 200 <= status < 300:
                    rank, parsed = self._evaluate_get_payload(body)
                    if rank < 0:
                        continue
                    src_id = (parsed or {}).get("source_node_id")
                    if src_id:
                        seen_sources.add(src_id)
                    tip_h = int((parsed or {}).get("tip_height") or ((parsed or {}).get("active_tip") or {}).get("height") or 0)
                    cand = (rank, tip_h, status, body, rheaders)
                    if best is None or (cand[0], cand[1]) > (best[0], best[1]):
                        best = cand
                    if rank >= 3:
                        return status, body, rheaders
                elif status < 500:
                    return status, body, rheaders
            except (OSError, ValueError, http.client.HTTPException):
                with self.lock:
                    self.expires = 0.0
                continue
        if best is not None:
            return best[2], best[3], best[4]
        return 503, b'{"error":"no_ready_gateway"}', {}


def serve(ports, listen, public_edge=False):
    router = Router(ports)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def handle_api(self):
            self.connection.settimeout(12)
            if self.headers.get("Transfer-Encoding") or len(self.headers.get_all("Content-Length", [])) > 1:
                return self.send_error(400)
            length = self.headers.get("Content-Length", "0")
            if not re.fullmatch("[0-9]{1,7}", length) or int(length) > LIMIT:
                return self.send_error(413)
            auth = self.headers.get("Authorization", "")
            if auth:
                if not re.fullmatch(r"Bearer [!-~]{1,512}", auth):
                    return self.send_error(401)
            elif not public_edge:
                return self.send_error(401)
            data = self.rfile.read(int(length))
            if len(data) != int(length) or (self.command == "GET" and data):
                return self.send_error(400)
            headers = {"Content-Type": self.headers.get_content_type()}
            if auth:
                headers["Authorization"] = auth
            # Preserve trusted loopback proxy client header (never set by untrusted clients).
            client_ip = self.headers.get("X-Upow-Client", "").strip()
            if client_ip:
                headers["X-Upow-Client"] = client_ip
            status, body, rheaders = router.forward(self.command, self.path, data, headers)
            self.send_response(status)
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            for hk, hv in rheaders.items():
                if hk.lower() == "retry-after":
                    self.send_header("Retry-After", str(hv))
            self.end_headers()
            self.wfile.write(body)

        do_GET = do_POST = handle_api

    with ThreadingHTTPServer(("127.0.0.1", listen), Handler) as server:
        server.daemon_threads = True
        server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ports", type=int, nargs="+", required=True)
    parser.add_argument("--listen", type=int, default=48808)
    parser.add_argument("--public-edge", action="store_true")
    args = parser.parse_args()
    if not 2 <= len(set(args.ports)) <= 4 or args.listen in args.ports or len(set(args.ports)) != len(args.ports):
        parser.error("Choose two to four distinct backend ports separate from the listener")
    serve(args.ports, args.listen, public_edge=args.public_edge)
