#!/usr/bin/env python3
"""Controlled isolated PC single-scratch H/s benchmark (matches Android 50% duty profile)."""

import argparse
import datetime
import json
import os
import pathlib
import socket
import subprocess
import tempfile
import time
import urllib.request


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def get_json(url):
    with urllib.request.urlopen(url, timeout=5) as r:
        return json.loads(r.read().decode("utf-8"))


def stop_proc(p):
    if p is None or p.poll() is not None:
        return
    p.terminate()
    try:
        p.wait(timeout=8)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait(timeout=5)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--cli", type=pathlib.Path, required=True)
    ap.add_argument("--out", type=pathlib.Path, required=True)
    ap.add_argument("--duty", type=int, default=50)
    ap.add_argument("--duration-s", type=int, default=30)
    ap.add_argument("--warmup-s", type=int, default=3)
    args = ap.parse_args()

    cli = args.cli.resolve()
    with tempfile.TemporaryDirectory(prefix="upow-p891-bench-") as td:
        root = pathlib.Path(td)
        ndir = root / "node"
        tdir = root / "tok"
        wdir = root / "wal"
        for d in (ndir, tdir, wdir):
            d.mkdir(parents=True, exist_ok=True)
        pf = tdir / "w.pass"
        pf.write_text("bench-pass-12345", encoding="utf-8")
        wf = wdir / "m.wallet.json"
        subprocess.run([str(cli), "wallet", "new", "--wallet-file", str(wf), "--passphrase-file", str(pf)], check=True, capture_output=True)
        payout = json.loads(wf.read_text(encoding="utf-8"))["address"]

        ntok = tdir / "node.tok"
        ctok = tdir / "ctrl.tok"
        ntok.write_text("n" * 48, encoding="utf-8")
        ctok.write_text("c" * 48, encoding="utf-8")
        p2p_p, api_p = free_port(), free_port()
        node_ipc = rf"\\.\pipe\upow-devnet-bench-node-{os.getpid()}"
        ctrl_ipc = rf"\\.\pipe\upow-devnet-bench-ctrl-{os.getpid()}"

        pn = subprocess.Popen(
            [str(cli), "node", "run", "--data-dir", str(ndir), "--listen", f"127.0.0.1:{p2p_p}", "--api", f"127.0.0.1:{api_p}", "--archive", "--miner-ipc", node_ipc, "--miner-ipc-token-file", str(ntok)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        pm = subprocess.Popen(
            [str(cli), "miner", "run", "--node-ipc", node_ipc, "--node-ipc-token-file", str(ntok), "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctok), "--mode", "single-scratch", "--cpu-duty", str(args.duty)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            url = f"http://127.0.0.1:{api_p}"
            for _ in range(40):
                try:
                    get_json(url + "/v1/status")
                    break
                except Exception:
                    time.sleep(0.2)

            subprocess.run(
                [str(cli), "miner", "start", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctok), "--payout-address", payout, "--mode", "single-scratch", "--cpu-duty", str(args.duty)],
                check=True, capture_output=True, text=True,
            )
            time.sleep(args.warmup_s)
            st0 = get_json(url + "/v1/status")
            t0 = time.monotonic()
            samples = []
            while time.monotonic() - t0 < args.duration_s:
                out = subprocess.check_output(
                    [str(cli), "miner", "status", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctok)],
                    text=True,
                )
                parsed = json.loads(out)
                if isinstance(parsed.get("status"), dict):
                    parsed = parsed["status"]
                samples.append(parsed)
                time.sleep(5)
            elapsed = time.monotonic() - t0
            st1 = get_json(url + "/v1/status")

            subprocess.run(
                [str(cli), "miner", "stop", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctok)],
                check=True, capture_output=True, text=True,
            )
            last = samples[-1]
            w0 = int(st0["active_tip"]["work_hex"], 16)
            w1 = int(st1["active_tip"]["work_hex"], 16)
            est_net_hps = round((w1 - w0) / elapsed, 3) if elapsed > 0 else 0.0

            report = {
                "schema": "upow-phase-8-9-1-miner-benchmark-v1",
                "executed_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                "platform": "windows-x86_64",
                "cpu_note": os.environ.get("PROCESSOR_IDENTIFIER", "unknown"),
                "mode": "single_scratch",
                "scratch_count_total": last.get("scratch_count_total"),
                "cpu_duty_pct": args.duty,
                "warmup_s": args.warmup_s,
                "measured_duration_s": round(elapsed, 2),
                "miner_session_hps": last.get("hashes_per_sec"),
                "attempts_total": last.get("attempts_total"),
                "found_blocks": last.get("found_blocks"),
                "accepted_blocks": last.get("accepted_blocks"),
                "stale_jobs": last.get("stale_jobs"),
                "rejected_candidates": last.get("rejected_candidates"),
                "max_pow_queue_depth": max(s.get("pow_queue_depth", 0) for s in samples),
                "max_verify_wait_p95_ms": max(s.get("verify_wait_p95_ms", 0) for s in samples),
                "interruptions_or_pauses": [s.get("pause_reason") for s in samples if s.get("pause_reason")],
                "estimated_network_hashrate_hps_separate_series": est_net_hps,
                "android_comparison_status": "NOT_RUN (no physical ADB device connected)",
            }
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            print(f"MINER_BENCH_PASS session_hps={report['miner_session_hps']} net_est_hps={est_net_hps} found={report['found_blocks']} accepted={report['accepted_blocks']}")
        finally:
            stop_proc(pm)
            stop_proc(pn)


if __name__ == "__main__":
    main()
