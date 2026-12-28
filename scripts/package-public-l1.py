"""Build a local review archive. Never publish, sign or open a public listener."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import zipfile

root = Path(__file__).resolve().parents[1]
os.chdir(root)
target = root / "target" / "testnet-1-rc"
host = next(x.split(": ")[1] for x in subprocess.check_output(
    ["rustc", "-vV"], text=True).splitlines() if x.startswith("host: "))
env = os.environ.copy()
remaps = [(Path.home(), "/builder"), (root, "/src/upow"), (target, "/build")]
flags = [f"--remap-path-prefix={path}={dest}" for path,dest in remaps]
env["CARGO_ENCODED_RUSTFLAGS"] = chr(31).join(flags)
subprocess.run(["cargo","build","--locked","--release","-p","upow-cli","--features",
                "public-testnet","--target-dir",target],env=env,check=True)
exe = target / "release" / ("upow-cli.exe" if os.name == "nt" else "upow-cli")
identity = subprocess.check_output([exe,"network"],text=True).strip()
manifest = dict(field.split("=",1) for field in identity.split())
if (manifest["network"] != "UPOW-TESTNET-1" or manifest["hrp"] != "utn" or
        manifest["minimum_fee_per_4096"] != "1"):
    raise RuntimeError("wrong network or policy")
subprocess.run([sys.executable,"scripts/test-public-l1.py",exe],check=True)
files = {exe.name:exe.read_bytes(),
         "OPERATOR.md":Path("OPERATOR.md").read_bytes(),
         "DEPLOYMENT.md":Path("DEPLOYMENT.md").read_bytes(),
         "whitepaper.pdf":Path("apps/explorer/whitepaper.pdf").read_bytes(),
         "network.json":json.dumps(manifest,indent=2,sort_keys=True).encode()}
for filename, data in files.items():
    for path,_ in remaps:
        for name in (str(path),path.as_posix()):
            for encoding in ("utf-8","utf-16le"):
                if name.encode(encoding).lower() in data.lower():
                    raise RuntimeError(f"local path retained in {filename}")
files["SHA256SUMS"] = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n"
                              for name,data in files.items()).encode()
archive = target / f"upow-testnet-1-{host}.zip"
with zipfile.ZipFile(archive,"w",compression=zipfile.ZIP_DEFLATED) as z:
    for name,data in files.items():
        z.writestr(name,data)
with zipfile.ZipFile(archive) as z:
    if z.testzip() is not None:
        raise RuntimeError("archive verification failed")
print(archive.name,hashlib.sha256(archive.read_bytes()).hexdigest())
