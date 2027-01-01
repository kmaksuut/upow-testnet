#!/usr/bin/env python3
"""Generate reproducible full-SHA-256 dependency inventory (R10).

Records raw Git blob SHA-256 (canonical LF bytes as committed) alongside
working-tree checkout SHA-256 so line-ending drift (e.g. CRLF on Windows for
`apps/desktop/installer/src-tauri/Cargo.lock`) is explicitly distinguished from
real dependency changes.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

CARGO_LOCKS = [
    ("root-workspace", "Cargo.lock"),
    ("desktop-tauri", "apps/desktop/src-tauri/Cargo.lock"),
    ("desktop-installer", "apps/desktop/installer/src-tauri/Cargo.lock"),
    ("android-rust", "apps/android/rust/Cargo.lock"),
    ("web-miner", "apps/web-miner/Cargo.lock"),
    ("web-wallet", "apps/web-wallet/Cargo.lock"),
]

NPM_MANIFESTS = [
    "packages/network-model/package.json",
    "packages/ui/package.json",
    "apps/explorer/ui/package.json",
    "apps/desktop/package.json",
    "apps/desktop/installer/package.json",
    "apps/desktop/installer/.tci-sdk/client/package.json",
]

NPM_LOCKS = [
    "packages/network-model/package-lock.json",
    "packages/ui/package-lock.json",
    "apps/explorer/ui/package-lock.json",
    "apps/desktop/package-lock.json",
    "apps/desktop/installer/package-lock.json",
]

GRADLE_FILES = [
    "apps/android/build.gradle.kts",
    "apps/android/app/build.gradle.kts",
    "apps/android/gradle/wrapper/gradle-wrapper.properties",
]

PYTHON_REQ_FILES = [
    "apps/explorer/requirements.txt",
]


def sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def git_blob_bytes(rel_path: str) -> bytes | None:
    proc = subprocess.run(
        ["git", "show", f"HEAD:{rel_path}"],
        cwd=REPO,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        return None
    return proc.stdout


def file_digests(rel_path: str) -> dict[str, object]:
    p = REPO / rel_path
    wt_bytes = p.read_bytes() if p.is_file() else None
    blob_bytes = git_blob_bytes(rel_path)
    lf_bytes = wt_bytes.replace(b"\r\n", b"\n") if wt_bytes is not None else None
    crlf_bytes = lf_bytes.replace(b"\n", b"\r\n") if lf_bytes is not None else None
    entry: dict[str, object] = {
        "path": rel_path,
        "exists_in_worktree": wt_bytes is not None,
    }
    if blob_bytes is not None:
        entry["git_blob_sha256"] = sha256_hex(blob_bytes)
        entry["git_blob_bytes"] = len(blob_bytes)
    if wt_bytes is not None:
        entry["checkout_sha256"] = sha256_hex(wt_bytes)
        entry["checkout_bytes"] = len(wt_bytes)
        entry["lf_normalized_sha256"] = sha256_hex(lf_bytes or b"")
        entry["crlf_normalized_sha256"] = sha256_hex(crlf_bytes or b"")
        if blob_bytes is not None:
            entry["eol_drift_only"] = (wt_bytes != blob_bytes) and (
                lf_bytes == blob_bytes.replace(b"\r\n", b"\n")
            )
    return entry


def count_cargo_packages(rel_path: str) -> int:
    p = REPO / rel_path
    if not p.is_file():
        return 0
    return sum(1 for line in p.read_text(encoding="utf-8", errors="replace").splitlines() if line.strip() == "[[package]]")


def gradle_wrapper_info() -> dict[str, str]:
    props = REPO / "apps/android/gradle/wrapper/gradle-wrapper.properties"
    info: dict[str, str] = {}
    if props.is_file():
        for line in props.read_text(encoding="utf-8", errors="replace").splitlines():
            s = line.strip()
            if s.startswith("distributionUrl="):
                info["distribution_url"] = s.split("=", 1)[1]
            elif s.startswith("distributionSha256Sum="):
                info["sha256"] = s.split("=", 1)[1]
    return info


def build_inventory(previous_path: Path | None) -> dict[str, object]:
    prev_prefixes: dict[str, str] = {}
    if previous_path and previous_path.is_file():
        try:
            old = json.loads(previous_path.read_text(encoding="utf-8"))
            for item in old.get("cargo_lockfiles", []):
                if "name" in item and "lock_sha256_prefix" in item:
                    prev_prefixes[item["name"]] = item["lock_sha256_prefix"]
        except Exception:
            pass

    cargo_entries = []
    for name, rel in CARGO_LOCKS:
        d = file_digests(rel)
        d["name"] = name
        d["components"] = count_cargo_packages(rel)
        d["lock_sha256_prefix"] = str(d.get("lf_normalized_sha256", d.get("checkout_sha256", "")))[:16]
        if name in prev_prefixes:
            d["previous_recorded_prefix"] = prev_prefixes[name]
            d["matches_previous_lf"] = str(d.get("lf_normalized_sha256", "")).startswith(prev_prefixes[name])
            d["matches_previous_crlf"] = str(d.get("crlf_normalized_sha256", "")).startswith(prev_prefixes[name])
        cargo_entries.append(d)

    npm_map = {}
    for rel in NPM_MANIFESTS:
        p = REPO / rel
        if not p.is_file():
            continue
        pkg = json.loads(p.read_text(encoding="utf-8"))
        npm_map[rel] = {
            "version": pkg.get("version"),
            "license": pkg.get("license"),
            "dependencies": pkg.get("dependencies", {}),
            "devDependencies": pkg.get("devDependencies", {}),
            "manifest_digests": file_digests(rel),
        }

    npm_locks = [file_digests(rel) for rel in NPM_LOCKS]

    # Vendored TCI SDK dist artifacts (R10)
    tci_sdk_dir = REPO / "apps/desktop/installer/.tci-sdk/client"
    tci_dist_files = []
    if (tci_sdk_dir / "dist").is_dir():
        for f in sorted((tci_sdk_dir / "dist").rglob("*")):
            if f.is_file():
                rel = f.relative_to(REPO).as_posix()
                tci_dist_files.append(file_digests(rel))

    python_runtime = []
    for rel in PYTHON_REQ_FILES:
        p = REPO / rel
        if p.is_file():
            pkgs = [
                ln.strip()
                for ln in p.read_text(encoding="utf-8").splitlines()
                if ln.strip() and not ln.strip().startswith("#")
            ]
            d = file_digests(rel)
            d["packages"] = pkgs
            python_runtime.append(d)

    head_sha = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=REPO, capture_output=True, text=True, check=False
    ).stdout.strip()

    return {
        "schema_version": 2,
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "source_commit": head_sha or "unknown",
        "digest_policy": "full SHA-256 over raw Git blob bytes (git_blob_sha256) and working-tree bytes (checkout_sha256)",
        "cargo_lockfiles": cargo_entries,
        "npm": npm_map,
        "npm_lockfiles": npm_locks,
        "vendored_tci_sdk_dist": tci_dist_files,
        "python_runtime": python_runtime,
        "python_dev_build_only": [
            "playwright (dev/test)",
            "reportlab (whitepaper PDF)",
        ],
        "gradle_files": [file_digests(rel) for rel in GRADLE_FILES],
        "gradle_wrapper": gradle_wrapper_info(),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="docs/sbom/dependency-inventory-1.0.8.json")
    args = ap.parse_args()
    out_path = REPO / args.out
    inv = build_inventory(out_path)
    out_path.write_text(json.dumps(inv, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"WROTE_SBOM={out_path} cargo={len(inv['cargo_lockfiles'])} npm={len(inv['npm'])} tci_dist={len(inv['vendored_tci_sdk_dist'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
