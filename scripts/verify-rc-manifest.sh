#!/usr/bin/env bash
set -euo pipefail

MANIFEST="${1:-}"
shift || true
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG_DIR=""
RUN_NEG=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --run-negative-tests) RUN_NEG=1; shift ;;
    --packages-dir) PKG_DIR="$2"; shift 2 ;;
    *) REPO_ROOT="$1"; shift ;;
  esac
done
if [[ -z "$MANIFEST" ]]; then
  echo "Usage: $0 <rc-manifest.json> [repo-root] [--packages-dir <dir>] [--run-negative-tests]" >&2
  exit 1
fi
MF_DIR="$(cd "$(dirname "$MANIFEST")" && pwd)"
PKG_DIR="${PKG_DIR:-$MF_DIR}"

python3 - "$MANIFEST" "$MF_DIR" "$REPO_ROOT" "$PKG_DIR" "$RUN_NEG" <<'PY'
import hashlib, json, os, shutil, subprocess, sys, tempfile
mf_path, mf_dir, repo, pkg_dir, run_neg = sys.argv[1:6]
run_neg = (run_neg == "1")

def check(base, entry, label):
    fp = os.path.join(base, entry["path"])
    assert os.path.isfile(fp), f"missing {label}: {fp}"
    data = open(fp, "rb").read()
    assert len(data) == entry["bytes"], f"size mismatch {label}: {entry['path']}"
    h_py = hashlib.sha256(data).hexdigest()
    h_sh = subprocess.check_output(["sha256sum", fp], text=True).split()[0]
    assert h_py == h_sh == entry["sha256"], f"digest mismatch {label}: {entry['path']}"

def verify_all(m_file, m_dir, r_dir, p_dir, expected_commit=None):
    m = json.load(open(m_file))
    assert m["schema_version"] == "upow-rc-manifest-v2", f"bad schema {m['schema_version']}"
    assert m["network_profile"] == "UPOW-DEVNET-0.8-A", "bad network profile"
    assert isinstance(m.get("chain_id_hex"), str) and m["chain_id_hex"].strip(), "missing chain_id_hex"
    assert isinstance(m.get("genesis_id_hex"), str) and m["genesis_id_hex"].strip(), "missing genesis_id_hex"
    if expected_commit and m["source"]["git_commit"] != expected_commit:
        raise AssertionError("git_commit mismatch")
    for a in m["artifacts"]: check(r_dir, a, "artifact")
    for p in m.get("packages", []): check(p_dir, p, "package")
    for l in m["lockfiles"]: check(r_dir, l, "lockfile")
    for v in m["vectors"]: check(r_dir, v, "vector")
    check(r_dir, m["consensus_contract"], "consensus_contract")
    for s in m["sbom"]: check(m_dir, s, "sbom")
    return m

m = verify_all(mf_path, mf_dir, repo, pkg_dir)
print(f"RC_MANIFEST_VERIFY_PASS commit={m['source']['git_short_commit']} clean={m['source']['clean_checkout_verified']} packages={len(m.get('packages', []))} dual_hash_confirmed=true")

if run_neg:
    with tempfile.TemporaryDirectory(prefix="upow-rc-neg-") as tmp:
        r_tmp = os.path.join(tmp, "repo")
        m_tmp = os.path.join(tmp, "mf")
        os.makedirs(r_tmp); os.makedirs(m_tmp)
        tmp_mf = os.path.join(m_tmp, "rc-manifest.json")
        shutil.copy2(mf_path, tmp_mf)
        for s in m["sbom"]: shutil.copy2(os.path.join(mf_dir, s["path"]), os.path.join(m_tmp, s["path"]))
        for p in m.get("packages", []): shutil.copy2(os.path.join(pkg_dir, p["path"]), os.path.join(m_tmp, p["path"]))
        for item in m["artifacts"] + m["lockfiles"] + m["vectors"] + [m["consensus_contract"]]:
            dst = os.path.join(r_tmp, item["path"])
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            shutil.copy2(os.path.join(repo, item["path"]), dst)
        for bad_name, fn in [
            ("wrong_commit", lambda: verify_all(tmp_mf, m_tmp, r_tmp, m_tmp, "0"*40)),
            ("tampered_artifact", lambda: (open(os.path.join(r_tmp, m["artifacts"][0]["path"]), "r+b").write(b"\xff"), verify_all(tmp_mf, m_tmp, r_tmp, m_tmp))),
            ("missing_artifact", lambda: (os.remove(os.path.join(r_tmp, m["artifacts"][0]["path"])), verify_all(tmp_mf, m_tmp, r_tmp, m_tmp))),
        ]:
            try:
                fn()
                raise RuntimeError(f"NEGATIVE_TEST_FAIL: {bad_name} was not rejected")
            except AssertionError:
                pass
        print("RC_MANIFEST_NEGATIVE_TESTS_PASS wrong_commit=rejected tampered_artifact=rejected missing_artifact=rejected")
PY
