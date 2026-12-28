"""Loopback-only work relay. Mount under /mine with Tailscale Serve, never Funnel."""
import argparse
import importlib.util
import io
import json
from http.server import ThreadingHTTPServer
from pathlib import Path
import secrets
import tempfile
import threading
import time
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "apps" / "web-miner"
spec = importlib.util.spec_from_file_location("pilot_gateway", ROOT / "scripts/pilot-gateway.py")
gateway = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gateway)
WALLET = ROOT / "apps" / "web-wallet"
FILES = {
    "/keys.wasm": (WALLET / "target/wasm32-unknown-unknown/release/upow_web_wallet.wasm", "application/wasm"),
    "/keys.js": (WALLET / "keys.js", "text/javascript"),
    "/create.js": (WALLET / "create.js", "text/javascript"),
    "/": (APP / "index.html", "text/html"),
    "/miner.js": (APP / "miner.js", "text/javascript"),
    "/worker.js": (APP / "worker.js", "text/javascript"),
    "/style.css": (ROOT / "apps/explorer/style.css", "text/css"),
    "/miner.wasm": (APP / "target/wasm32-unknown-unknown/release/upow_web_miner.wasm", "application/wasm"),
}


def build_handler(data, origin, port, token_file):
    runtime = json.loads((data / "pilot-runtime.json").read_text("utf-8-sig"))
    api = runtime["api_addr"]
    if not api.startswith("127.0.0.1:"):
        raise ValueError("Only a local node may provide work")
    # The existing gateway still enforces its work grant. Never deliver it to JS.
    grant = secrets.token_hex(32)
    token_file.write_text(grant, encoding="ascii")
    base = gateway.make_handler(
        "http://" + api, "", "", "", "web-provider", "archive",
        node_ipc=runtime["node_ipc"],
        node_ipc_token=(data / "tokens/node-ipc.token").read_text().strip(),
        work_token_file=str(token_file), work_ttl_secs=0,
    )
    local = f"http://127.0.0.1:{port}"
    lock = threading.Lock()
    recent = {}
    issued = {}

    class Handler(base):
        def setup(self):
            super().setup()
            self.connection.settimeout(10)

        def route(self):
            path = urlsplit(self.path).path
            return (path[5:] or "/") if path == "/mine" or path.startswith("/mine/") else path

        def do_GET(self):
            item = FILES.get(self.route())
            if not item or not item[0].is_file():
                return self.send_error(404)
            body = item[0].read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", item[1])
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Content-Security-Policy", "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def _send_json(self, code, obj):
            if code == 200 and "nonce_start" in obj:
                obj["nonce_start"] = str(obj["nonce_start"])
                with lock:
                    issued[obj["job_id"]] = (self.identity, obj["expires_at_unix"])
            super()._send_json(code, obj)

        def do_POST(self):
            route = self.route()
            if route not in ("/lease", "/submit"):
                return self.send_error(404)
            src = self.headers.get("Origin")
            login = self.headers.get("Tailscale-User-Login", "").strip()
            direct = src == local and self.headers.get("Host") == urlsplit(local).netloc and not login
            if not direct and not (src == origin and login):
                return self._send_json(403, {"error": "private_origin_required"})
            self.identity = "local" if direct else login
            if self.headers.get_content_type() != "application/json" or self.headers.get("Transfer-Encoding"):
                return self.send_error(415)
            try:
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= 1024:
                    raise ValueError()
                obj = json.loads(self.rfile.read(length))
                if not isinstance(obj, dict):
                    raise ValueError()
                if route == "/lease":
                    payload = {"payout_address": obj["payout_address"], "lease_secs": 45, "nonce_span": 64}
                    if not isinstance(payload["payout_address"], str) or not payload["payout_address"].isascii():
                        raise ValueError()
                else:
                    nonce = obj["nonce"]
                    if not isinstance(nonce, str) or not nonce.isdecimal() or not 0 <= int(nonce) < 2**64 or not isinstance(obj["job_id"], str):
                        raise ValueError()
                    payload = {"job_id": obj["job_id"], "nonce": int(nonce)}
            except (ValueError, KeyError, TypeError, RecursionError):
                return self._send_json(400, {"error": "bad_input"})
            now = time.time()
            with lock:
                for job, (_, exp) in list(issued.items()):
                    if exp <= now:
                        del issued[job]
                for key, last in list(recent.items()):
                    if last < now - 60:
                        del recent[key]
                key = (self.identity, route)
                if now - recent.get(key, 0) < 0.4 or len(issued) >= 60 and route == "/lease":
                    return self._send_json(429, {"error": "busy"})
                recent[key] = now
                if route == "/submit":
                    job = payload["job_id"]
                    if issued.get(job, (None,))[0] != self.identity:
                        return self._send_json(409, {"error": "expired_job"})
                    del issued[job]
            raw = json.dumps(payload).encode()
            self.path = "/api/work" + route
            del self.headers["Authorization"]
            del self.headers["Content-Length"]
            self.headers["Authorization"] = "Bearer " + grant
            self.headers["Content-Length"] = str(len(raw))
            self.rfile = io.BytesIO(raw)
            super().do_POST()

    return Handler


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--port", type=int, default=48809)
    args = parser.parse_args()
    url = urlsplit(args.origin)
    if url.scheme != "https" or not url.hostname or not url.hostname.endswith(".ts.net") or args.origin != "https://" + url.hostname:
        parser.error("Supply the HTTPS tailnet origin without a trailing slash")
    if not all(file.is_file() for file, _ in FILES.values()):
        parser.error("Build apps/web-miner and apps/web-wallet for wasm32 first")
    with tempfile.TemporaryDirectory() as temp:
        handler = build_handler(args.data, args.origin, args.port, Path(temp) / "work.token")
        with ThreadingHTTPServer(("127.0.0.1", args.port), handler) as server:
            server.serve_forever()
