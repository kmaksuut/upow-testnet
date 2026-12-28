"""Loopback failover tests, including ambiguous transaction submission."""
import importlib.util
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from gateway_router import Router

spec = importlib.util.spec_from_file_location("gateway", Path(__file__).with_name("pilot-gateway.py"))
gateway = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gateway)
status = dict(network="UPOW-TESTNET-1", ready=True, peer_count=2, active_tip={"height":3},
              chain_id="7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076",
              genesis_id="d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6")
assert gateway.testnet_ready(200, status)
for k, v in [("ready",False),("peer_count",0),("chain_id","unknown"),("genesis_id","unknown")]:
    assert not gateway.testnet_ready(200, {**status,k:v})

calls = []
class Mock(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        ready = self.path == "/readyz"
        if not ready:
            calls.append(self.server.label)
        self.send_response(200 if ready else self.server.result)
        self.end_headers()
        self.wfile.write(b'{"ready":true}' if ready else self.server.label)

    do_POST = do_GET


def start(label):
    server = ThreadingHTTPServer(("127.0.0.1",0),Mock)
    server.result = 200
    server.label = label
    threading.Thread(target=server.serve_forever,daemon=True).start()
    return server


a,b = start(b"a"),start(b"b")
try:
    r = Router([a.server_port,b.server_port])
    path = "/api/wallet/" + "a"*96 + "/summary"
    assert r.forward("GET",path,None,{}) == (200,b"a")
    a.result = 401
    assert r.forward("GET",path,None,{})[0] == 401
    assert calls == [b"a",b"a"]
    a.result = 503
    calls.clear()
    assert r.forward("POST","/api/tx/submit-signed",b"test",{})[0] == 502
    assert calls == [b"a"]
    assert r.forward("GET",path,None,{}) == (200,b"b")
    assert r.forward("GET","/v1/status",None,{})[0] == 404
    a.shutdown()
    a.server_close()
    assert r.forward("POST","/api/work/lease",b"{}",{}) == (200,b"b")
    print("PASS: identity, read fallback, fail closed, no POST replay, work after outage")
finally:
    for server in (a,b):
        server.shutdown()
        server.server_close()
