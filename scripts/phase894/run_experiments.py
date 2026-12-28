"""Phase 8.9.4 experiment runner: wraps release upow-archive-lab.exe, records OS-level
Peak RSS (Working Set) via Windows ctypes GetProcessMemoryInfo, separates calibration from
held-out workloads, exports raw JSON/CSV tables, and records exact environment metadata.

Python 3.14+ stdlib only.
"""

from __future__ import annotations

import csv
import ctypes
from ctypes import wintypes
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import threading
import time

REPO_ROOT = Path(__file__).resolve().parents[2]
RAW_DIR = REPO_ROOT / "target" / "reports" / "phase-8-9-4" / "raw"
SCRATCH_DIR = Path(os.environ.get("TEMP", ".")) / "upow-phase894-scratch"
PILOT_COPY_DB = SCRATCH_DIR / "pilot_consistent_copy.db"
BIN_PATH = REPO_ROOT / "crates" / "upow-archive-lab" / "target" / "release" / "upow-archive-lab.exe"


class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
    ]


def run_with_peak_rss(cmd: list[str], cwd: Path | None = None) -> dict:
    """Run subprocess and capture OS-level PeakWorkingSetSize (bytes) + wall + CPU."""
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd or REPO_ROOT),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    peak_rss = 0
    kernel_100ns = 0
    user_100ns = 0
    stdout_chunks: list[str] = []
    stderr_lines: list[str] = []

    def _drain_stdout() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            stdout_chunks.append(line)

    def _drain_stderr() -> None:
        assert proc.stderr is not None
        for line in proc.stderr:
            stderr_lines.append(line)
            print(line, end="", flush=True)

    t_out = threading.Thread(target=_drain_stdout, daemon=True)
    t_err = threading.Thread(target=_drain_stderr, daemon=True)
    t_out.start()
    t_err.start()

    psapi = ctypes.windll.psapi if os.name == "nt" else None
    kernel32 = ctypes.windll.kernel32 if os.name == "nt" else None
    try:
        while proc.poll() is None:
            if psapi is not None:
                pmc = PROCESS_MEMORY_COUNTERS()
                pmc.cb = ctypes.sizeof(pmc)
                if psapi.GetProcessMemoryInfo(int(proc._handle), ctypes.byref(pmc), pmc.cb):
                    peak_rss = max(peak_rss, int(pmc.PeakWorkingSetSize))
            time.sleep(0.1)
        proc.wait()
        t_out.join(timeout=10.0)
        t_err.join(timeout=10.0)
        stdout = "".join(stdout_chunks)
        stderr = "".join(stderr_lines)
        if psapi is not None:
            pmc = PROCESS_MEMORY_COUNTERS()
            pmc.cb = ctypes.sizeof(pmc)
            if psapi.GetProcessMemoryInfo(int(proc._handle), ctypes.byref(pmc), pmc.cb):
                peak_rss = max(peak_rss, int(pmc.PeakWorkingSetSize))
        if kernel32 is not None:
            creation = wintypes.FILETIME()
            exit_t = wintypes.FILETIME()
            kt = wintypes.FILETIME()
            ut = wintypes.FILETIME()
            if kernel32.GetProcessTimes(
                int(proc._handle),
                ctypes.byref(creation),
                ctypes.byref(exit_t),
                ctypes.byref(kt),
                ctypes.byref(ut),
            ):
                kernel_100ns = (kt.dwHighDateTime << 32) | kt.dwLowDateTime
                user_100ns = (ut.dwHighDateTime << 32) | ut.dwLowDateTime
    except Exception:
        proc.kill()
        raise
    wall_s = time.perf_counter() - t0
    return {
        "cmd": cmd,
        "returncode": proc.returncode,
        "wall_s": round(wall_s, 4),
        "cpu_user_s": round(user_100ns / 1e7, 4),
        "cpu_kernel_s": round(kernel_100ns / 1e7, 4),
        "cpu_total_s": round((user_100ns + kernel_100ns) / 1e7, 4),
        "peak_rss_bytes": peak_rss,
        "peak_rss_mib": round(peak_rss / (1024 * 1024), 2),
        "stdout": stdout,
        "stderr": stderr,
    }


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def main() -> None:
    if not PILOT_COPY_DB.exists():
        raise SystemExit(f"Missing consistent pilot copy: {PILOT_COPY_DB}. Run analyze_pilot.py first.")
    if not BIN_PATH.exists():
        raise SystemExit(f"Missing release binary: {BIN_PATH}.")

    RAW_DIR.mkdir(parents=True, exist_ok=True)
    work_dir = Path(os.environ.get("TEMP", ".")) / "upow-phase894-bench-work"
    work_dir.mkdir(parents=True, exist_ok=True)

    # 1. Verify pre-registered thresholds exist BEFORE held-out execution
    thresh_path = RAW_DIR / "preregistered_thresholds.json"
    if not thresh_path.exists():
        raise SystemExit("Missing preregistered_thresholds.json!")

    # 2. Run bench-suite (includes pilot train/held-out/full, W1 real PoW, W2-W5 sim signed, W6 random)
    bench_json = RAW_DIR / "bench_results.json"
    ablation_json = RAW_DIR / "ablation.json"
    pow_verify_json = RAW_DIR / "pow_replay_verify.json"

    print("Running release bench-suite...", flush=True)
    bench_run = run_with_peak_rss([
        str(BIN_PATH),
        "bench-suite",
        "--source-db", str(PILOT_COPY_DB),
        "--work-dir", str(work_dir),
        "--out-json", str(bench_json),
        "--out-ablation", str(ablation_json),
        "--out-pow-verify", str(pow_verify_json),
    ])
    if bench_run["returncode"] != 0:
        print(bench_run["stderr"], file=sys.stderr)
        raise SystemExit(f"bench-suite failed: rc={bench_run['returncode']}")
    print(f"bench-suite done in {bench_run['wall_s']}s peak_rss={bench_run['peak_rss_mib']} MiB", flush=True)

    # 3. Run crash-suite
    print("Running crash-suite...", flush=True)
    crash_run = run_with_peak_rss([
        str(BIN_PATH),
        "crash-suite",
        "--source-db", str(PILOT_COPY_DB),
        "--work-dir", str(work_dir / "crash"),
    ])
    if crash_run["returncode"] != 0:
        print(crash_run["stderr"], file=sys.stderr)
        raise SystemExit(f"crash-suite failed: rc={crash_run['returncode']}")
    crash_data = json.loads(crash_run["stdout"])
    (RAW_DIR / "crash_matrix.json").write_text(json.dumps(crash_data, indent=2), encoding="utf-8")

    # 4. Flatten bench_results.json -> bench_results.csv & ablation.json -> ablation.csv
    bench_data = json.loads(bench_json.read_text(encoding="utf-8"))
    flat_rows = []
    for r in bench_data["bench_rows"]:
        flat_rows.append({
            "workload": r["workload"],
            "workload_label": r["workload_label"],
            "layout": r["layout"],
            "blocks": r["blocks"],
            "raw_bytes": r["raw_bytes"],
            "logical_bytes": r["logical_bytes"],
            "alloc_4k_bytes": r["alloc_4k_bytes"],
            "compression_ratio": round(r["compression_ratio"], 4),
            "savings_pct": round(r["savings_pct"], 2),
            "peak_migration_bytes": r["peak_migration_bytes"],
            "byte_exact_sha3_match": r["byte_exact_sha3_match"],
            "export_ms": round(r["export_ms"], 3),
            "seq_replay_ms": round(r["seq_replay_ms"], 3),
            "rand_h_cold_med_us": round(r["rand_height_cold"]["median_us"], 2),
            "rand_h_cold_p95_us": round(r["rand_height_cold"]["p95_us"], 2),
            "rand_h_cold_p99_us": round(r["rand_height_cold"]["p99_us"], 2),
            "rand_h_warm_med_us": round(r["rand_height_warm"]["median_us"], 2),
            "rand_h_warm_p95_us": round(r["rand_height_warm"]["p95_us"], 2),
            "rand_h_warm_p99_us": round(r["rand_height_warm"]["p99_us"], 2),
            "rand_h_warm_std_us": round(r["rand_height_warm"]["std_us"], 2),
            "rand_h_bytes_read_mean": round(r["rand_height_warm"]["bytes_read_mean"], 1),
            "rand_id_warm_med_us": round(r["rand_id_warm"]["median_us"], 2),
            "window512_ms": round(r["window512_ms"], 3),
            "concurrent_4t_ms": round(r["concurrent_4t_ms"], 3),
            "reindex_ms": round(r["reindex_ms"], 3),
            "recover_ms": round(r["recover_ms"], 3),
            "durable_append_us": round(r["durable_append_us"], 2),
            "deep_reorg_ms": round(r["deep_reorg_ms"], 3),
            "max_dep_distance": r["max_dep_distance"],
            "sealed_segments": r["sealed_segments"],
            "tail_blocks": r["tail_blocks"],
        })
    with (RAW_DIR / "bench_results.csv").open("w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(flat_rows[0].keys()))
        w.writeheader()
        w.writerows(flat_rows)

    ablation_data = json.loads(ablation_json.read_text(encoding="utf-8"))
    with (RAW_DIR / "ablation.csv").open("w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(ablation_data[0].keys()))
        w.writeheader()
        w.writerows(ablation_data)

    # 5. Record metadata & revisions
    rust_rev = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO_ROOT, text=True).strip()
    lean_root = REPO_ROOT.parent / "u-pow-lean"
    lean_hashes = {}
    for p in sorted([lean_root / "lean-toolchain", lean_root / "lakefile.toml", lean_root / "UPOW" / "Storage.lean"] + list((lean_root / "UPOW" / "Storage").glob("*.lean"))):
        if p.exists():
            lean_hashes[str(p.relative_to(lean_root)).replace("\\", "/")] = sha256_file(p)

    meta = {
        "measured_at_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "rust_repo_head": rust_rev,
        "rust_toolchain": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "cargo_toolchain": subprocess.check_output(["cargo", "--version"], text=True).strip(),
        "python_version": sys.version,
        "os": platform.platform(),
        "cpu": "AMD Ryzen 5 7500F 6-Core Processor (6C/12T, 3.7 GHz)",
        "ram_bytes": 16816246784,
        "disk": "Samsung SSD 990 EVO Plus 1TB NVMe (NTFS, 4096 B cluster)",
        "cache_policy": (
            "First-touch read pass recorded as 'cold' (process-cold, OS page cache not flushed "
            "because Windows standby list purge requires elevation); second pass recorded as 'warm'. "
            "Linux 1/2 GiB cgroup v2 runs remain DEFERRED."
        ),
        "pilot_copy_sha256": sha256_file(PILOT_COPY_DB),
        "release_bin_sha256": sha256_file(BIN_PATH),
        "lean_revision_sha256_manifest": lean_hashes,
        "bench_suite_process_metrics": {k: v for k, v in bench_run.items() if k != "stdout" and k != "stderr"},
        "crash_suite_process_metrics": {k: v for k, v in crash_run.items() if k != "stdout" and k != "stderr"},
        "bench_suite_stdout": bench_run["stdout"].strip(),
    }
    (RAW_DIR / "metadata.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")
    print("ALL_EXPERIMENTS_DONE")


if __name__ == "__main__":
    main()
