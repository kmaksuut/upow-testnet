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

READ = re.compile(
    r"/api/(?:wallet/[0-9a-fA-F]{96}/(?:summary|utxos)|tx/[0-9a-fA-F]{96}|pilot-status|network/hashrate)(?:\?[A-Za-z0-9_=&.%-]*)?"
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

    def forward(self, method, path, data, headers):
        if not ((method == "GET" and READ.fullmatch(path)) or (method == "POST" and path in WRITE)):
            return 404, b'{"error":"route"}', {}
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
            if method != "GET":
                return 502, b'{"error":"outcome_unknown_check_status"}', {}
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
