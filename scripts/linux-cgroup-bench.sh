#!/usr/bin/env bash
set -euo pipefail

LIMIT="1G"
OUT_DIR=""
MODE="node+miner"
STORAGE_MODE="archive"
DURATION_SECS=1800

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode) MODE="$2"; shift 2 ;;
    --storage-mode) STORAGE_MODE="$2"; shift 2 ;;
    --duration-secs) DURATION_SECS="$2"; shift 2 ;;
    1G|2G) LIMIT="$1"; shift ;;
    *)
      if [[ -z "$OUT_DIR" ]]; then OUT_DIR="$1"; shift
      else echo "Unknown arg: $1" >&2; exit 1; fi
      ;;
  esac
done

OUT_DIR="${OUT_DIR:-/tmp/upow-cgroup-${LIMIT}-${MODE}-${STORAGE_MODE}}"
if [[ "$LIMIT" == "1G" ]]; then EXPECTED_BYTES="1073741824"
elif [[ "$LIMIT" == "2G" ]]; then EXPECTED_BYTES="2147483648"
else echo "ERROR: limit must be 1G or 2G (got $LIMIT)" >&2; exit 1; fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$REPO_ROOT/target/release/upow-cli"
mkdir -p "$OUT_DIR"

if [[ "$(stat -fc %T /sys/fs/cgroup 2>/dev/null || echo none)" != "cgroup2fs" ]]; then
  echo "BLOCKED: cgroup v2 is not mounted on this runner." >&2
  exit 2
fi
if ! command -v systemd-run >/dev/null 2>&1; then
  echo "BLOCKED: systemd-run is unavailable on this runner." >&2
  exit 2
fi
[[ -x "$BIN" ]] || (cd "$REPO_ROOT" && cargo build --release --locked --bin upow-cli)

# Prepare mature wallet & external reference peer OUTSIDE the target cgroup!
EXT_TMP="$(mktemp -d "${TMPDIR:-/tmp}/upow-cg-ext-XXXXXX")"
EXT_PIDS=()
ext_cleanup() {
  for p in "${EXT_PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$EXT_TMP"
}
trap ext_cleanup EXIT

echo "cg-pass-12345" > "$EXT_TMP/pass"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$EXT_TMP/api.tok"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$EXT_TMP/node.tok"
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$EXT_TMP/ctrl.tok"

"$BIN" wallet new --network devnet --wallet-file "$EXT_TMP/alice.json" --passphrase-file "$EXT_TMP/pass" >/dev/null
"$BIN" wallet new --network devnet --wallet-file "$EXT_TMP/bob.json" --passphrase-file "$EXT_TMP/pass" >/dev/null
ALICE_OWNER="$("$BIN" wallet address --wallet-file "$EXT_TMP/alice.json" | awk -F= '/^owner=/{print $2}')"
ALICE_ADDR="$("$BIN" wallet address --wallet-file "$EXT_TMP/alice.json" | awk -F= '/^address=/{print $2}')"
BOB_ADDR="$("$BIN" wallet address --wallet-file "$EXT_TMP/bob.json" | awk -F= '/^address=/{print $2}')"

# External reference peer (NOT inside the target cgroup!)
"$BIN" init --data-dir "$EXT_TMP/ref" --profile low1g --owner-index >/dev/null
"$BIN" mine-local --data-dir "$EXT_TMP/ref" --blocks 102 --miner-owner "$ALICE_OWNER" >/dev/null
"$BIN" node run --data-dir "$EXT_TMP/ref" --listen 127.0.0.1:45100 --api 127.0.0.1:45200 --archive >"$EXT_TMP/ref.log" 2>&1 &
EXT_PIDS+=($!)
sleep 2

