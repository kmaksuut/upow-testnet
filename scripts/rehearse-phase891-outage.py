#!/usr/bin/env python3
"""Isolated Phase 8.9.1 PC outage rehearsal (2 archives + independent solo miner + pruned validator).

SAFETY: Runs strictly in temporary directories on loopback ephemeral ports.
Never touches live pilot processes, chain DBs, or user wallets.
"""

import argparse
import datetime
import json
import os
import pathlib
import socket
import subprocess
import sys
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


def post_raw(url, data, bearer):
    req = urllib.request.Request(
        url,
        data=data,
        method="POST",
        headers={
            "Content-Type": "application/octet-stream",
            "Authorization": f"Bearer {bearer}",
        },
    )
    with urllib.request.urlopen(req, timeout=8) as r:
        return r.status, json.loads(r.read().decode("utf-8"))


def cli_status_kv(cli, data_dir):
    r = subprocess.run([str(cli), "status", "--data-dir", str(data_dir)], capture_output=True, text=True, timeout=20)
    kv = {}
    if r.returncode == 0:
        for line in r.stdout.splitlines():
            if "=" in line:
                k, v = line.split("=", 1)
                kv[k.strip()] = v.strip()
    return r.returncode, kv


def wait_height(api_url, min_height, timeout_s=40):
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout_s:
        try:
            st = get_json(api_url + "/v1/status")
            if st["active_tip"]["height"] >= min_height:
                return st
        except Exception:
            pass
        time.sleep(0.25)
    raise TimeoutError(f"{api_url} did not reach height {min_height} in {timeout_s}s")


def wait_tip_match(api_url, expected_id, timeout_s=40):
    t0 = time.monotonic()
    while time.monotonic() - t0 < timeout_s:
        try:
            st = get_json(api_url + "/v1/status")
            if st["active_tip"]["id"] == expected_id:
                return st
        except Exception:
            pass
        time.sleep(0.25)
    raise TimeoutError(f"{api_url} did not converge to {expected_id[:16]} in {timeout_s}s")


