"""Isolated five-process rehearsal. No existing database, wallet, ports or VPN required."""
import argparse
import os
import json
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time
import urllib.request

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("cli", type=Path)
parser.add_argument("--pilot-cli", type=Path)
parser.add_argument("--transfer", action="store_true", help="Mature rewards and relay a signed transfer")
args = parser.parse_args()
cli = args.cli.resolve(strict=True)
chain = "7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076"
genesis = "d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6"
opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def require(ok, detail):
    if not ok:
        raise RuntimeError(detail)


def run(*cmd, exe=cli, fail=False, secret=None):
    result = subprocess.run([exe, *cmd], input=secret, text=True, capture_output=True, timeout=600)
    require(result.returncode == (1 if fail else 0), result.stderr or "unexpected exit")
    return result.stdout


def endpoints(n):
    sockets = [socket.socket() for _ in range(n)]
    try:
        for s in sockets:
            s.bind(("127.0.0.1", 0))
        return [f"127.0.0.1:{s.getsockname()[1]}" for s in sockets]
    finally:
        for s in sockets:
            s.close()


def status(addr):
    with opener.open(f"http://{addr}/v1/status", timeout=3) as r:
        value = json.load(r)
    require(value["chain_id"] == chain and value["genesis_id"] == genesis, "foreign manifest")
    return value


def wait_for(addr, proc, predicate):
    end = time.monotonic() + 180
    while time.monotonic() < end:
        require(proc.poll() is None, "test node stopped")
        try:
            value = status(addr)
            if predicate(value):
                return value
        except OSError:
            pass
        time.sleep(.25)
    raise TimeoutError(addr)


with tempfile.TemporaryDirectory(prefix="upow-l1-check-") as temp:
    root = Path(temp)
    require(chain in run("network"), "wrong executable")
    dirs = [root / str(i) for i in range(5)]
    for d in dirs:
        d.mkdir()
        run("init", "--data-dir", d, "--owner-index")
    if args.pilot_cli:
        pilot = args.pilot_cli.resolve(strict=True)
        legacy = root / "pilot"
        legacy.mkdir()
        require("UPOW-DEVNET-0.8-A" in run("init", "--data-dir", legacy, exe=pilot), "wrong pilot")
        run("status", "--data-dir", legacy, fail=True)
        run("init", "--data-dir", legacy, fail=True)
        run("status", "--data-dir", dirs[0], exe=pilot, fail=True)
        print("PASS | foreign databases rejected both ways")
    wallet = root / "ephemeral.json"
    password = secrets.token_hex(32)+"\n"
    run("wallet", "new", "--wallet-file", wallet, secret=password)
    info = json.loads(wallet.read_text())
    require(info["address"].startswith("utn1"), "wrong address prefix")
    height = 101 if args.transfer else 3
    tag = secrets.token_hex(8)
    def endpoint(name):
        return (chr(92)*2+"."+chr(92)+"pipe"+chr(92)+"upow-devnet-t1-"+tag+name
                if os.name == "nt" else str(root/(name+".sock")))
    api_key, node_key, miner_key = [root / name for name in ("api", "node", "miner")]
    for key in (api_key, node_key, miner_key):
        key.write_text(secrets.token_hex(32),encoding="ascii")
    print("Mining isolated chain to",height)
    run("mine-local", "--data-dir", dirs[0], "--blocks", str(height), "--miner-owner", info["owner_hex"])
    ports = endpoints(10)
    processes = []
    try:
        for i, directory in enumerate(dirs):
            cmd = [cli, "node", "run", "--data-dir", directory, "--listen", ports[i],
                   "--api", ports[5+i], "--archive"]
            if args.transfer and i == 0:
                cmd.extend(["--bearer-token-file",api_key,"--miner-ipc",endpoint("node"),
                            "--miner-ipc-token-file",node_key])
            if i:
                cmd.extend(["--peer", ports[i-1]])
            proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            processes.append(proc)
            wait_for(ports[5+i], proc, lambda s: s["active_tip"]["height"] == height)
            print("Synced validator",i+1)
        states = [status(port) for port in ports[5:]]
        ids = {s["active_tip"]["id"] for s in states}
        require(len(ids) == 1 and all(s["peer_count"] > 0 for s in states), "peer or tip divergence")
        print("PASS | five loopback validators | height",height,"| tip", ids.pop())
        if args.transfer:
            receiver,plan,signed = [root / name for name in ("recipient.json","plan.json","signed.json")]
            run("wallet","new","--wallet-file",receiver,secret=secrets.token_hex(32)+"\n")
            address = json.loads(receiver.read_text())["address"]
            prepare = ["wallet","prepare-transfer","--wallet-file",wallet,"--to",address,
                       "--amount","1","--api",ports[5],"--out-plan",plan]
            run(*prepare,"--fee","0",fail=True)
            run(*prepare)
            require(json.loads(plan.read_text())["fee"]==1,"wrong default fee")
            run("wallet","sign","--wallet-file",wallet,"--plan",plan,"--out-signed",signed,secret=password)
            txid=json.loads(signed.read_text())["txid_hex"]
            def transaction(addr):
                with opener.open(f"http://{addr}/v1/tx/{txid}/status",timeout=4) as r:
                    return json.load(r)
            submit=["wallet","submit","--api",ports[5],"--signed",signed]
            run(*submit,fail=True)
            run(*submit,"--bearer-token-file",api_key)
            for i in range(5):
                wait_for(ports[5+i],processes[i],lambda s: transaction(ports[5+i])["in_mempool"])
            print("PASS | signed 1 uni fee | all five mempools")
            control=["--control-ipc",endpoint("miner"),"--control-ipc-token-file",miner_key]
            miner=subprocess.Popen([cli,"miner","run","--node-ipc",endpoint("node"),
                                    "--node-ipc-token-file",node_key,*control],
                                   stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            processes.append(miner)
            time.sleep(1)
            run("miner","start",*control,"--payout-address",info["address"],"--cpu-duty","50")
            wait_for(ports[5],miner,lambda s: transaction(ports[5])["status"]=="confirmed")
            run("miner","stop",*control)
            time.sleep(1)
            final=status(ports[5])["active_tip"]
            for i in range(5):
                wait_for(ports[5+i],processes[i],lambda s: s["active_tip"]["id"]==final["id"])
                require(transaction(ports[5+i])["status"]=="confirmed","missing confirmation")
            balance=run("wallet","balance","--wallet-file",receiver,"--api",ports[9])
            require("total=1.00000000" in balance, balance)
            print("PASS | confirmed on all five | height",final["height"],"| recipient 1 UPOW")
    finally:
        for proc in processes:
            if proc.poll() is None:
                proc.terminate()
            proc.wait(timeout=10)
    fingerprints = set()
    for d in dirs:
        snapshot = run("status", "--data-dir", d)
        fingerprints.add(next(row for row in snapshot.splitlines() if "fingerprint=" in row))
    require(len(fingerprints) == 1, "state divergence")
    print("PASS |", fingerprints.pop())
