#!/usr/bin/env python3
"""U-PoW Phase 8.8D closed-pilot event & heartbeat collector (stdlib only).

Features:
- Structured JSONL events + 30-60s heartbeat CSV with run_id, git_commit,
  manifest_sha256, node_id, role, boot_id, monotonic seq, UTC, time.monotonic,
  NTP offset (or UNAVAILABLE), disk free bytes, RSS/PSS (or UNAVAILABLE),
  cgroup counters (or UNAVAILABLE), CPU, active_tip, peer_count, mempool, spool/WAL.
- Automatic secret redaction (private keys, seeds, passphrases, Bearer tokens,
  WireGuard keys, raw keystore JSON).
- Gzipped chunk rotation (events/*.jsonl.gz) with SHA-256 and sequence range,
  manifest.json, sha256sums.txt, secondary off-host replication within local
  disk quota, drop/rate-limit counters, and unplanned gap detection (>120s).
- `--self-test` verifies redaction, chunk hashes, gap detection, and off-host
  survivability after deleting the primary directory.
"""

import argparse
import csv
import datetime
import gzip
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

SECRET_PATTERNS = [
    (re.compile(r"(?i)(bearer\s+)[A-Za-z0-9\-._~+/=]{8,}"), r"\1[REDACTED]"),
    (re.compile(r"(?i)(private[_\s-]?key|secret[_\s-]?key|passphrase|password|seed|mnemonic|wg[_\s-]?private|preshared[_\s-]?key|token)\s*([:=])\s*['\"]?[^\s,'\"}\]]+"), r"\1\2[REDACTED]"),
    (re.compile(r"\"(ciphertext|encrypted_secret|nonce|salt|secret_key_hex|private_key_hex)\"\s*:\s*\"[^\"]+\""), r'"\1":"[REDACTED]"'),
]


def redact_text(text: str) -> str:
    out = text
    for pat, repl in SECRET_PATTERNS:
        out = pat.sub(repl, out)
    return out


def redact_obj(obj):
    if isinstance(obj, dict):
        cleaned = {}
        for k, v in obj.items():
            kl = k.lower()
            if any(s in kl for s in ("private_key", "secret_key", "passphrase", "password", "seed", "mnemonic", "bearer", "token", "preshared")):
                cleaned[k] = "[REDACTED]"
            else:
                cleaned[k] = redact_obj(v)
        return cleaned
    if isinstance(obj, list):
        return [redact_obj(x) for x in obj]
    if isinstance(obj, str):
        return redact_text(obj)
    return obj


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def read_linux_cgroup_snapshot():
    if platform.system() != "Linux":
        return {"memory_current": "UNAVAILABLE", "memory_peak": "UNAVAILABLE", "oom_events": "UNAVAILABLE", "psi_some_avg10": "UNAVAILABLE"}
    try:
        rel = ""
        with open("/proc/self/cgroup", "r", encoding="utf-8") as f:
            for line in f:
                if line.startswith("0::"):
                    rel = line.strip().split("::", 1)[1]
        base = "/sys/fs/cgroup" + rel
        def rd(name):
            p = os.path.join(base, name)
            return open(p, "r", encoding="utf-8").read().strip() if os.path.isfile(p) else "UNAVAILABLE"
        psi_raw = rd("memory.pressure")
        psi = "UNAVAILABLE"
        if psi_raw != "UNAVAILABLE":
            for ln in psi_raw.splitlines():
                if ln.startswith("some "):
                    for tok in ln.split():
                        if tok.startswith("avg10="):
                            psi = tok.split("=", 1)[1]
        return {
            "memory_current": rd("memory.current"),
            "memory_peak": rd("memory.peak"),
            "oom_events": rd("memory.events").replace("\n", ";") if rd("memory.events") != "UNAVAILABLE" else "UNAVAILABLE",
            "psi_some_avg10": psi,
        }
    except Exception:
        return {"memory_current": "UNAVAILABLE", "memory_peak": "UNAVAILABLE", "oom_events": "UNAVAILABLE", "psi_some_avg10": "UNAVAILABLE"}


