#!/usr/bin/env bash
set -euo pipefail

OUT_DIR="${1:-/tmp/upow-linux-headless-rc}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$OUT_DIR"

echo "=== Building headless upow-cli (release, locked) ==="
(cd "$REPO_ROOT" && cargo build --release --locked --bin upow-cli)
BIN="$REPO_ROOT/target/release/upow-cli"
[[ -x "$BIN" ]] || { echo "ERROR: missing $BIN" >&2; exit 1; }

TRIPLE="$(rustc -vV | awk '/^host:/{print $2}')"
FILE_INFO="$(file "$BIN")"
LDD_INFO="$(ldd "$BIN" 2>&1 || true)"
GLIBC_MIN="$(objdump -T "$BIN" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1 || echo unknown)"

echo "TARGET_TRIPLE=$TRIPLE"
echo "FILE=$FILE_INFO"
echo "GLIBC_MAX_REQUIRED=$GLIBC_MIN"
echo "$LDD_INFO"

# Assert ZERO desktop/GUI/Node.js runtime dependencies
for forbidden in webkit gtk x11 wayland tauri node; do
  if echo "$LDD_INFO" | grep -iq "$forbidden"; then
    echo "ERROR: unexpected GUI/runtime dependency '$forbidden' in headless binary!" >&2
    exit 1
  fi
done