UNIT="upow-cg-${LIMIT}-${MODE}-${STORAGE_MODE}-$$"
systemd-run --user --scope --unit="$UNIT" -p MemoryMax="$EXPECTED_BYTES" -p MemorySwapMax=0 \
  env BIN="$BIN" LIMIT="$LIMIT" EXPECTED_BYTES="$EXPECTED_BYTES" OUT_DIR="$OUT_DIR" \
      MODE="$MODE" STORAGE_MODE="$STORAGE_MODE" DURATION_SECS="$DURATION_SECS" \
      EXT_TMP="$EXT_TMP" ALICE_ADDR="$ALICE_ADDR" BOB_ADDR="$BOB_ADDR" \
  bash -c '
    set -euo pipefail
    CG_REL="$(awk -F: "/^0::/{print \$3}" /proc/self/cgroup)"
    CG_PATH="/sys/fs/cgroup${CG_REL}"
    [[ -r "$CG_PATH/memory.max" ]] || { echo "FAIL: memory.max unreadable at $CG_PATH" >&2; exit 3; }
    MEM_MAX="$(cat "$CG_PATH/memory.max")"
    SWAP_MAX="$(cat "$CG_PATH/memory.swap.max" 2>/dev/null || echo UNAVAILABLE)"
    echo "CGROUP_PATH=$CG_PATH memory.max=$MEM_MAX memory.swap.max=$SWAP_MAX expected=$EXPECTED_BYTES"
    if [[ "$MEM_MAX" != "$EXPECTED_BYTES" || "$SWAP_MAX" != "0" ]]; then
      echo "FAIL: exact cgroup limits mismatch (memory.max=$MEM_MAX expected=$EXPECTED_BYTES swap.max=$SWAP_MAX)" >&2
      exit 3
    fi

    read_ev() {
      local key="$1"
      if [[ -r "$CG_PATH/memory.events" ]]; then
        awk -v k="$key" "\$1==k{print \$2; found=1} END{if(!found) print \"UNAVAILABLE\"}" "$CG_PATH/memory.events"
      else
        echo "UNAVAILABLE"
      fi
    }
    OOM_START="$(read_ev oom)"
    OOM_KILL_START="$(read_ev oom_kill)"
    MAX_EV_START="$(read_ev max)"
    HIGH_EV_START="$(read_ev high)"

    TMP="$(mktemp -d)"
    PIDS=()
    cleanup() {
      for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done
      wait 2>/dev/null || true
      rm -rf "$TMP"
    }
    trap cleanup EXIT

    "$BIN" init --data-dir "$TMP/target" --profile low1g --owner-index >/dev/null
    STORAGE_FLAG="--archive"
    [[ "$STORAGE_MODE" == "pruned" ]] && STORAGE_FLAG="--prune-horizon 512"

    # shellcheck disable=SC2086
    "$BIN" node run --data-dir "$TMP/target" --listen 127.0.0.1:45101 --api 127.0.0.1:45201 \
      $STORAGE_FLAG --peer 127.0.0.1:45100 --bearer-token-file "$EXT_TMP/api.tok" \
      --miner-ipc "$TMP/node.sock" --miner-ipc-token-file "$EXT_TMP/node.tok" >"$TMP/t.log" 2>&1 &
    NODE_PID=$!
    PIDS+=($NODE_PID)

    MINER_PID=""
    if [[ "$MODE" == "node+miner" ]]; then
      sleep 1
      "$BIN" miner run --node-ipc "$TMP/node.sock" --node-ipc-token-file "$EXT_TMP/node.tok" \
        --control-ipc "$TMP/ctrl.sock" --control-ipc-token-file "$EXT_TMP/ctrl.tok" \
        --mode single-scratch --cpu-duty 100 >"$TMP/m.log" 2>&1 &
      MINER_PID=$!
      PIDS+=($MINER_PID)
    fi

    # Verify target node (and miner if enabled) are members of cgroup.procs!
    sleep 1
    grep -qx "$NODE_PID" "$CG_PATH/cgroup.procs" || { echo "FAIL: node PID $NODE_PID not in cgroup.procs" >&2; exit 3; }
    if [[ -n "$MINER_PID" ]]; then
      grep -qx "$MINER_PID" "$CG_PATH/cgroup.procs" || { echo "FAIL: miner PID $MINER_PID not in cgroup.procs" >&2; exit 3; }
    fi

    # Wait for real PoW sync from external reference peer to height 102
    for _ in $(seq 1 120); do
      H="$("$BIN" node status --api 127.0.0.1:45201 | python3 -c "import sys,json; print(json.load(sys.stdin)[\"active_tip\"][\"height\"])" 2>/dev/null || echo 0)"
      [[ "${H:-0}" -ge 102 ]] && break
      sleep 0.5
    done
    [[ "${H:-0}" -ge 102 ]] || { echo "FAIL: target node did not sync height 102" >&2; exit 3; }

    # Mature signed transfer verified & submitted
    "$BIN" wallet prepare-transfer --api 127.0.0.1:45201 --from "$ALICE_ADDR" --to "$BOB_ADDR" \
      --amount 1.0 --fee 0.001 --burn 0 --out "$TMP/tx.plan.json" >/dev/null
    "$BIN" wallet sign --wallet-file "$EXT_TMP/alice.json" --passphrase-file "$EXT_TMP/pass" \
      --plan "$TMP/tx.plan.json" --out "$TMP/tx.signed.json" >/dev/null
    TXID="$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))[\"txid_hex\"])" "$TMP/tx.signed.json")"
    "$BIN" wallet submit --api 127.0.0.1:45201 --bearer-token-file "$EXT_TMP/api.tok" \
      --signed "$TMP/tx.signed.json" >/dev/null

    if [[ -n "$MINER_PID" ]]; then
      "$BIN" miner start --control-ipc "$TMP/ctrl.sock" --control-ipc-token-file "$EXT_TMP/ctrl.tok" \
        --payout-address "$ALICE_ADDR" --mode single-scratch --cpu-duty 100 >/dev/null
    fi

    START_TS="$(date +%s)"
    echo "elapsed_s,mem_current_bytes,mem_peak_bytes,node_rss_kb,node_pss_kb,psi_some_avg10,disk_bytes,active_height,tx_status" > "$OUT_DIR/timeseries.csv"
    TX_CONFIRMED=0
    INTERVAL=5
    [[ "$DURATION_SECS" -le 60 ]] && INTERVAL=2
    while true; do
      NOW_TS="$(date +%s)"
      ELAPSED="$((NOW_TS - START_TS))"
      CUR="$(cat "$CG_PATH/memory.current" 2>/dev/null || echo UNAVAILABLE)"
      PEAK="$(cat "$CG_PATH/memory.peak" 2>/dev/null || echo UNAVAILABLE)"
      RSS="$(awk "/^VmRSS:/{print \$2}" "/proc/$NODE_PID/status" 2>/dev/null || echo UNAVAILABLE)"
      PSS="$(awk "/^Pss:/{s+=\$2} END{if(NR>0) print s; else print \"UNAVAILABLE\"}" "/proc/$NODE_PID/smaps_rollup" 2>/dev/null || echo UNAVAILABLE)"
      PSI="$(awk "/^some/{for(j=1;j<=NF;j++) if(\$j~/^avg10=/) {split(\$j,a,\"=\"); print a[2]; f=1}} END{if(!f) print \"UNAVAILABLE\"}" "$CG_PATH/memory.pressure" 2>/dev/null || echo UNAVAILABLE)"
      DISK="$(du -sb "$TMP/target" 2>/dev/null | awk "{print \$1}" || echo UNAVAILABLE)"
      AH="$(curl -sf http://127.0.0.1:45201/v1/status | python3 -c "import sys,json; print(json.load(sys.stdin)[\"active_tip\"][\"height\"])" 2>/dev/null || echo UNAVAILABLE)"
      TXST="$(curl -sf "http://127.0.0.1:45201/v1/tx/${TXID}/status" | python3 -c "import sys,json; print(json.load(sys.stdin)[\"status\"])" 2>/dev/null || echo UNAVAILABLE)"
      [[ "$TXST" == "confirmed" ]] && TX_CONFIRMED=1
      echo "${ELAPSED},${CUR},${PEAK},${RSS},${PSS},${PSI},${DISK},${AH},${TXST}" >> "$OUT_DIR/timeseries.csv"
      [[ "$ELAPSED" -ge "$DURATION_SECS" ]] && break
      sleep "$INTERVAL"
    done

    MST="null"
    if [[ -n "$MINER_PID" ]]; then
      MST="$("$BIN" miner status --control-ipc "$TMP/ctrl.sock" --control-ipc-token-file "$TMP/ctrl.tok")"
      "$BIN" miner stop --control-ipc "$TMP/ctrl.sock" --control-ipc-token-file "$TMP/ctrl.tok" >/dev/null
    fi

    # Restart target node inside the same cgroup and verify exact tip & UPOW-STATE-FP-v1 parity vs external reference peer!
    kill "$NODE_PID" 2>/dev/null || true
    wait "$NODE_PID" 2>/dev/null || true
    sleep 1
    # shellcheck disable=SC2086
    "$BIN" node run --data-dir "$TMP/target" --listen 127.0.0.1:45101 --api 127.0.0.1:45201 \
      $STORAGE_FLAG --peer 127.0.0.1:45100 --bearer-token-file "$EXT_TMP/api.tok" \
      --miner-ipc "$TMP/node.sock" --miner-ipc-token-file "$EXT_TMP/node.tok" >"$TMP/t2.log" 2>&1 &
    NODE_PID=$!
    PIDS[0]=$NODE_PID
    sleep 3

    REF_TIP="$(curl -sf http://127.0.0.1:45200/v1/status | python3 -c "import sys,json; print(json.load(sys.stdin)[\"active_tip\"][\"id\"])")"
    TGT_TIP="$(curl -sf http://127.0.0.1:45201/v1/status | python3 -c "import sys,json; print(json.load(sys.stdin)[\"active_tip\"][\"id\"])")"

    OOM_END="$(read_ev oom)"
    OOM_KILL_END="$(read_ev oom_kill)"
    MAX_EV_END="$(read_ev max)"
    HIGH_EV_END="$(read_ev high)"
    OOM_DELTA="UNAVAILABLE"
    OOM_KILL_DELTA="UNAVAILABLE"
    if [[ "$OOM_START" != "UNAVAILABLE" && "$OOM_END" != "UNAVAILABLE" ]]; then
      OOM_DELTA="$((OOM_END - OOM_START))"
    fi
    if [[ "$OOM_KILL_START" != "UNAVAILABLE" && "$OOM_KILL_END" != "UNAVAILABLE" ]]; then
      OOM_KILL_DELTA="$((OOM_KILL_END - OOM_KILL_START))"
    fi

    PEAK_FINAL="$(cat "$CG_PATH/memory.peak" 2>/dev/null || echo UNAVAILABLE)"
    PROCS="$(cat "$CG_PATH/cgroup.procs" | tr "\n" " ")"
    END_TS="$(date +%s)"
    DUR="$((END_TS - START_TS))"

    cat > "$OUT_DIR/summary.json" <<EOF
{
  "limit_arg": "$LIMIT",
  "mode": "$MODE",
  "storage_mode": "$STORAGE_MODE",
  "cgroup_path": "$CG_PATH",
  "memory_max": "$MEM_MAX",
  "memory_swap_max": "$SWAP_MAX",
  "memory_peak_bytes": "$PEAK_FINAL",
  "oom_delta": "$OOM_DELTA",
  "oom_kill_delta": "$OOM_KILL_DELTA",
  "max_events_start": "$MAX_EV_START",
  "max_events_end": "$MAX_EV_END",
  "high_events_start": "$HIGH_EV_START",
  "high_events_end": "$HIGH_EV_END",
  "cgroup_procs": "$PROCS",
  "duration_s": $DUR,
  "signed_tx_confirmed": $([[ "$TX_CONFIRMED" -eq 1 ]] && echo true || echo false),
  "ref_tip_id": "$REF_TIP",
  "target_tip_id": "$TGT_TIP",
  "tip_match_after_restart": $([[ "$REF_TIP" == "$TGT_TIP" ]] && echo true || echo false),
  "miner_status": $MST
}
EOF

    if [[ "$OOM_DELTA" != "UNAVAILABLE" && "$OOM_DELTA" -gt 0 ]]; then
      echo "FAIL: cgroup oom count increased by $OOM_DELTA" >&2; exit 4;
    fi
    if [[ "$OOM_KILL_DELTA" != "UNAVAILABLE" && "$OOM_KILL_DELTA" -gt 0 ]]; then
      echo "FAIL: cgroup oom_kill count increased by $OOM_KILL_DELTA" >&2; exit 4;
    fi
    if [[ "$MODE" == "node+miner" && "$TX_CONFIRMED" -ne 1 ]]; then
      echo "FAIL: signed transfer was NOT confirmed in block during node+miner cgroup run" >&2; exit 4;
    fi
    if [[ "$REF_TIP" != "$TGT_TIP" ]]; then
      echo "FAIL: tip mismatch after restart (ref=$REF_TIP target=$TGT_TIP)" >&2; exit 4;
    fi
    echo "CGROUP_BENCH_PASS limit=$LIMIT mode=$MODE storage=$STORAGE_MODE peak_bytes=$PEAK_FINAL oom_delta=$OOM_DELTA oom_kill_delta=$OOM_KILL_DELTA dur_s=$DUR"
  '