def read_proc_rss_pss(pid):
    if not pid:
        return "UNAVAILABLE", "UNAVAILABLE"
    if platform.system() == "Windows":
        try:
            import ctypes
            from ctypes import wintypes

            class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
                _fields_ = [
                    ("cb", wintypes.DWORD),
                    ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
            PROCESS_VM_READ = 0x0010
            k32 = ctypes.windll.kernel32
            psapi = ctypes.windll.psapi
            handle = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, False, int(pid))
            if handle:
                try:
                    pmc = PROCESS_MEMORY_COUNTERS()
                    pmc.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS)
                    if psapi.GetProcessMemoryInfo(handle, ctypes.byref(pmc), pmc.cb):
                        return str(int(pmc.WorkingSetSize // 1024)), "UNAVAILABLE"
                finally:
                    k32.CloseHandle(handle)
        except Exception:
            pass
        return "UNAVAILABLE", "UNAVAILABLE"
    if platform.system() != "Linux":
        return "UNAVAILABLE", "UNAVAILABLE"
    rss, pss = "UNAVAILABLE", "UNAVAILABLE"
    try:
        with open(f"/proc/{pid}/status", "r", encoding="utf-8") as f:
            for ln in f:
                if ln.startswith("VmRSS:"):
                    rss = ln.split()[1]
                    break
    except Exception:
        pass
    try:
        total = 0
        found = False
        with open(f"/proc/{pid}/smaps_rollup", "r", encoding="utf-8") as f:
            for ln in f:
                if ln.startswith("Pss:"):
                    total += int(ln.split()[1])
                    found = True
        if found:
            pss = str(total)
    except Exception:
        pass
    return rss, pss


def read_ntp_offset_ms():
    try:
        if shutil.which("chronyc"):
            out = subprocess.check_output(["chronyc", "tracking"], text=True, timeout=2, stderr=subprocess.DEVNULL)
            for ln in out.splitlines():
                if "Last offset" in ln:
                    val = ln.split(":", 1)[1].strip().split()[0]
                    return f"{float(val) * 1000.0:.3f}", "chronyc"
    except Exception:
        pass
    if platform.system() == "Windows":
        try:
            if shutil.which("w32tm"):
                out = subprocess.check_output(
                    ["w32tm", "/stripchart", "/computer:time.windows.com", "/samples:1", "/dataonly"],
                    text=True, timeout=3, stderr=subprocess.DEVNULL,
                )
                for ln in out.splitlines():
                    m = re.search(r"([+-]?\d+\.\d+)s", ln)
                    if m:
                        return f"{float(m.group(1)) * 1000.0:.3f}", "w32tm"
        except Exception:
            pass
    return "UNAVAILABLE", "UNAVAILABLE"


def http_get_json(url: str, timeout: float = 3.0):
    with urllib.request.urlopen(url, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8"))


class PilotCollector:
    def __init__(self, out_dir, replica_dir, run_id, git_commit, manifest_sha256, node_id, role,
                 api_url, max_events_per_chunk=200, max_local_quota_bytes=512 * 1024 * 1024,
                 node_pid=None, planned_stop_marker=None):
        self.out_dir = os.path.abspath(out_dir)
        self.replica_dir = os.path.abspath(replica_dir) if replica_dir else None
        self.events_dir = os.path.join(self.out_dir, "events")
        self.metrics_dir = os.path.join(self.out_dir, "metrics")
        os.makedirs(self.events_dir, exist_ok=True)
        os.makedirs(self.metrics_dir, exist_ok=True)
        if self.replica_dir:
            os.makedirs(self.replica_dir, exist_ok=True)

        self.run_id = run_id
        self.git_commit = git_commit
        self.manifest_sha256 = manifest_sha256
        self.node_id = node_id
        self.role = role
        self.api_url = api_url.rstrip("/")
        self.boot_id = uuid.uuid4().hex[:16]
        self.node_boot_id = None
        self.last_node_event_seq = 0
        self.seq = 0
        self.drop_count = 0
        self.max_events_per_chunk = max_events_per_chunk
        self.max_local_quota_bytes = max_local_quota_bytes
        self.node_pid = node_pid
        self.planned_stop_marker = planned_stop_marker
        self.clock_source = "UNAVAILABLE"

        self.buf = []
        self.buf_start_seq = None
        self.chunks = []
        self.heartbeat_path = os.path.join(self.metrics_dir, "heartbeat.csv")
        self.last_hb_monotonic = None
        self.gaps = []
        self.final_chunk_closed = False

        if not os.path.exists(self.heartbeat_path):
            with open(self.heartbeat_path, "w", newline="", encoding="utf-8") as f:
                csv.writer(f).writerow([
                    "seq", "utc", "monotonic_s", "ntp_offset_ms", "clock_source", "node_id", "role",
                    "disk_free_bytes", "rss_kb", "pss_kb", "cgroup_current", "cgroup_peak",
                    "oom_events", "psi_some_avg10", "active_height", "active_tip_id",
                    "sync_stage", "node_boot_id", "peer_count", "mempool_tx_count",
                    "spool_used_bytes", "db_file_bytes", "wal_file_bytes", "pruned_below_height",
                    "prune_error_count", "status",
                ])

    def _local_usage_bytes(self) -> int:
        total = 0
        for root, _, files in os.walk(self.out_dir):
            for fn in files:
                try:
                    total += os.path.getsize(os.path.join(root, fn))
                except OSError:
                    pass
        return total

    def emit_event(self, event_type: str, payload: dict):
        if self._local_usage_bytes() >= self.max_local_quota_bytes:
            self.drop_count += 1
            return None
        self.seq += 1
        rec = {
            "run_id": self.run_id,
            "git_commit": self.git_commit,
            "manifest_sha256": self.manifest_sha256,
            "node_id": self.node_id,
            "role": self.role,
            "boot_id": self.boot_id,
            "seq": self.seq,
            "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
            "monotonic_s": round(time.monotonic(), 6),
            "event_type": event_type,
            "payload": redact_obj(payload),
        }
        if self.buf_start_seq is None:
            self.buf_start_seq = self.seq
        self.buf.append(rec)
        if len(self.buf) >= self.max_events_per_chunk:
            self.flush_chunk()
        return rec

    def _poll_node_events(self):
        try:
            ev_resp = http_get_json(f"{self.api_url}/v1/events?since_seq={self.last_node_event_seq}&limit=200")
            new_boot = ev_resp.get("boot_id")
            if new_boot and self.node_boot_id and new_boot != self.node_boot_id:
                self.emit_event("node_restart", {
                    "previous_boot_id": self.node_boot_id,
                    "new_boot_id": new_boot,
                })
                self.last_node_event_seq = 0
                ev_resp = http_get_json(f"{self.api_url}/v1/events?since_seq=0&limit=200")
            if new_boot:
                self.node_boot_id = new_boot
            for nev in ev_resp.get("events", []):
                seq_v = int(nev.get("seq", 0))
                if seq_v > self.last_node_event_seq:
                    self.last_node_event_seq = seq_v
                self.emit_event(f"node_{nev.get('event_type', 'event')}", {
                    "node_boot_id": nev.get("boot_id"),
                    "node_seq": seq_v,
                    "node_unix_ms": nev.get("unix_ms"),
                    "data": nev.get("payload", {}),
                })
        except Exception:
            pass

    def collect_heartbeat(self, simulated_gap_s: float = 0.0, planned_gap: bool = False):
        now_m = time.monotonic() + simulated_gap_s
        if self.last_hb_monotonic is not None and (now_m - self.last_hb_monotonic) > 120.0:
            is_planned = planned_gap or (self.planned_stop_marker and os.path.exists(self.planned_stop_marker))
            self.gaps.append({
                "status": "PLANNED" if is_planned else "UNPLANNED",
                "from_monotonic_s": round(self.last_hb_monotonic, 3),
                "to_monotonic_s": round(now_m, 3),
                "gap_s": round(now_m - self.last_hb_monotonic, 3),
            })
        self.last_hb_monotonic = now_m

        cg = read_linux_cgroup_snapshot()
        rss, pss = read_proc_rss_pss(self.node_pid)
        disk_free = shutil.disk_usage(self.out_dir).free
        ntp, clk_src = read_ntp_offset_ms()
        self.clock_source = clk_src

        active_h = active_tip = sync_stage = node_boot = peer_cnt = mp_cnt = spool_b = db_b = wal_b = pruned_b = prune_ec = "UNAVAILABLE"
        status_label = "ok"
        try:
            st = http_get_json(f"{self.api_url}/v1/status")
            active_h = st["active_tip"]["height"]
            active_tip = st["active_tip"]["id"]
            sync_stage = st.get("sync_stage", "UNAVAILABLE")
            node_boot = st.get("boot_id", "UNAVAILABLE")
            if node_boot != "UNAVAILABLE":
                if self.node_boot_id and node_boot != self.node_boot_id:
                    self.emit_event("node_restart", {
                        "previous_boot_id": self.node_boot_id,
                        "new_boot_id": node_boot,
                    })
                    self.last_node_event_seq = 0
                self.node_boot_id = node_boot
            peer_cnt = st["peer_count"]
            spool_b = st["spool_used_bytes"]
            pruned_b = st["pruned_below_height"]
            prune_ec = st.get("prune_error_count", "UNAVAILABLE")
            mp = http_get_json(f"{self.api_url}/v1/mempool/status")
            mp_cnt = mp["tx_count"]
            ss = http_get_json(f"{self.api_url}/v1/storage/status")
            db_b = ss["db_file_bytes"]
            wal_b = ss["wal_file_bytes"]
            self._poll_node_events()
        except Exception as exc:
            status_label = "unreachable"
            self.emit_event("node_poll_error", {"error": str(exc)})

        ev = self.emit_event("heartbeat", {
            "status": status_label,
            "active_height": active_h,
            "active_tip_id": active_tip,
            "sync_stage": sync_stage,
            "node_boot_id": node_boot,
            "peer_count": peer_cnt,
            "mempool_tx_count": mp_cnt,
            "disk_free_bytes": disk_free,
            "db_file_bytes": db_b,
            "wal_file_bytes": wal_b,
            "pruned_below_height": pruned_b,
            "prune_error_count": prune_ec,
            "cgroup": cg,
            "rss_kb": rss,
            "pss_kb": pss,
            "ntp_offset_ms": ntp,
            "clock_source": clk_src,
        })
        if ev is not None:
            with open(self.heartbeat_path, "a", newline="", encoding="utf-8") as f:
                csv.writer(f).writerow([
                    ev["seq"], ev["utc"], ev["monotonic_s"], ntp, clk_src, self.node_id, self.role,
                    disk_free, rss, pss, cg["memory_current"], cg["memory_peak"],
                    cg["oom_events"], cg["psi_some_avg10"], active_h, active_tip,
                    sync_stage, node_boot, peer_cnt, mp_cnt, spool_b, db_b, wal_b, pruned_b, prune_ec, status_label,
                ])

    def flush_chunk(self):
        if not self.buf:
            return None
        s0, s1 = self.buf_start_seq, self.buf[-1]["seq"]
        fn = f"{self.node_id}-seq-{s0:06d}-{s1:06d}.jsonl.gz"
        fp = os.path.join(self.events_dir, fn)
        with gzip.open(fp, "wt", encoding="utf-8", compresslevel=6) as gz:
            for item in self.buf:
                gz.write(json.dumps(item, separators=(",", ":")) + "\n")
        digest = sha256_file(fp)
        meta = {
            "file": f"events/{fn}",
            "seq_start": s0,
            "seq_end": s1,
            "event_count": len(self.buf),
            "bytes": os.path.getsize(fp),
            "sha256": digest,
        }
        self.chunks.append(meta)
        self.buf = []
        self.buf_start_seq = None
        return meta

    def write_manifest_and_replicate(self, final_close: bool = False):
        self.flush_chunk()
        if final_close:
            self.final_chunk_closed = True
        manifest = {
            "schema": "upow-pilot-evidence-v2",
            "run_id": self.run_id,
            "git_commit": self.git_commit,
            "manifest_sha256": self.manifest_sha256,
            "node_id": self.node_id,
            "role": self.role,
            "boot_id": self.boot_id,
            "node_boot_id": self.node_boot_id,
            "clock_source": self.clock_source,
            "last_seq": self.seq,
            "drop_count": self.drop_count,
            "final_chunk_closed": self.final_chunk_closed,
            "max_unplanned_gap_target_s": 120,
            "coverage_gaps": self.gaps,
            "chunks": self.chunks,
            "retention_days": 30,
        }
        mf_path = os.path.join(self.out_dir, "manifest.json")
        with open(mf_path, "w", encoding="utf-8", newline="\n") as f:
            json.dump(manifest, f, indent=2)
            f.write("\n")

        sums = []
        for root, _, files in sorted(os.walk(self.out_dir)):
            for fn in sorted(files):
                if fn == "sha256sums.txt":
                    continue
                fp = os.path.join(root, fn)
                rel = os.path.relpath(fp, self.out_dir).replace("\\", "/")
                sums.append(f"{sha256_file(fp)}  {rel}")
        sums_path = os.path.join(self.out_dir, "sha256sums.txt")
        with open(sums_path, "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(sums) + "\n")

        if self.replica_dir:
            for root, _, files in os.walk(self.out_dir):
                for fn in files:
                    src = os.path.join(root, fn)
                    rel = os.path.relpath(src, self.out_dir)
                    dst = os.path.join(self.replica_dir, rel)
                    os.makedirs(os.path.dirname(dst), exist_ok=True)
                    shutil.copy2(src, dst)
            verify_bundle(self.replica_dir)
        return mf_path, sums_path


def verify_bundle(bundle_dir: str) -> int:
    sums_path = os.path.join(bundle_dir, "sha256sums.txt")
    assert os.path.isfile(sums_path), f"missing {sums_path}"
    checked = 0
    with open(sums_path, "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            exp, rel = line.split("  ", 1)
            fp = os.path.join(bundle_dir, rel)
            assert os.path.isfile(fp), f"missing file {rel}"
            got = sha256_file(fp)
            assert got == exp, f"checksum mismatch for {rel}: {got} != {exp}"
            checked += 1
    return checked


def run_self_test():
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    class MockNode(BaseHTTPRequestHandler):
        boot = "boot-a"
        def log_message(self, *_): pass
        def do_GET(self):
            if self.path == "/v1/status":
                body = json.dumps({
                    "active_tip": {"height": 42, "id": "a" * 96},
                    "peer_count": 2, "spool_used_bytes": 0,
                    "pruned_below_height": 0, "prune_error_count": 0,
                    "sync_stage": "synced", "boot_id": MockNode.boot,
                }).encode()
            elif self.path.startswith("/v1/events"):
                evs = [
                    {"seq": 1, "unix_ms": 1000, "boot_id": MockNode.boot, "event_type": "peer_connected", "payload": {"peer_count": 1}},
                    {"seq": 2, "unix_ms": 2000, "boot_id": MockNode.boot, "event_type": "reorg", "payload": {"detached_blocks": 1}},
                    {"seq": 3, "unix_ms": 3000, "boot_id": MockNode.boot, "event_type": "prune_result", "payload": {"ok": True}},
                ]
                body = json.dumps({"boot_id": MockNode.boot, "events": evs}).encode()
            elif self.path == "/v1/mempool/status":
                body = json.dumps({"tx_count": 3}).encode()
            elif self.path == "/v1/storage/status":
                body = json.dumps({"db_file_bytes": 4096, "wal_file_bytes": 1024}).encode()
            else:
                self.send_response(404); self.end_headers(); return
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    srv = HTTPServer(("127.0.0.1", 0), MockNode)
    port = srv.server_address[1]
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        with tempfile.TemporaryDirectory(prefix="upow-pilot-coll-") as tmp:
            primary = os.path.join(tmp, "primary")
            replica = os.path.join(tmp, "replica")
            coll = PilotCollector(
                primary, replica, "run-selftest", "4da54b2", "f055" * 16,
                "node-1", "archive", f"http://127.0.0.1:{port}",
                max_events_per_chunk=2,
            )
            coll.emit_event("operator_note", {
                "msg": "Authorization: Bearer supersecretTOKEN123456 passphrase=mysecretpass",
                "private_key_hex": "deadbeef" * 12,
                "wg_private_key": "ABCDE12345=",
            })
            coll.collect_heartbeat()
            MockNode.boot = "boot-b"
            coll.collect_heartbeat(simulated_gap_s=185.0, planned_gap=False)
            coll.collect_heartbeat(simulated_gap_s=385.0, planned_gap=True)
            coll.write_manifest_and_replicate(final_close=True)

            # Simulate complete loss of primary host!
            shutil.rmtree(primary)
            assert not os.path.exists(primary)

            # Verify off-host replica integrity, redaction, events, restart, and gap classification!
            checked = verify_bundle(replica)
            mf = json.load(open(os.path.join(replica, "manifest.json"), encoding="utf-8"))
            assert mf["final_chunk_closed"] is True
            assert len(mf["coverage_gaps"]) == 2
            assert mf["coverage_gaps"][0]["status"] == "UNPLANNED"
            assert mf["coverage_gaps"][1]["status"] == "PLANNED"
            assert mf["drop_count"] == 0
            combined = ""
            for ch in mf["chunks"]:
                with gzip.open(os.path.join(replica, ch["file"]), "rt", encoding="utf-8") as gz:
                    combined += gz.read()
            for leaked in ("supersecretTOKEN123456", "mysecretpass", "deadbeefdeadbeef", "ABCDE12345="):
                assert leaked not in combined, f"SECRET LEAKED: {leaked}"
            for expected_ev in ("node_peer_connected", "node_reorg", "node_prune_result", "node_restart"):
                assert expected_ev in combined, f"MISSING EVENT: {expected_ev}"
            assert "[REDACTED]" in combined
            print(f"PILOT_COLLECTOR_SELFTEST_PASS files_verified={checked} chunks={len(mf['chunks'])} gaps_classified=2 events=ok restart_detected=true redaction=ok final_chunk_closed=true primary_loss_survived=true")
    finally:
        srv.shutdown()


def main():
    ap = argparse.ArgumentParser(description="U-PoW Phase 8.8D Pilot Collector")
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--out-dir")
    ap.add_argument("--replica-dir")
    ap.add_argument("--run-id", default=f"pilot-{int(time.time())}")
    ap.add_argument("--git-commit", default="unknown")
    ap.add_argument("--manifest-sha256", default="unknown")
    ap.add_argument("--node-id", default="node-1")
    ap.add_argument("--role", default="archive")
    ap.add_argument("--api-url", default="http://127.0.0.1:4201")
    ap.add_argument("--interval-s", type=int, default=30)
    ap.add_argument("--duration-s", type=int, default=86400)
    ap.add_argument("--replicate-every-s", type=int, default=300)
    ap.add_argument("--node-pid", type=int, default=None)
    ap.add_argument("--planned-stop-marker", default=None)
    args = ap.parse_args()
    if args.self_test:
        run_self_test()
        return
    if not args.out_dir:
        ap.error("--out-dir is required unless --self-test is set")
    coll = PilotCollector(
        args.out_dir, args.replica_dir, args.run_id, args.git_commit,
        args.manifest_sha256, args.node_id, args.role, args.api_url,
        node_pid=args.node_pid,
        planned_stop_marker=args.planned_stop_marker,
    )
    import signal
    stop_flag = {"stop": False, "planned": False}
    def _handle_stop(signum, _frame):
        stop_flag["stop"] = True
        stop_flag["planned"] = True
    for sig_name in ("SIGINT", "SIGTERM"):
        sig = getattr(signal, sig_name, None)
        if sig is not None:
            try:
                signal.signal(sig, _handle_stop)
            except Exception:
                pass
    t_start = time.monotonic()
    last_rep = t_start
    coll.emit_event("collector_started", {"interval_s": args.interval_s, "duration_s": args.duration_s})
    try:
        while (time.monotonic() - t_start) < args.duration_s and not stop_flag["stop"]:
            coll.collect_heartbeat()
            if (time.monotonic() - last_rep) >= args.replicate_every_s:
                coll.write_manifest_and_replicate(final_close=False)
                last_rep = time.monotonic()
            slept = 0.0
            while slept < args.interval_s and not stop_flag["stop"]:
                if args.planned_stop_marker and os.path.exists(args.planned_stop_marker):
                    stop_flag["stop"] = True
                    stop_flag["planned"] = True
                    break
                time.sleep(min(0.5, args.interval_s - slept))
                slept += 0.5
    except KeyboardInterrupt:
        coll.emit_event("collector_interrupted", {})
    finally:
        coll.emit_event("collector_stopped", {"planned": stop_flag["planned"]})
        coll.write_manifest_and_replicate(final_close=True)


if __name__ == "__main__":
    main()