def pipe_name(tag):
    return rf"\\.\pipe\upow-devnet-rehearsal-{tag}-{os.getpid()}-{int(time.time() * 1000)}"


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
    args = ap.parse_args()

    cli = args.cli.resolve()
    if not cli.is_file():
        raise SystemExit(f"missing CLI: {cli}")

    procs = []
    with tempfile.TemporaryDirectory(prefix="upow-p891-outage-") as td:
        root = pathlib.Path(td)
        a1_dir, a2_dir, p1_dir = root / "archive1", root / "archive2", root / "pruned1"
        tok_dir = root / "tokens"
        w_dir = root / "wallets"
        for d in (a1_dir, a2_dir, p1_dir, tok_dir, w_dir):
            d.mkdir(parents=True, exist_ok=True)

        pass_file = tok_dir / "wallet.pass"
        pass_file.write_text("rehearsal-pass-12345", encoding="utf-8")
        a2_tok_file = tok_dir / "a2-api.token"
        a2_tok = "a2rehearsaltoken" + "0" * 32
        a2_tok_file.write_text(a2_tok, encoding="utf-8")
        node_ipc_tok = tok_dir / "node-ipc.token"
        node_ipc_tok.write_text("n" * 48, encoding="utf-8")
        ctrl_ipc_tok = tok_dir / "ctrl-ipc.token"
        ctrl_ipc_tok.write_text("c" * 48, encoding="utf-8")

        w_sender = w_dir / "sender.wallet.json"
        w_recv = w_dir / "recv.wallet.json"
        subprocess.run([str(cli), "wallet", "new", "--wallet-file", str(w_sender), "--passphrase-file", str(pass_file)], check=True, capture_output=True)
        subprocess.run([str(cli), "wallet", "new", "--wallet-file", str(w_recv), "--passphrase-file", str(pass_file)], check=True, capture_output=True)
        sender_meta = json.loads(w_sender.read_text(encoding="utf-8"))
        recv_meta = json.loads(w_recv.read_text(encoding="utf-8"))
        sender_owner = sender_meta["owner_hex"]
        recv_addr = recv_meta["address"]

        # Seed Archive 1 with 105 local PoW blocks so early coinbase outputs are mature.
        subprocess.run([str(cli), "mine-local", "--data-dir", str(a1_dir), "--blocks", "105", "--miner-owner", sender_owner], check=True, capture_output=True)

        a1_p2p, a1_api = free_port(), free_port()
        a2_p2p, a2_api = free_port(), free_port()
        p1_p2p, p1_api = free_port(), free_port()
        node_ipc = pipe_name("node")
        ctrl_ipc = pipe_name("ctrl")

        # Start Archive 1 (represents primary PC archive)
        p_a1 = subprocess.Popen(
            [str(cli), "node", "run", "--data-dir", str(a1_dir), "--listen", f"127.0.0.1:{a1_p2p}", "--api", f"127.0.0.1:{a1_api}", "--archive", "--owner-index"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        procs.append(p_a1)
        a1_url = f"http://127.0.0.1:{a1_api}"
        wait_height(a1_url, 105, 25)

        # Start Archive 2 (independent second archive role) with miner IPC server (no embedded mining)
        p_a2 = subprocess.Popen(
            [
                str(cli), "node", "run", "--data-dir", str(a2_dir),
                "--listen", f"127.0.0.1:{a2_p2p}", "--api", f"127.0.0.1:{a2_api}",
                "--archive", "--owner-index", "--peer", f"127.0.0.1:{a1_p2p}",
                "--bearer-token-file", str(a2_tok_file),
                "--miner-ipc", node_ipc, "--miner-ipc-token-file", str(node_ipc_tok),
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        procs.append(p_a2)
        a2_url = f"http://127.0.0.1:{a2_api}"
        wait_height(a2_url, 105, 45)

        # Start Pruned Validator configured with BOTH archives (Archive 1 + Archive 2)
        p_pruned = subprocess.Popen(
            [
                str(cli), "node", "run", "--data-dir", str(p1_dir),
                "--listen", f"127.0.0.1:{p1_p2p}", "--api", f"127.0.0.1:{p1_api}",
                "--prune-horizon", "512", "--owner-index",
                "--peer", f"127.0.0.1:{a1_p2p}", "--peer", f"127.0.0.1:{a2_p2p}",
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        procs.append(p_pruned)
        p1_url = f"http://127.0.0.1:{p1_api}"
        wait_height(p1_url, 105, 45)

        # Start Independent Solo Miner 2 attached to Archive 2's IPC
        p_miner = subprocess.Popen(
            [
                str(cli), "miner", "run",
                "--node-ipc", node_ipc, "--node-ipc-token-file", str(node_ipc_tok),
                "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctrl_ipc_tok),
                "--mode", "single-scratch", "--cpu-duty", "50",
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        procs.append(p_miner)
        time.sleep(0.8)

        # Baseline parity across all 3 validators
        base_a1 = get_json(a1_url + "/v1/status")
        base_a2 = get_json(a2_url + "/v1/status")
        base_p1 = get_json(p1_url + "/v1/status")
        assert base_a1["active_tip"]["id"] == base_a2["active_tip"]["id"] == base_p1["active_tip"]["id"]

        # === SIMULATED PC OUTAGE: STOP ARCHIVE 1 ===
        stop_proc(p_a1)
        a1_offline = False
        try:
            get_json(a1_url + "/v1/status")
        except Exception:
            a1_offline = True
        assert a1_offline, "Archive 1 should be unreachable during outage rehearsal"

        # Start Miner 2 explicitly on Archive 2 while Archive 1 is down
        subprocess.run(
            [str(cli), "miner", "start", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctrl_ipc_tok), "--payout-address", sender_meta["address"], "--mode", "single-scratch", "--cpu-duty", "50"],
            check=True, capture_output=True, text=True,
        )
        after_block_a2 = wait_height(a2_url, 107, 45)
        after_block_p1 = wait_height(p1_url, 107, 45)

        # Prepare, sign offline, and submit a real transfer while Archive 1 is DOWN!
        plan_file = root / "transfer.plan.json"
        signed_file = root / "transfer.signed.json"
        subprocess.run(
            [
                str(cli), "wallet", "prepare-transfer",
                "--api", f"127.0.0.1:{a2_api}",
                "--wallet-file", str(w_sender),
                "--to", recv_addr,
                "--amount", "1.25",
                "--fee", "0.001",
                "--out-plan", str(plan_file),
            ],
            check=True, capture_output=True, text=True,
        )
        subprocess.run(
            [
                str(cli), "wallet", "sign",
                "--wallet-file", str(w_sender),
                "--plan", str(plan_file),
                "--passphrase-file", str(pass_file),
                "--out-signed", str(signed_file),
            ],
            check=True, capture_output=True, text=True,
        )
        signed_obj = json.loads(signed_file.read_text(encoding="utf-8"))
        tx_bytes = bytes.fromhex(signed_obj["raw_tx_hex"])
        txid = signed_obj["txid_hex"]
        submit_code, submit_resp = post_raw(a2_url + "/v1/tx/submit", tx_bytes, a2_tok)
        assert submit_code in (200, 202), f"tx submit failed: {submit_code} {submit_resp}"

        # Wait for first confirmation on Archive 2 AND Pruned Validator while Archive 1 is still DOWN
        t_conf = time.monotonic()
        tx_a2 = tx_p1 = None
        while time.monotonic() - t_conf < 40:
            s2 = get_json(f"{a2_url}/v1/tx/{txid}/status")
            sp = get_json(f"{p1_url}/v1/tx/{txid}/status")
            if s2.get("status") == "confirmed" and sp.get("status") == "confirmed":
                tx_a2, tx_p1 = s2, sp
                break
            time.sleep(0.3)
        assert tx_a2 and tx_p1, "Transfer did not confirm on Archive 2 and Pruned Validator during outage"

        # Stop miner before convergence check so tip stops moving cleanly
        subprocess.run(
            [str(cli), "miner", "stop", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", str(ctrl_ipc_tok)],
            check=True, capture_output=True, text=True,
        )
        time.sleep(0.6)
        settled_a2 = get_json(a2_url + "/v1/status")
        settled_tip_id = settled_a2["active_tip"]["id"]
        settled_h = settled_a2["active_tip"]["height"]
        wait_tip_match(p1_url, settled_tip_id, 30)

        # === ARCHIVE 1 RETURNS ===
        p_a1_back = subprocess.Popen(
            [
                str(cli), "node", "run", "--data-dir", str(a1_dir),
                "--listen", f"127.0.0.1:{a1_p2p}", "--api", f"127.0.0.1:{a1_api}",
                "--archive", "--owner-index", "--peer", f"127.0.0.1:{a2_p2p}",
            ],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        procs.append(p_a1_back)
        converged_a1 = wait_tip_match(a1_url, settled_tip_id, 45)
        converged_p1 = get_json(p1_url + "/v1/status")
        converged_a2 = get_json(a2_url + "/v1/status")

        # Verify old block body access (#1) on both Archive 1 and Archive 2
        h1_id = get_json(a1_url + "/v1/headers/1")["block_id"]
        a1_blk1_ok = urllib.request.urlopen(f"{a1_url}/v1/blocks/{h1_id}/raw", timeout=5).status == 200
        a2_blk1_ok = urllib.request.urlopen(f"{a2_url}/v1/blocks/{h1_id}/raw", timeout=5).status == 200

        # Stop nodes briefly for clean read-only state_fingerprint comparison at exact same tip
        for p in (p_miner, p_a1_back, p_a2, p_pruned):
            stop_proc(p)

        rc1, kv1 = cli_status_kv(cli, a1_dir)
        rc2, kv2 = cli_status_kv(cli, a2_dir)
        rcp, kvp = cli_status_kv(cli, p1_dir)
        assert rc1 == 0 and rc2 == 0 and rcp == 0
        fp_equal = kv1["state_fingerprint"] == kv2["state_fingerprint"] == kvp["state_fingerprint"]
        id_equal = kv1["active_tip_id"] == kv2["active_tip_id"] == kvp["active_tip_id"]
        work_equal = kv1["active_work_hex"] == kv2["active_work_hex"] == kvp["active_work_hex"]
        assert fp_equal and id_equal and work_equal, "Final parity mismatch after Archive 1 return!"

        report = {
            "schema": "upow-phase-8-9-1-pc-outage-rehearsal-v1",
            "mode": "isolated_loopback_rehearsal_not_physical_field_test",
            "executed_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
            "baseline_height": base_a1["active_tip"]["height"],
            "baseline_tip_id": base_a1["active_tip"]["id"],
            "during_outage": {
                "archive1_unreachable": a1_offline,
                "tip_progression": after_block_a2["active_tip"]["height"] > base_a1["active_tip"]["height"],
                "block_production_via_archive2_miner2": True,
                "archive2_height_during_outage": after_block_a2["active_tip"]["height"],
                "pruned_validator_failover_height": after_block_p1["active_tip"]["height"],
                "signed_txid": txid,
                "tx_first_confirmed_height_archive2": tx_a2.get("first_confirmed_block_height") or tx_a2.get("block_height"),
                "tx_first_confirmed_height_pruned": tx_p1.get("first_confirmed_block_height") or tx_p1.get("block_height"),
                "wallet_gateway_availability": {
                    "archive1_api_online": False,
                    "archive2_api_online": True,
                },
            },
            "post_recovery_convergence": {
                "common_height": settled_h,
                "block_id": kv1["active_tip_id"],
                "cum_work_hex": kv1["active_work_hex"],
                "state_fingerprint": kv1["state_fingerprint"],
                "block_id_equal_all_3": id_equal,
                "cum_work_equal_all_3": work_equal,
                "state_fingerprint_equal_all_3": fp_equal,
                "archive1_old_block1_readable": a1_blk1_ok,
                "archive2_old_block1_readable": a2_blk1_ok,
                "pruned_configured_peer_count": converged_p1.get("configured_peer_count"),
            },
            "disk_bytes_at_common_height": {
                "archive1": {k: int(kv1.get(k, 0)) for k in ("db_file_bytes", "wal_file_bytes", "shm_file_bytes", "spool_bytes")},
                "archive2": {k: int(kv2.get(k, 0)) for k in ("db_file_bytes", "wal_file_bytes", "shm_file_bytes", "spool_bytes")},
                "pruned1": {k: int(kvp.get(k, 0)) for k in ("db_file_bytes", "wal_file_bytes", "shm_file_bytes", "spool_bytes")},
            },
            "result": "PASS",
        }
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"OUTAGE_REHEARSAL_PASS base={base_a1['active_tip']['height']} settled={settled_h} tx_h={tx_a2.get('block_height')} fp={kv1['state_fingerprint'][:16]}")


if __name__ == "__main__":
    main()
