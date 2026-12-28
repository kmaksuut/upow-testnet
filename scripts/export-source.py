"""Create a review-only source snapshot. No network, Git history or private builds."""
from pathlib import Path
import os
import re
import subprocess
import sys
import zipfile

root = Path(__file__).resolve().parents[1]
paths = subprocess.check_output(["git", "ls-files", "-co", "--exclude-standard", "-z"], cwd=root)
out = Path(sys.argv[1]).resolve()
if out.is_relative_to(root) or out.exists():
    raise SystemExit("Choose a new archive outside the repository")
files = {}
for raw in paths.split(b"\0"):
    if not raw:
        continue
    name = raw.decode()
    if "target" in Path(name).parts:
        continue
    p = root / name
    if not p.is_file():
        continue
    if p.is_symlink() or not p.resolve().is_relative_to(root):
        raise ValueError(name)
    if name.startswith(("docs/", "artifacts/")):
        continue
    if p.suffix.lower() in {".exe",".db",".log",".apk",".pem",".pfx",".key",".token",".jks",".seed",".env",".zip"}:
        raise ValueError(name)
    if (p.name.startswith(".env") and p.name != ".env.example") or p.name.endswith((".wallet.json", ".keystore", ".p12", ".sqlite", ".sqlite-wal", ".sqlite-shm", ".apk.idsig", ".upowsnap")):
        raise ValueError("Local data in " + name)
    if set(p.parts) & {"node_modules", ".gradle", "wallet-data", "node-data", "jniLibs", "tokens"}:
        raise ValueError("Private or generated path " + name)
    if p.name in {"local.properties", "pilot-runtime.json"} or (p.name.startswith("pilot-profile") and p.suffix == ".json"):
        raise ValueError("Review runtime profile in " + name)
    data = p.read_bytes()
    if re.search(rb"(?i)([a-z]:[\\/]+users[\\/]+[^\\/]+[\\/]|[a-z0-9.-]+\.ts\.net|@gmail\.com|-----BEGIN [\w ]*PRIVATE KEY-----|tskey-auth-[a-z0-9]|ghp_[a-z0-9]{30}|github_pat_[a-z0-9_]{40,}|AKIA[A-Z0-9]{16}|xox[baprs]-[a-z0-9-]{20,}|AIza[a-z0-9_-]{35})", data):
        raise ValueError("Review private data in " + name)
    for key in ("USERNAME","COMPUTERNAME"):
        marker = os.getenv(key,"").lower().encode()
        if len(marker) >= 5 and marker in data.lower():
            raise ValueError("Review device identity in " + name)
    files[name] = data

with zipfile.ZipFile(out, "x", zipfile.ZIP_DEFLATED) as z:
    for name,data in sorted(files.items()):
        info = zipfile.ZipInfo("upow/" + name)
        info.create_system = 3
        info.external_attr = (0o100755 if name.endswith(".sh") else 0o100644) << 16
        z.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED)
print("Review snapshot files",len(files))
