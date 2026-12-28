#!/usr/bin/env bash
set -euo pipefail

OUT_DIR="${1:-}"
TARBALL_PATH="${2:-}"
ALLOW_DIRTY=0
if [[ "${3:-}" == "--allow-dirty-dev-only" ]]; then
  ALLOW_DIRTY=1
fi
if [[ -z "$OUT_DIR" ]]; then
  echo "Usage: $0 <external-out-dir> [tarball-path] [--allow-dirty-dev-only]" >&2
  exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_ABS="$(mkdir -p "$OUT_DIR" && cd "$OUT_DIR" && pwd)"

if [[ "$OUT_ABS" == "$REPO_ROOT"* ]]; then
  echo "ERROR: Refusing to write RC manifest inside source tree ($OUT_ABS)" >&2
  exit 1
fi

COMMIT_BEFORE="$(git -C "$REPO_ROOT" rev-parse HEAD)"
SHORT_COMMIT="$(git -C "$REPO_ROOT" rev-parse --short HEAD)"
STATUS_BEFORE="$(git -C "$REPO_ROOT" status --porcelain)"
DIRTY_BEFORE="false"
[[ -n "$STATUS_BEFORE" ]] && DIRTY_BEFORE="true"

if [[ "$DIRTY_BEFORE" == "true" && "$ALLOW_DIRTY" -eq 0 ]]; then
  echo "ERROR: Source tree is dirty before build." >&2
  exit 1
fi

(cd "$REPO_ROOT" && cargo build --release --locked --bin upow-cli)

COMMIT_AFTER="$(git -C "$REPO_ROOT" rev-parse HEAD)"
STATUS_AFTER="$(git -C "$REPO_ROOT" status --porcelain)"
DIRTY_AFTER="false"
[[ -n "$STATUS_AFTER" ]] && DIRTY_AFTER="true"

if [[ "$COMMIT_BEFORE" != "$COMMIT_AFTER" || ( "$DIRTY_AFTER" == "true" && "$ALLOW_DIRTY" -eq 0 ) ]]; then
  echo "ERROR: Source tree mutated during build." >&2
  exit 1
fi

cargo metadata --manifest-path "$REPO_ROOT/Cargo.toml" --locked --format-version 1 > "$OUT_ABS/sbom-root-raw.json"
python3 - "$REPO_ROOT" "$OUT_ABS" "$COMMIT_AFTER" "$SHORT_COMMIT" "$DIRTY_BEFORE" "$DIRTY_AFTER" "$TARBALL_PATH" <<'PY'
import datetime, hashlib, json, os, subprocess, sys
repo, out_dir, commit, short_c, d_bef, d_aft, tarball = sys.argv[1:8]

def digest_entry(base, rel):
    fp = os.path.join(base, rel)
    data = open(fp, "rb").read()
    return {"path": rel, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}

raw_meta = json.load(open(os.path.join(out_dir, "sbom-root-raw.json")))
sbom_root = {
    "schema": "upow-cargo-sbom-v1",
    "lockfile": "Cargo.lock",
    "package_count": len(raw_meta["packages"]),
    "packages": sorted(
        [{"name": p["name"], "version": p["version"], "source": p.get("source"), "license": p.get("license")}
         for p in raw_meta["packages"]],
        key=lambda x: (x["name"], x["version"])
    ),
}
sbom_root_path = os.path.join(out_dir, "sbom-root.json")
json.dump(sbom_root, open(sbom_root_path, "w"), indent=2)
os.remove(os.path.join(out_dir, "sbom-root-raw.json"))

def ver(cmd):
    return subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()

host_line = [l for l in ver(["rustc", "-vV"]).splitlines() if l.startswith("host:")][0]
triple = host_line.split(":", 1)[1].strip()
genesis = json.load(open(os.path.join(repo, "vectors/appendix_b_genesis_vector.json")))
chain_id_hex = genesis.get("chain_id")
genesis_id_hex = genesis.get("id")
assert isinstance(chain_id_hex, str) and chain_id_hex.strip(), "missing chain_id in genesis vector"
assert isinstance(genesis_id_hex, str) and genesis_id_hex.strip(), "missing id in genesis vector"
clean = (d_bef == "false" and d_aft == "false")

artifacts = [digest_entry(repo, "target/release/upow-cli")]
packages = []
if tarball:
    assert os.path.isfile(tarball), f"missing tarball {tarball}"
    tdata = open(tarball, "rb").read()
    packages.append({
        "path": os.path.basename(tarball),
        "bytes": len(tdata),
        "sha256": hashlib.sha256(tdata).hexdigest(),
    })

manifest = {
    "schema_version": "upow-rc-manifest-v2",
    "signing_status": "unsigned_local_devnet_rc",
    "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "target_triple": triple,
    "network_profile": "UPOW-DEVNET-0.8-A",
    "chain_id_hex": chain_id_hex,
    "genesis_id_hex": genesis_id_hex,
    "source": {
        "git_commit": commit,
        "git_short_commit": short_c,
        "git_dirty_before_build": d_bef == "true",
        "git_dirty_after_build": d_aft == "true",
        "clean_checkout_verified": clean,
    },
    "tools": {
        "rustc": ver(["rustc", "--version"]),
        "cargo": ver(["cargo", "--version"]),
    },
    "build_commands": ["cargo build --release --locked --bin upow-cli"],
    "artifacts": artifacts,
    "packages": packages,
    "lockfiles": [digest_entry(repo, "Cargo.lock")],
    "vectors": [digest_entry(repo, "vectors/" + f) for f in sorted(os.listdir(os.path.join(repo, "vectors"))) if f.endswith(".json")],
    "consensus_contract": digest_entry(repo, "crates/upow-consensus/src/lib.rs"),
    "sbom": [digest_entry(out_dir, "sbom-root.json")],
}
json.dump(manifest, open(os.path.join(out_dir, "rc-manifest.json"), "w"), indent=2)
print(f"RC_MANIFEST_V2_WROTE={out_dir}/rc-manifest.json commit={short_c} clean={clean} triple={triple} packages={len(packages)}")
PY
