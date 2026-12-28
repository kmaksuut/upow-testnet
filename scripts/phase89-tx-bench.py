#!/usr/bin/env python3
"""U-PoW Phase 8.9B.3 — Controlled 2-sender signed transfer & mempool drain benchmark.

Measures:
- Per-TxID correlation: client_submit_utc_ms, node_accept_utc_ms, first_active_block_height,
  first_active_block_id, first_confirmed_utc_ms, first_confirm_latency_ms,
  confirmation_depth_at_end, reorg_seen, terminal_status, mempool_last_event, mempool_last_reason.
- Accepted TPS (mempool admission rate) vs chain-confirmed TPS (active block inclusion rate).
- First-confirmation latency p50 / p95 / p99 (ms), sample count, workload, and time window.
- Explains every test tx remaining in mempool at run end (if any).

Strictly uses temporary isolated devnet wallets and data directories.
NEVER touches user wallets or writes private keys / passphrases into the JSON report.
"""

import argparse
import datetime
import json
import os
import platform
import re
import secrets
import shutil
import socket
import subprocess
import tempfile
import time
import urllib.request


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def percentile(values, pct: float):
    if not values:
        return None
    s = sorted(values)
    idx = int(round((len(s) - 1) * pct))
    idx = max(0, min(len(s) - 1, idx))
    return round(s[idx], 2)


def http_get_json(url: str, timeout: float = 5.0):
    with urllib.request.urlopen(url, timeout=timeout) as r:
        return json.loads(r.read().decode("utf-8"))


def wait_ready(api_url: str, proc=None, stderr_path=None, timeout_s: float = 25.0):
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc is not None and proc.poll() is not None:
            err = ""
            if stderr_path and os.path.isfile(stderr_path):
                err = open(stderr_path, "r", encoding="utf-8", errors="replace").read().strip()
            raise RuntimeError(f"node exited early (rc={proc.returncode}): {err}")
        try:
            r = http_get_json(f"{api_url}/readyz", timeout=2.0)
            if r.get("ready"):
                return
        except Exception:
            pass
        time.sleep(0.2)
    err = ""
    if stderr_path and os.path.isfile(stderr_path):
        err = open(stderr_path, "r", encoding="utf-8", errors="replace").read().strip()
    raise RuntimeError(f"node did not become ready at {api_url}: {err}")


def wait_miner_ready(cli: str, ctrl_ipc: str, ctrl_tok: str, timeout_s: float = 10.0):
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        res = subprocess.run(
            [cli, "miner", "status", "--control-ipc", ctrl_ipc, "--control-ipc-token-file", ctrl_tok],
            capture_output=True, text=True, check=False,
        )
        if res.returncode == 0:
            return
        time.sleep(0.2)
    raise RuntimeError("miner control IPC did not become ready")


def parse_kv(output: str):
    out = {}
    for line in output.splitlines():
        for m in re.finditer(r"([a-zA-Z0-9_]+)=([^\s]+)", line):
            out[m.group(1)] = m.group(2)
    return out


def run_cli(cli: str, args: list):
    res = subprocess.run([cli, *args], capture_output=True, text=True, check=False)
    if res.returncode != 0:
        raise RuntimeError(f"CLI failed ({' '.join(args[:4])}): {res.stderr.strip() or res.stdout.strip()}")
    return res.stdout


def create_temp_wallet(cli: str, tmp: str, name: str):
    wfile = os.path.join(tmp, f"{name}.wallet.json")
    pfile = os.path.join(tmp, f"{name}.pass")
    with open(pfile, "w", encoding="utf-8") as f:
        f.write(secrets.token_hex(16))
    run_cli(cli, ["wallet", "new", "--network", "devnet", "--wallet-file", wfile, "--passphrase-file", pfile])
    kv = parse_kv(run_cli(cli, ["wallet", "address", "--wallet-file", wfile]))
    return {"name": name, "wallet_file": wfile, "pass_file": pfile, "address": kv["address"], "owner_hex": kv["owner"]}


