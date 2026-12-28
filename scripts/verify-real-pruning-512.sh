#!/usr/bin/env bash
set -euo pipefail

OUT_JSON="${1:-target/reports/phase-8-8/pruning-real-525.json}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI="${2:-$REPO_ROOT/target/release/upow-cli}"
[[ -x "$CLI" ]] || { echo "ERROR: missing executable $CLI" >&2; exit 1; }

TMP="$(mktemp -d "${TMPDIR:-/tmp}/upow-prune525-XXXXXX")"
PIDS=()
cleanup() {
  for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

echo "prune-525-pass" > "$TMP/pass"
"$CLI" wallet new --network devnet --wallet-file "$TMP/w.json" --passphrase-file "$TMP/pass" >/dev/null
OWNER="$("$CLI" wallet address --wallet-file "$TMP/w.json" | awk -F= '/^owner=/{print $2}')"

mkdir -p "$TMP/blocks" "$TMP/s1" "$TMP/s2" "$TMP/s3"
"$CLI" init --data-dir "$TMP/gen" --profile low1g >/dev/null
"$CLI" mine-local --data-dir "$TMP/gen" --blocks 525 --miner-owner "$OWNER" --save-blocks-dir "$TMP/blocks" >/dev/null

python3 - "$TMP" <<'PY'
import glob, os, shutil, sys
tmp = sys.argv[1]
files = sorted(glob.glob(os.path.join(tmp, "blocks", "*.blk")))
assert len(files) >= 525, len(files)
for f in files[:513]: shutil.copy2(f, os.path.join(tmp, "s1", os.path.basename(f)))
for f in files[513:518]: shutil.copy2(f, os.path.join(tmp, "s2", os.path.basename(f)))
for f in files[518:525]: shutil.copy2(f, os.path.join(tmp, "s3", os.path.basename(f)))
PY

"$CLI" init --data-dir "$TMP/archive" --profile low1g >/dev/null
"$CLI" init --data-dir "$TMP/pruned" --profile low1g >/dev/null

for s in s1:1 s2:6 s3:13; do
  dir="${s%%:*}"; exp="${s##*:}"
  "$CLI" replay --data-dir "$TMP/archive" --blocks-dir "$TMP/$dir" >/dev/null
  "$CLI" replay --data-dir "$TMP/pruned" --blocks-dir "$TMP/$dir" >/dev/null
  "$CLI" prune --data-dir "$TMP/pruned" --keep 512 >/dev/null
  GOT="$("$CLI" status --data-dir "$TMP/pruned" | awk -F= '/^pruned_below_height=/{print $2}')"
  [[ "$GOT" == "$exp" ]] || { echo "ERROR: stage $dir expected pruned_below=$exp got=$GOT" >&2; exit 1; }
done

"$CLI" node run --data-dir "$TMP/archive" --listen 127.0.0.1:47101 --api 127.0.0.1:47201 --archive >"$TMP/a.log" 2>&1 &
PIDS+=($!)
"$CLI" node run --data-dir "$TMP/pruned" --listen 127.0.0.1:47102 --api 127.0.0.1:47202 --prune-horizon 512 >"$TMP/p.log" 2>&1 &
PIDS+=($!)
sleep 2

python3 - "$OUT_JSON" "$TMP" <<'PY'
import datetime, json, os, shutil, subprocess, sys, urllib.error, urllib.request
out_json, tmp = sys.argv[1:3]

def get_json(url):
    with urllib.request.urlopen(url, timeout=10) as r:
        return r.status, json.loads(r.read().decode())

def get_code(url):
    try:
        with urllib.request.urlopen(url, timeout=10) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code

_, h1 = get_json("http://127.0.0.1:47202/v1/headers/1")
_, h13 = get_json("http://127.0.0.1:47202/v1/headers/13")
_, h14 = get_json("http://127.0.0.1:47202/v1/headers/14")
_, st_a = get_json("http://127.0.0.1:47201/v1/storage/status")
_, st_p = get_json("http://127.0.0.1:47202/v1/storage/status")
_, tx_p = get_json(f"http://127.0.0.1:47202/v1/tx/{'0'*96}/status?since_height=1")

assert get_code(f"http://127.0.0.1:47202/v1/blocks/{h1['block_id']}/raw") == 410
assert get_code(f"http://127.0.0.1:47202/v1/blocks/{h13['block_id']}/raw") == 410
assert get_code(f"http://127.0.0.1:47202/v1/blocks/{h14['block_id']}/raw") == 200
assert get_code(f"http://127.0.0.1:47201/v1/blocks/{h1['block_id']}/raw") == 200
assert tx_p["status"] == "history_unavailable"
assert st_a["active_tip_id"] == st_p["active_tip_id"]
assert st_p["pruned_below_height"] == 13

os.makedirs(os.path.dirname(os.path.abspath(out_json)), exist_ok=True)
report = {
    "recorded_at_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
    "platform": "linux",
    "mode": "fixture_replay_plus_live_node_api",
    "block_count": 525,
    "prune_horizon": 512,
    "archive_storage": st_a,
    "pruned_storage": st_p,
    "os_volume_free_bytes": shutil.disk_usage(tmp).free,
    "status": "PASS",
}
json.dump(report, open(out_json, "w"), indent=2)
print(f"LINUX_PRUNING_525_PASS=true out={out_json}")
PY
