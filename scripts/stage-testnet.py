"""Stage a separate client source tree from tracked sources. Never rewrite a pilot checkout."""
import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import re
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
CHAIN = "7a49eb71fab842291c5837d8f100022afeaf95c2b26644cfa00dd6d36f6f8076"
GENESIS = "d48d1a5e73d671009dd206c7237cc355582e2ef2b159530dce37073689d82e01a8808540b3a8f9af0400cb01872ca2d6"


def stage(out, host, peers):
    if not re.fullmatch(r"(?:[a-z0-9][a-z0-9-]{0,61}[a-z0-9]\.)+[a-z]{2,24}", host):
        raise ValueError("Expected a lowercase gateway hostname without a scheme")
    if out.is_relative_to(ROOT):
        raise ValueError("Use a fresh directory outside the source checkout")
    out.mkdir(parents=True, exist_ok=False)
    revision = subprocess.check_output(["git","rev-parse","HEAD"],cwd=ROOT,text=True).strip()
    if peers:
        profile = dict(schema_version="upow-pilot-profile-v1", pilot_name="Testnet 1",
                       profile_version=1, network_profile="UPOW-TESTNET-1",
                       expected_chain_id_hex=CHAIN, expected_genesis_id_hex=GENESIS,
                       archive_peers=[f"{ipaddress.IPv4Address(ip)}:14101" for ip in peers],
                       gateway_https_url="https://"+host, vpn_mode="https", owner_label=host)
        profile["profile_sha3_384"] = hashlib.sha3_384(json.dumps(profile,sort_keys=True,separators=(",",":")).encode()).hexdigest()
        (out/"testnet-profile.json").write_text(json.dumps(profile),encoding="utf8")
    for raw in subprocess.check_output(["git","ls-files","-z"],cwd=ROOT).split(b"\0"):
        if not raw:
            continue
        name = raw.decode()
        src = ROOT/name
        dest = out/name
        if src.is_symlink() or not src.resolve().is_relative_to(ROOT):
            raise ValueError(name)
        dest.parent.mkdir(parents=True,exist_ok=True)
        if not name.startswith("apps/") and name not in ("scripts/pilot-gateway.py","scripts/web-miner.py","scripts/test-web-wallet.mjs","scripts/build-android-apk.ps1"):
            shutil.copyfile(src,dest)
            continue
        if src.suffix not in (".ps1",".mjs",".rs",".html",".kt",".kts",".json",".js",".ts",".svelte",".py",".toml"):
            shutil.copyfile(src,dest)
            continue
        t = src.read_text(encoding="utf8")
        if name.endswith("build-android-apk.ps1"):
            t=t.replace('(git -C $RepoRoot rev-parse HEAD).Trim()', '"'+revision+'"')
            t=t.replace('[bool](git -C $RepoRoot status --porcelain)', '$true')
        if name.endswith("test-web-wallet.mjs"):
            t=t.replace('udv','utn').replace('devnet','testnet')
        if name.endswith("wallet_manager.rs"):
            t=t.replace("Mempool fee floor is zero.", "Minimum fee is 1 uni per started 4096 bytes.").replace("suggested devnet fee","suggested testnet fee").replace("local devnet wallet","local testnet wallet")
        if name.endswith("App.svelte"):
            t=t.replace("127.0.0.1:4201","127.0.0.1:14201")
        if src.name == "Cargo.toml":
            t = re.sub(r"(?m)^upow-primitives = \{ ", 'upow-primitives = { features = ["public-testnet"], ', t)
            if name == "apps/web-wallet/Cargo.toml":
                t = t.replace("[dependencies]",'[dependencies]\nupow-primitives = { path = "../../crates/upow-primitives", features = ["public-testnet"] }')
        if name == "apps/android/app/build.gradle.kts":
            t = t.replace('applicationId = "local.upow.devnet"','applicationId = "local.upow.testnet1"')
        if name.endswith("MainActivity.kt"):
            i = t.index('if (h.endsWith(".ts.net")')
            j = t.index('        }.getOrDefault(false)', i)
            t = t[:i]+f'h == "{host}" && u.port in listOf(-1,443) && u.path in listOf("", "/")\n'+t[j:]
            t = t.replace("https://gateway.example.org","https://"+host).replace("Tailscale HTTPS","testnet HTTPS").replace("100.64.0.0/10 or *.ts.net",host)
        if name.endswith("launcher.rs"):
            t = t.replace('join("upow-devnet")','join("upow-testnet-1")').replace('/share/upow-devnet','/share/upow-testnet-1').replace("UPOW_DEVNET_PEERS","UPOW_TESTNET_PEERS").replace('4201','14201')
        if name.endswith("adapter.rs"):
            t=t.replace('plan.network != "devnet"', 'plan.network != "testnet"').replace('plan network is not devnet','plan network is not testnet')
        if name.endswith("server.py"):
            t=t.replace("        yield db", f"""        first = db.execute("SELECT block_id FROM active_chain WHERE height=0").fetchone()
        if not first or first[0].hex() != "{GENESIS}":
            raise ValueError("Expected UPOW-TESTNET-1 archive")
        yield db""")
            t=t.replace('42881' ,'14201').replace('root / "upow-pilot-881/chain/chain.db"', 'root / "upow-testnet-1/chain.db"')
            t=t.replace("3, 3, 3, 0, 21, 4, 22", "3, 3, 3, 0, 21, 20, 14")
            t=re.sub(r'(?m)^ +".*?": str\((?:NOMINAL_MAX_SUPPLY|EXACT_MAX_MINTED[^)]*)\),\n','',t)
        if name.endswith("explorer/app.js"):
            t=re.sub(r'(?m)^ +metric\("(?:Nominal limit|Scheduled issuance limit|Remaining issuance)".*\n','',t)
        if name.endswith('home.html'):
            i=t.index('<details><summary>Compare issuance')
            t=t[:i]+'<details><summary>Testnet issuance</summary>'+t[t.index('<p>The separate',i):]
        if name.endswith('orbit.js'):
            t=t[:t.index('function showEra')] + t[t.index('for (const id of ["personal"'):]
            t=t.replace('byId("era").addEventListener("input", showEra);','').replace('showEra();','')
        if name.endswith("worker.js"):
            t=re.sub('const chain = ".*?";',f'const chain = "{CHAIN}";',t)
            t=re.sub('const genesis = ".*?";',f'const genesis = "{GENESIS}";',t)
        if name.endswith("pilot-gateway.py"):
            # Regenerate the fixture checksum for the active HRP.
            import runpy
            if 'payout = "udv1' in t:
                old = re.search('payout = "(udv1[a-z0-9]+)"', t).group(1)
                reader = runpy.run_path(str(ROOT/"apps/explorer/server.py"))
                writer = runpy.run_path(str(out/"apps/explorer/server.py"))
                t = t.replace(old, writer["owner_address"](reader["decode_owner"](old)))
            t=t.replace("127.0.0.1:4201","127.0.0.1:14201")
            t=t.replace("    srv = HTTPServer((host, int(port_s)),",f"""    if host != "127.0.0.1":
        raise SystemExit("Use a loopback gateway behind the TLS router")
    with urllib.request.urlopen(args.node_api.rstrip("/") + "/v1/status", timeout=4) as response:
        st = json.load(response)
    if st.get("chain_id") != "{CHAIN}" or st.get("genesis_id") != "{GENESIS}":
        raise SystemExit("Wrong gateway network")
    srv = HTTPServer((host, int(port_s)),""")
        if name.endswith("web-miner.py"):
            t=t.replace("Tailscale-User-Login","X-Upow-User").replace("HTTPS tailnet origin","HTTPS testnet origin")
            t=t.replace('not url.hostname.endswith(".ts.net")',f'url.hostname != "{host}"')
        t=t.replace("UPOW-DEVNET-0.8-A","UPOW-TESTNET-1").replace("AddressNetwork::Devnet","AddressNetwork::active()")
        t=t.replace("udv1","utn1").replace('"udv"','"utn"').replace("local.upow.devnet.desktop","local.upow.testnet1.desktop")
        t=t.replace("private network","test network").replace("PRIVATE DEVNET","PUBLIC TESTNET").replace("Private devnet","Public testnet").replace("private devnet","public testnet")
        t=t.replace('initial devnet reward is <strong>10 UPOW','initial testnet reward is <strong>1,000 UPOW')
        if src.suffix in (".html",".svelte",".js",".kt"):
            t=re.sub(r'(?<![.\w-])devnet\b','testnet',t,flags=re.I)
        dest.write_text(t,encoding="utf8",newline="\n")
    subprocess.run(["cargo","metadata","--offline","--format-version","1","--manifest-path",out/"apps/web-wallet/Cargo.toml"],stdout=subprocess.DEVNULL,check=True)


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out",type=Path)
    parser.add_argument("--host",required=True)
    parser.add_argument("--peer",action="append",default=[],help="Public archive IPv4, repeat for redundancy")
    args=parser.parse_args()
    stage(args.out.resolve(),args.host,args.peer)
