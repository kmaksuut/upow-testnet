#!/usr/bin/env bash
set -euo pipefail

KEEP_ARTIFACTS=0
BLOCKS=105
for arg in "$@"; do
  case "$arg" in
    --keep-artifacts) KEEP_ARTIFACTS=1 ;;
    --blocks=*) BLOCKS="${arg#*=}" ;;
  esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLI="$REPO_ROOT/target/release/upow-cli"
if [[ ! -x "$CLI" ]]; then
  (cd "$REPO_ROOT" && cargo build --release --bin upow-cli --locked)
fi

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/upow-devnet-XXXXXX")"
PIDS=()
cleanup() {
  for pid in "${PIDS[@]:-}"; do
    kill "$pid" 2>/dev/null || true
  done
  wait 2>/dev/null || true
  if [[ "$KEEP_ARTIFACTS" -eq 0 ]]; then
    rm -rf "$TMP_ROOT"
  else
    echo "Kept artifacts at $TMP_ROOT"
  fi
}
trap cleanup EXIT

free_port() {
  python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'
}

mkdir -p "$TMP_ROOT/a" "$TMP_ROOT/b" "$TMP_ROOT/c" "$TMP_ROOT/wallets" "$TMP_ROOT/logs"
P2PA=$(free_port); APIA=$(free_port)
P2PB=$(free_port); APIB=$(free_port)
P2PC=$(free_port); APIC=$(free_port)
CLOCK_UNIX=$((1760000000 + BLOCKS * 120 + 3600))
TOKEN_FILE="$TMP_ROOT/api-token.txt"
PASS_FILE="$TMP_ROOT/wallet-pass.txt"
python3 -c 'import secrets; print(secrets.token_hex(24), end="")' > "$TOKEN_FILE"
python3 -c 'import secrets; print("devnet-" + secrets.token_hex(8), end="")' > "$PASS_FILE"

"$CLI" wallet new --network devnet --wallet-file "$TMP_ROOT/wallets/alice.json" --passphrase-file "$PASS_FILE"
"$CLI" wallet new --network devnet --wallet-file "$TMP_ROOT/wallets/bob.json" --passphrase-file "$PASS_FILE"
ALICE_OWNER=$("$CLI" wallet address --wallet-file "$TMP_ROOT/wallets/alice.json" | awk -F= '/^owner=/{print $2}')
BOB_ADDR=$("$CLI" wallet address --wallet-file "$TMP_ROOT/wallets/bob.json" | awk -F= '/^address=/{print $2}')

"$CLI" init --data-dir "$TMP_ROOT/a" --profile low1g --owner-index >/dev/null
"$CLI" mine-local --data-dir "$TMP_ROOT/a" --blocks "$BLOCKS" --miner-owner "$ALICE_OWNER" >/dev/null
"$CLI" init --data-dir "$TMP_ROOT/b" --profile low1g --owner-index >/dev/null
"$CLI" init --data-dir "$TMP_ROOT/c" --profile low1g >/dev/null

"$CLI" node run --data-dir "$TMP_ROOT/a" --listen "127.0.0.1:$P2PA" --api "127.0.0.1:$APIA" --archive --clock-unix "$CLOCK_UNIX" >"$TMP_ROOT/logs/a.log" 2>&1 &
PIDS+=($!)
sleep 0.6
"$CLI" node run --data-dir "$TMP_ROOT/b" --listen "127.0.0.1:$P2PB" --api "127.0.0.1:$APIB" --prune-horizon 512 --peer "127.0.0.1:$P2PA" --bearer-token-file "$TOKEN_FILE" --clock-unix "$CLOCK_UNIX" >"$TMP_ROOT/logs/b.log" 2>&1 &
PIDS+=($!)
"$CLI" node run --data-dir "$TMP_ROOT/c" --listen "127.0.0.1:$P2PC" --api "127.0.0.1:$APIC" --prune-horizon 512 --no-owner-index --peer "127.0.0.1:$P2PB" --clock-unix "$CLOCK_UNIX" >"$TMP_ROOT/logs/c.log" 2>&1 &
PIDS+=($!)

for _ in $(seq 1 400); do
  HB=$(curl -sf "http://127.0.0.1:$APIB/v1/status" | python3 -c 'import sys,json; print(json.load(sys.stdin)["active_tip"]["height"])' 2>/dev/null || echo 0)
  HC=$(curl -sf "http://127.0.0.1:$APIC/v1/status" | python3 -c 'import sys,json; print(json.load(sys.stdin)["active_tip"]["height"])' 2>/dev/null || echo 0)
  if [[ "$HB" -ge "$BLOCKS" && "$HC" -ge "$BLOCKS" ]]; then break; fi
  sleep 0.5
done

"$CLI" wallet prepare-transfer --wallet-file "$TMP_ROOT/wallets/alice.json" --api "127.0.0.1:$APIB" --to "$BOB_ADDR" --amount 6 --fee 0.005 --burn 0.0025 --out-plan "$TMP_ROOT/wallets/tx.plan.json"
"$CLI" wallet sign --wallet-file "$TMP_ROOT/wallets/alice.json" --plan "$TMP_ROOT/wallets/tx.plan.json" --out-signed "$TMP_ROOT/wallets/tx.signed.json" --passphrase-file "$PASS_FILE"
"$CLI" wallet submit --signed "$TMP_ROOT/wallets/tx.signed.json" --api "127.0.0.1:$APIB" --bearer-token-file "$TOKEN_FILE"
echo "LOCAL_DEVNET_PASS=true"
