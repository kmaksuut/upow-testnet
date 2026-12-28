#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI="$REPO_ROOT/target/release/upow-cli"
DESKTOP="$REPO_ROOT/apps/desktop/src-tauri/target/release/upow-desktop"
TRIPLE="$(rustc -vV | awk '/^host:/{print $2}')"
SIDECAR="$REPO_ROOT/apps/desktop/src-tauri/target/release/upow-cli-${TRIPLE}"

[[ -x "$CLI" ]] || { echo "Missing $CLI" >&2; exit 1; }
[[ -x "$DESKTOP" ]] || { echo "Missing $DESKTOP" >&2; exit 1; }
[[ -x "$SIDECAR" ]] || cp "$CLI" "$SIDECAR"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/upow-desk-smoke-XXXXXX")"
mkdir -p "$TMP/fixture" "$TMP/desktop-data"
PIDS=()
cleanup() {
  for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done
  if [[ -f "$TMP/desktop-data/runtime.json" ]]; then
    NP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("node_pid",""))' "$TMP/desktop-data/runtime.json" 2>/dev/null || true)"
    MP="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("miner_pid","") or "")' "$TMP/desktop-data/runtime.json" 2>/dev/null || true)"
    [[ -n "$MP" ]] && kill "$MP" 2>/dev/null || true
    [[ -n "$NP" ]] && kill "$NP" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

echo "fix-pass" > "$TMP/pass"
"$CLI" wallet new --network devnet --wallet-file "$TMP/fix.json" --passphrase-file "$TMP/pass" >/dev/null
OWNER="$("$CLI" wallet address --wallet-file "$TMP/fix.json" | awk -F= '/^owner=/{print $2}')"
"$CLI" init --data-dir "$TMP/fixture" --profile low1g --owner-index >/dev/null
"$CLI" mine-local --data-dir "$TMP/fixture" --blocks 5 --miner-owner "$OWNER" >/dev/null
"$CLI" node run --data-dir "$TMP/fixture" --listen 127.0.0.1:46101 --api 127.0.0.1:46201 --archive >"$TMP/fix.log" 2>&1 &
PIDS+=($!)
sleep 1

# Launch 1: auto-start detached node + idle miner + wallet check
UPOW_DESKTOP_DATA_DIR="$TMP/desktop-data" UPOW_DEVNET_PEERS="127.0.0.1:46101" \
  xvfb-run -a "$DESKTOP" >"$TMP/ui1.log" 2>&1 &
UI1_PID=$!
PIDS+=($UI1_PID)

for _ in $(seq 1 50); do
  if [[ -f "$TMP/desktop-data/runtime.json" ]]; then
    API="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["api_addr"])' "$TMP/desktop-data/runtime.json")"
    H="$(curl -sf "http://$API/v1/status" | python3 -c 'import sys,json; print(json.load(sys.stdin)["active_tip"]["height"])' 2>/dev/null || echo 0)"
    if [[ "$H" -ge 5 ]]; then break; fi
  fi
  sleep 0.5
done
[[ "${H:-0}" -ge 5 ]] || { echo "ERROR: desktop node did not sync height 5" >&2; exit 1; }

NODE_PID_1="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["node_pid"])' "$TMP/desktop-data/runtime.json")"
MINER_PID_1="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("miner_pid","") or "")' "$TMP/desktop-data/runtime.json")"
WALLET_FILE="$TMP/desktop-data/wallets/default.wallet.json"
WALLET_ADDR_1=""
if [[ -f "$WALLET_FILE" ]]; then
  WALLET_ADDR_1="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("address",""))' "$WALLET_FILE")"
  echo "KEYRING_WALLET_AUTO_CREATED=$WALLET_ADDR_1"
else
  echo "KEYRING_UNAVAILABLE_PASSPHRASE_FALLBACK_EXPECTED=true"
fi

# Close UI 1 and assert detached node & miner survive
kill "$UI1_PID" 2>/dev/null || true
sleep 1
kill -0 "$NODE_PID_1" || { echo "ERROR: node died after UI close" >&2; exit 1; }
if [[ -n "$MINER_PID_1" ]]; then
  kill -0 "$MINER_PID_1" || { echo "ERROR: miner died after UI close" >&2; exit 1; }
fi

# Launch 2: verify re-attach keeps exact same node PID, miner PID, and wallet address
UPOW_DESKTOP_DATA_DIR="$TMP/desktop-data" UPOW_DEVNET_PEERS="127.0.0.1:46101" \
  xvfb-run -a "$DESKTOP" >"$TMP/ui2.log" 2>&1 &
UI2_PID=$!
PIDS+=($UI2_PID)
sleep 3
NODE_PID_2="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["node_pid"])' "$TMP/desktop-data/runtime.json")"
MINER_PID_2="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("miner_pid","") or "")' "$TMP/desktop-data/runtime.json")"
[[ "$NODE_PID_1" == "$NODE_PID_2" ]] || { echo "ERROR: reattach changed node PID ($NODE_PID_1 != $NODE_PID_2)" >&2; exit 1; }
[[ "$MINER_PID_1" == "$MINER_PID_2" ]] || { echo "ERROR: reattach changed miner PID ($MINER_PID_1 != $MINER_PID_2)" >&2; exit 1; }
if [[ -n "$WALLET_ADDR_1" ]]; then
  WALLET_ADDR_2="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("address",""))' "$WALLET_FILE")"
  [[ "$WALLET_ADDR_1" == "$WALLET_ADDR_2" ]] || { echo "ERROR: wallet address changed across relaunch!" >&2; exit 1; }
fi
kill "$UI2_PID" 2>/dev/null || true

echo "LINUX_DESKTOP_SMOKE_PASS=true node_pid=$NODE_PID_1 miner_pid=${MINER_PID_1:-none} synced_height=$H wallet=${WALLET_ADDR_1:-fallback}"