def main():
    ap = argparse.ArgumentParser(description="Phase 8.9 controlled 2-sender tx & mempool drain bench")
    ap.add_argument("--cli", required=True, help="Path to upow-cli binary")
    ap.add_argument("--rounds", type=int, default=3, help="Number of 2-sender rounds (1 tx per sender per round)")
    ap.add_argument("--include-burn-tx", action="store_true", help="Include 1 protocol-burn tx from sender A")
    ap.add_argument("--drain-timeout-s", type=int, default=90, help="Max seconds to wait for mempool drain per round")
    ap.add_argument("--out-json", required=True, help="Output redacted JSON report path")
    ap.add_argument("--keep-temp", action="store_true")
    args = ap.parse_args()

    cli = os.path.abspath(args.cli)
    if not os.path.isfile(cli):
        raise FileNotFoundError(cli)

    tmp = tempfile.mkdtemp(prefix="upow-p89-txbench-")
    node_proc = None
    miner_proc = None
    node_err_f = None
    try:
        w_a = create_temp_wallet(cli, tmp, "sender_a")
        w_b = create_temp_wallet(cli, tmp, "sender_b")
        w_recv = create_temp_wallet(cli, tmp, "receiver")

        # Pre-mine mature coinbases for BOTH independent senders so each round has independent confirmed UTXOs.
        chain_dir = os.path.join(tmp, "chain")
        run_cli(cli, ["init", "--data-dir", chain_dir, "--profile", "low1g", "--owner-index"])
        n_utxos = max(1, args.rounds + (1 if args.include_burn_tx else 0))
        run_cli(cli, ["mine-local", "--data-dir", chain_dir, "--blocks", str(n_utxos), "--miner-owner", w_a["owner_hex"]])
        run_cli(cli, ["mine-local", "--data-dir", chain_dir, "--blocks", str(n_utxos), "--miner-owner", w_b["owner_hex"]])
        run_cli(cli, ["mine-local", "--data-dir", chain_dir, "--blocks", "100", "--miner-owner", w_recv["owner_hex"]])

        run_tag = secrets.token_hex(5)
        p2p_port = free_port()
        api_port = free_port()
        api_url = f"http://127.0.0.1:{api_port}"
        tok_file = os.path.join(tmp, "api.token")
        node_ipc_tok = os.path.join(tmp, "node-ipc.token")
        ctrl_ipc_tok = os.path.join(tmp, "ctrl-ipc.token")
        for p in (tok_file, node_ipc_tok, ctrl_ipc_tok):
            with open(p, "w", encoding="utf-8") as f:
                f.write(secrets.token_hex(24))

        if platform.system() == "Windows":
            node_ipc = rf"\\.\pipe\upow-devnet-p89-node-{run_tag}"
            ctrl_ipc = rf"\\.\pipe\upow-devnet-p89-ctrl-{run_tag}"
        else:
            node_ipc = os.path.join(tmp, "node-miner.sock")
            ctrl_ipc = os.path.join(tmp, "miner-ctrl.sock")

        node_err_path = os.path.join(tmp, "node.err.log")
        node_err_f = open(node_err_path, "w", encoding="utf-8")
        node_proc = subprocess.Popen(
            [
                cli, "node", "run",
                "--data-dir", chain_dir,
                "--profile", "low1g",
                "--listen", f"127.0.0.1:{p2p_port}",
                "--api", f"127.0.0.1:{api_port}",
                "--archive",
                "--bearer-token-file", tok_file,
                "--miner-ipc", node_ipc,
                "--miner-ipc-token-file", node_ipc_tok,
            ],
            stdout=node_err_f,
            stderr=subprocess.STDOUT,
        )
        wait_ready(api_url, proc=node_proc, stderr_path=node_err_path)

        miner_proc = subprocess.Popen(
            [
                cli, "miner", "run",
                "--node-ipc", node_ipc,
                "--node-ipc-token-file", node_ipc_tok,
                "--control-ipc", ctrl_ipc,
                "--control-ipc-token-file", ctrl_ipc_tok,
                "--mode", "single-scratch",
                "--cpu-duty", "100",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        wait_miner_ready(cli, ctrl_ipc, ctrl_ipc_tok)

        st_start = http_get_json(f"{api_url}/v1/status")
        start_height = st_start["active_tip"]["height"]
        window_start_utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
        t_window_start = time.monotonic()

        # Build round schedule: each round submits 1 signed tx from sender_a AND 1 from sender_b before draining via miner.
        rounds = []
        for r in range(args.rounds):
            rounds.append([
                (w_a, w_recv["address"], "1.0", "0.001", "0", "normal_transfer"),
                (w_b, w_recv["address"], "1.0", "0.001", "0", "normal_transfer"),
            ])
        if args.include_burn_tx:
            rounds.append([
                (w_a, w_recv["address"], "0.5", "0.001", "0.25", "transfer_with_burn"),
            ])

        records = []
        tx_counter = 0
        total_submit_s = 0.0

        # Start miner once? Wait: to measure clean mempool acceptance BEFORE confirmation, keep miner paused while submitting a round,
        # then start miner to drain that round into a block and record exact first-confirmation latency!
        for round_idx, round_jobs in enumerate(rounds, 1):
            round_recs = []
            for sender, to_addr, amt, fee, burn, kind in round_jobs:
                tx_counter += 1
                plan_file = os.path.join(tmp, f"tx{tx_counter}.plan.json")
                signed_file = os.path.join(tmp, f"tx{tx_counter}.signed.json")
                run_cli(cli, [
                    "wallet", "prepare-transfer",
                    "--wallet-file", sender["wallet_file"],
                    "--api", f"127.0.0.1:{api_port}",
                    "--to", to_addr, "--amount", amt, "--fee", fee, "--burn", burn,
                    "--out-plan", plan_file,
                ])
                sign_kv = parse_kv(run_cli(cli, [
                    "wallet", "sign",
                    "--wallet-file", sender["wallet_file"],
                    "--plan", plan_file,
                    "--out-signed", signed_file,
                    "--passphrase-file", sender["pass_file"],
                ]))
                txid = sign_kv["txid"]
                t0_mono = time.monotonic()
                submit_ms = int(time.time() * 1000)
                accepted = False
                accept_ms = None
                err_msg = None
                try:
                    run_cli(cli, [
                        "wallet", "submit",
                        "--signed", signed_file,
                        "--api", f"127.0.0.1:{api_port}",
                        "--bearer-token-file", tok_file,
                    ])
                    accept_ms = int(time.time() * 1000)
                    accepted = True
                except Exception as exc:
                    err_msg = str(exc)
                total_submit_s += max(0.0, time.monotonic() - t0_mono)

                rec = {
                    "round": round_idx,
                    "txid": txid,
                    "sender": sender["name"],
                    "tx_type": kind,
                    "amount_upow": amt,
                    "fee_upow": fee,
                    "burn_upow": burn,
                    "client_submit_utc_ms": submit_ms,
                    "node_accept_utc_ms": accept_ms,
                    "_submit_mono": t0_mono,
                    "accepted": accepted,
                    "submit_error": err_msg,
                    "first_active_block_height": None,
                    "first_active_block_id": None,
                    "first_confirmed_utc_ms": None,
                    "first_confirm_latency_ms": None,
                    "confirmation_depth_at_end": 0,
                    "reorg_seen": False,
                    "terminal_status": "mempool_waiting" if accepted else "rejected",
                    "mempool_last_event": None,
                    "mempool_last_reason": None,
                }
                records.append(rec)
                if accepted:
                    round_recs.append(rec)

            if round_recs:
                # Start miner to drain round into active chain block(s).
                run_cli(cli, [
                    "miner", "start",
                    "--control-ipc", ctrl_ipc,
                    "--control-ipc-token-file", ctrl_ipc_tok,
                    "--payout-address", w_recv["address"],
                    "--mode", "single-scratch",
                    "--cpu-duty", "100",
                ])
                deadline = time.monotonic() + args.drain_timeout_s
                while time.monotonic() < deadline:
                    all_done = True
                    for rec in round_recs:
                        if rec["terminal_status"] == "confirmed":
                            continue
                        st = http_get_json(f"{api_url}/v1/tx/{rec['txid']}/status?since_height={start_height}")
                        rec["mempool_last_event"] = st.get("mempool_last_event")
                        rec["mempool_last_reason"] = st.get("mempool_last_reason")
                        if st.get("status") == "confirmed":
                            now_ms = int(time.time() * 1000)
                            rec["first_active_block_height"] = st.get("first_confirmed_block_height") or st.get("block_height")
                            rec["first_active_block_id"] = st.get("first_confirmed_block_id") or st.get("block_id")
                            rec["first_confirmed_utc_ms"] = now_ms
                            rec["first_confirm_latency_ms"] = round((time.monotonic() - rec["_submit_mono"]) * 1000.0, 2)
                            rec["terminal_status"] = "confirmed"
                        else:
                            all_done = False
                    if all_done:
                        break
                    time.sleep(0.25)
                run_cli(cli, [
                    "miner", "stop",
                    "--control-ipc", ctrl_ipc,
                    "--control-ipc-token-file", ctrl_ipc_tok,
                ])

        t_window_end = time.monotonic()
        window_end_utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
        total_window_s = max(0.001, t_window_end - t_window_start)

        st_end = http_get_json(f"{api_url}/v1/status")
        mp_end = http_get_json(f"{api_url}/v1/mempool/status")
        end_height = st_end["active_tip"]["height"]

        # Final terminal state reconciliation & depth calculation.
        unexplained_mempool = []
        latencies = []
        for rec in records:
            st = http_get_json(
                f"{api_url}/v1/tx/{rec['txid']}/status?since_height={start_height}"
                + (f"&hint_block_id={rec['first_active_block_id']}" if rec["first_active_block_id"] else "")
            )
            rec["mempool_last_event"] = st.get("mempool_last_event") or rec["mempool_last_event"]
            rec["mempool_last_reason"] = st.get("mempool_last_reason") or rec["mempool_last_reason"]
            if st.get("status") == "confirmed":
                rec["confirmation_depth_at_end"] = st.get("confirmation_depth", st.get("confirmations", 0))
                if rec["first_active_block_id"] and st.get("block_id") != rec["first_active_block_id"]:
                    rec["reorg_seen"] = True
                rec["terminal_status"] = "confirmed"
                if rec["first_confirm_latency_ms"] is not None:
                    latencies.append(rec["first_confirm_latency_ms"])
            elif st.get("in_mempool"):
                rec["terminal_status"] = "mempool_waiting"
                unexplained_mempool.append({
                    "txid": rec["txid"],
                    "mempool_last_event": rec["mempool_last_event"],
                    "mempool_last_reason": rec["mempool_last_reason"] or "drain_timeout",
                })
            elif not rec["accepted"]:
                rec["terminal_status"] = "rejected"
            else:
                rec["terminal_status"] = st.get("mempool_last_event") or "evicted_or_unknown"
            rec.pop("_submit_mono", None)

        accepted_n = sum(1 for r in records if r["accepted"])
        confirmed_n = sum(1 for r in records if r["terminal_status"] == "confirmed")
        report = {
            "schema": "upow-phase89-tx-bench-v1",
            "environment": "isolated_local_windows_single_node_single_scratch_miner",
            "network_profile": st_end["network"],
            "chain_id": st_end["chain_id"],
            "window_start_utc": window_start_utc,
            "window_end_utc": window_end_utc,
            "window_elapsed_s": round(total_window_s, 3),
            "start_height": start_height,
            "end_height": end_height,
            "blocks_mined_during_bench": end_height - start_height,
            "workload": {
                "independent_senders": 2,
                "rounds": args.rounds,
                "include_burn_tx": bool(args.include_burn_tx),
                "total_submitted_txs": len(records),
                "accepted_txs": accepted_n,
                "confirmed_txs": confirmed_n,
                "rejected_txs": sum(1 for r in records if r["terminal_status"] == "rejected"),
                "mempool_remaining_at_end": mp_end["tx_count"],
                "unexplained_mempool_txs": unexplained_mempool,
            },
            "metrics": {
                "accepted_tps": round(accepted_n / max(0.001, total_submit_s), 3),
                "chain_confirmed_tps": round(confirmed_n / total_window_s, 3),
                "first_confirm_latency_sample_count": len(latencies),
                "first_confirm_latency_p50_ms": percentile(latencies, 0.50),
                "first_confirm_latency_p95_ms": percentile(latencies, 0.95),
                "first_confirm_latency_p99_ms": percentile(latencies, 0.99),
            },
            "transactions": records,
            "secrets_redacted": True,
        }
        os.makedirs(os.path.dirname(os.path.abspath(args.out_json)), exist_ok=True)
        with open(args.out_json, "w", encoding="utf-8", newline="\n") as f:
            json.dump(report, f, indent=2)
            f.write("\n")
        print(
            f"PHASE89_TX_BENCH_DONE submitted={len(records)} accepted={accepted_n} "
            f"confirmed={confirmed_n} mempool_end={mp_end['tx_count']} "
            f"p50_ms={report['metrics']['first_confirm_latency_p50_ms']} "
            f"p95_ms={report['metrics']['first_confirm_latency_p95_ms']} "
            f"p99_ms={report['metrics']['first_confirm_latency_p99_ms']} "
            f"out={args.out_json}"
        )
    finally:
        for proc in (miner_proc, node_proc):
            if proc is not None:
                proc.terminate()
                try:
                    proc.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    proc.kill()
        if node_err_f is not None:
            try:
                node_err_f.close()
            except Exception:
                pass
        if not args.keep_temp and os.path.isdir(tmp):
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
