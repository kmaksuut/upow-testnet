"""Testnet-only loopback router. Remote backends must use authenticated private tunnels."""
import argparse
import http.client
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

READ = re.compile(r"/api/(?:wallet/[0-9a-f]{96}/(?:summary|utxos)|tx/[0-9a-f]{96}|pilot-status)")
WRITE = {"/api/tx/submit-signed", "/api/work/lease", "/api/work/submit"}
LIMIT = 4 * 1024 * 1024


def fetch(port, method, path, data=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=2 if path == "/readyz" else 10)
    try:
        conn.request(method, path, body=data, headers=headers or {})
        response = conn.getresponse()
        body = response.read(LIMIT + 1)
        if len(body) > LIMIT or 300 <= response.status < 400:
            raise ValueError("invalid gateway response")
        return response.status, body
    finally:
        conn.close()


class Router:
    def __init__(self, ports, request=fetch):
        self.ports = tuple(ports)
        self.request = request
        self.lock = threading.Lock()
        self.expires = 0
        self.healthy = ()

    def candidates(self):
        with self.lock:
            if time.monotonic() >= self.expires:
                live = []
                for port in self.ports:
                    try:
                        status, body = self.request(port, "GET", "/readyz")
                        if status == 200 and json.loads(body).get("ready") is True:
                            live.append(port)
                    except (OSError, ValueError, AttributeError, http.client.HTTPException):
                        continue
                self.healthy = tuple(live)
                self.expires = time.monotonic() + 4
            return self.healthy

    def forward(self, method, path, data, headers):
        if not ((method == "GET" and READ.fullmatch(path)) or (method == "POST" and path in WRITE)):
            return 404, b'{"error":"route"}'
        for port in self.candidates():
            try:
                status, body = self.request(port, method, path, data, headers)
                if status < 500:
                    return status, body
            except (OSError, ValueError, http.client.HTTPException):
                pass
            with self.lock:
                self.expires = 0
            if method != "GET":
                return 502, b'{"error":"outcome_unknown_check_status"}'
        return 503, b'{"error":"no_ready_gateway"}'


def serve(ports, listen):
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
            if not re.fullmatch(r"Bearer [!-~]{1,512}", auth):
                return self.send_error(401)
            data = self.rfile.read(int(length))
            if len(data) != int(length) or (self.command == "GET" and data):
                return self.send_error(400)
            headers = {"Authorization": auth, "Content-Type": self.headers.get_content_type()}
            status, body = router.forward(self.command, self.path, data, headers)
            self.send_response(status)
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        do_GET = do_POST = handle_api

    with ThreadingHTTPServer(("127.0.0.1", listen), Handler) as server:
        server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ports", type=int, nargs="+", required=True)
    parser.add_argument("--listen", type=int, default=48808)
    args = parser.parse_args()
    if not 2 <= len(set(args.ports)) <= 4 or args.listen in args.ports or len(set(args.ports)) != len(args.ports):
        parser.error("Choose two to four distinct backend ports separate from the listener")
    serve(args.ports, args.listen)