# Package standalone tarball FIRST, verify checksum, unpack into clean dir, and smoke-test the UNPACKED binary!
PKG_NAME="upow-cli-0.8.0-${TRIPLE}-headless"
PKG_DIR="$OUT_DIR/$PKG_NAME"
rm -rf "$PKG_DIR"
mkdir -p "$PKG_DIR"
cp "$BIN" "$PKG_DIR/upow-cli"
chmod +x "$PKG_DIR/upow-cli"
cat > "$PKG_DIR/BUILD-INFO.txt" <<EOF
package=$PKG_NAME
target_triple=$TRIPLE
glibc_max_required=$GLIBC_MIN
network_profile=UPOW-DEVNET-0.8-A
signing_status=unsigned_local_devnet_rc
file_info=$FILE_INFO
EOF
tar -C "$OUT_DIR" -czf "$OUT_DIR/${PKG_NAME}.tar.gz" "$PKG_NAME"
(cd "$OUT_DIR" && sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.tar.gz.sha256")
(cd "$OUT_DIR" && sha256sum -c "${PKG_NAME}.tar.gz.sha256")

TMP="$(mktemp -d "${TMPDIR:-/tmp}/upow-headless-smoke-XXXXXX")"
PIDS=()
cleanup() {
  for p in "${PIDS[@]:-}"; do
    kill "$p" 2>/dev/null || true
  done
  wait 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT

mkdir -p "$TMP/unpacked"
tar -C "$TMP/unpacked" -xzf "$OUT_DIR/${PKG_NAME}.tar.gz"
UBIN="$TMP/unpacked/${PKG_NAME}/upow-cli"
[[ -x "$UBIN" ]] || { echo "ERROR: unpacked binary missing" >&2; exit 1; }

echo "=== Headless smoke on UNPACKED tarball binary (no DISPLAY, no Node.js) ==="
unset DISPLAY WAYLAND_DISPLAY || true
"$UBIN" --help >/dev/null
echo "headless-pass-1234" > "$TMP/pass"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$TMP/api.tok"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$TMP/node.tok"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$TMP/ctrl.tok"

"$UBIN" wallet new --network devnet --wallet-file "$TMP/alice.json" --passphrase-file "$TMP/pass" >/dev/null
"$UBIN" wallet new --network devnet --wallet-file "$TMP/bob.json" --passphrase-file "$TMP/pass" >/dev/null
ALICE_OWNER="$("$UBIN" wallet address --wallet-file "$TMP/alice.json" | awk -F= '/^owner=/{print $2}')"
ALICE_ADDR="$("$UBIN" wallet address --wallet-file "$TMP/alice.json" | awk -F= '/^address=/{print $2}')"
BOB_ADDR="$("$UBIN" wallet address --wallet-file "$TMP/bob.json" | awk -F= '/^address=/{print $2}')"

"$UBIN" init --data-dir "$TMP/a" --profile low1g --owner-index >/dev/null
"$UBIN" init --data-dir "$TMP/b" --profile low1g --owner-index >/dev/null
"$UBIN" init --data-dir "$TMP/c-dup-sock" --profile low1g >/dev/null
"$UBIN" mine-local --data-dir "$TMP/a" --blocks 102 --miner-owner "$ALICE_OWNER" >/dev/null

# Unix socket lifecycle + active listener rejection test (SEPARATE EMPTY DATA DIR & SEPARATE PORT!)
NODE_SOCK="$TMP/node.sock"
CTRL_SOCK="$TMP/ctrl.sock"
"$UBIN" node run --data-dir "$TMP/a" --listen 127.0.0.1:44101 --api 127.0.0.1:44201 \
  --archive --bearer-token-file "$TMP/api.tok" \
  --miner-ipc "$NODE_SOCK" --miner-ipc-token-file "$TMP/node.tok" >"$TMP/a.log" 2>&1 &
PIDS+=($!)
"$UBIN" node run --data-dir "$TMP/b" --listen 127.0.0.1:44102 --api 127.0.0.1:44202 \
  --archive --peer 127.0.0.1:44101 >"$TMP/b.log" 2>&1 &
PIDS+=($!)
sleep 2

"$UBIN" node status --api 127.0.0.1:44201 >/dev/null
for _ in $(seq 1 60); do
  HB="$("$UBIN" node status --api 127.0.0.1:44202 | python3 -c 'import sys,json; print(json.load(sys.stdin)["active_tip"]["height"])' 2>/dev/null || echo 0)"
  [[ "${HB:-0}" -ge 102 ]] && break
  sleep 0.5
done
[[ "${HB:-0}" -ge 102 ]] || { echo "ERROR: node B failed to sync block 102" >&2; exit 1; }

# Duplicate Unix socket test: MUST use separate empty data dir ($TMP/c-dup-sock) and separate ports!
DUP_ERR="$("$UBIN" node run --data-dir "$TMP/c-dup-sock" --listen 127.0.0.1:44103 --api 127.0.0.1:44203 \
  --miner-ipc "$NODE_SOCK" --miner-ipc-token-file "$TMP/node.tok" 2>&1 || true)"
if echo "$DUP_ERR" | grep -qiE "lock|locked|already held"; then
  echo "ERROR: duplicate socket test failed on data-dir lock instead of Unix socket: $DUP_ERR" >&2
  exit 1
fi
echo "$DUP_ERR" | grep -qiE "socket|in use|bind|address already|active|exists|listener" || {
  echo "ERROR: duplicate listener on active Unix socket was NOT rejected for socket reason: $DUP_ERR" >&2
  exit 1
}
# Verify first listener is still healthy!
"$UBIN" node status --api 127.0.0.1:44201 >/dev/null

# Miner run/status/start/stop lifecycle over Unix socket + real signed transfer confirmed in block
"$UBIN" miner run --node-ipc "$NODE_SOCK" --node-ipc-token-file "$TMP/node.tok" \
  --control-ipc "$CTRL_SOCK" --control-ipc-token-file "$TMP/ctrl.tok" \
  --mode single-scratch --cpu-duty 100 >"$TMP/m.log" 2>&1 &
PIDS+=($!)
sleep 1
ST0="$("$UBIN" miner status --control-ipc "$CTRL_SOCK" --control-ipc-token-file "$TMP/ctrl.tok")"
echo "$ST0" | grep -q '"state":"idle"' || { echo "ERROR: miner did not start idle: $ST0" >&2; exit 1; }

"$UBIN" wallet prepare-transfer --api 127.0.0.1:44201 --from "$ALICE_ADDR" --to "$BOB_ADDR" \
  --amount 1.0 --fee 0.001 --burn 0 --out "$TMP/tx.plan.json" >/dev/null
"$UBIN" wallet sign --wallet-file "$TMP/alice.json" --passphrase-file "$TMP/pass" \
  --plan "$TMP/tx.plan.json" --out "$TMP/tx.signed.json" >/dev/null
TXID="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["txid_hex"])' "$TMP/tx.signed.json")"
"$UBIN" wallet submit --api 127.0.0.1:44201 --bearer-token-file "$TMP/api.tok" \
  --signed "$TMP/tx.signed.json" >/dev/null

"$UBIN" miner start --control-ipc "$CTRL_SOCK" --control-ipc-token-file "$TMP/ctrl.tok" \
  --payout-address "$ALICE_ADDR" --mode single-scratch --cpu-duty 100 >/dev/null
CONFIRMED=0
for _ in $(seq 1 40); do
  TXST="$(curl -sf "http://127.0.0.1:44201/v1/tx/${TXID}/status" | python3 -c 'import sys,json; print(json.load(sys.stdin)["status"])' 2>/dev/null || echo "")"
  if [[ "$TXST" == "confirmed" ]]; then CONFIRMED=1; break; fi
  sleep 0.5
done
"$UBIN" miner stop --control-ipc "$CTRL_SOCK" --control-ipc-token-file "$TMP/ctrl.tok" >/dev/null
[[ "$CONFIRMED" -eq 1 ]] || { echo "ERROR: signed transfer did not confirm in block" >&2; exit 1; }

# Online backup + restore: verify BOTH default quarantine and explicit --trust-local-sha3
"$UBIN" backup create --data-dir "$TMP/a" --out "$TMP/bak" >/dev/null
DB_SHA3="$(python3 -c 'import hashlib,json,sys; d=hashlib.sha3_384(open(sys.argv[1],"rb").read()).hexdigest(); m=json.load(open(sys.argv[2]))["db_sha3_384_hex"]; assert d==m; print(d)' "$TMP/bak/backup.db" "$TMP/bak/backup.manifest.json")"
"$UBIN" backup restore --data-dir "$TMP/restored-quar" --in "$TMP/bak" >/dev/null
"$UBIN" status --data-dir "$TMP/restored-quar" | grep -q '^validation_origin=quarantined$' || {
  echo "ERROR: default backup restore did not quarantine" >&2; exit 1;
}
"$UBIN" backup restore --data-dir "$TMP/restored-trust" --in "$TMP/bak" --trust-local-sha3 "$DB_SHA3" >/dev/null
"$UBIN" status --data-dir "$TMP/restored-trust" | grep -q '^validation_origin=locally_trusted_backup$' || {
  echo "ERROR: trusted backup restore missing locally_trusted_backup origin" >&2; exit 1;
}

TAR_BYTES="$(stat -c %s "$OUT_DIR/${PKG_NAME}.tar.gz")"
TAR_SHA="$(awk '{print $1}' "$OUT_DIR/${PKG_NAME}.tar.gz.sha256")"
python3 - "$OUT_DIR/linux-rc-info.json" "$PKG_NAME" "$TRIPLE" "$GLIBC_MIN" "$FILE_INFO" "$TAR_BYTES" "$TAR_SHA" <<'PY'
import json, sys
out, pkg, triple, glibc, finfo, tbytes, tsha = sys.argv[1:8]
json.dump({
    "package_name": pkg,
    "target_triple": triple,
    "glibc_max_required": glibc,
    "file_info": finfo,
    "tarball": f"{pkg}.tar.gz",
    "tarball_bytes": int(tbytes),
    "tarball_sha256": tsha,
    "unix_dup_socket_test": "PASS (separate empty data dir)",
    "signed_transfer_confirmed": True,
    "backup_quarantine_and_trust_verified": True,
}, open(out, "w"), indent=2)
PY

echo "LINUX_HEADLESS_RC_PASS=${OUT_DIR}/${PKG_NAME}.tar.gz"
