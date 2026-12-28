"""Phase 8.9.4 Step 1: Consistent read-only baseline reproduction & pilot archive anatomy.

Reads the configured pilot database via the SQLite Online Backup API
into a scratch copy, reproduces scripts/measure-archive.py, measures exact B-tree/overflow page
allocation per SQLite table and index, measures logical payload vs allocated bytes vs WAL/SHM vs
peak temporary space (VACUUM / backup), and decomposes all canonical active AND side-branch
wire bytes.

Python 3.14+ stdlib only (uses `compression.zstd`). Never writes to live node directories.
"""

from __future__ import annotations

import argparse
import collections
from compression import zstd
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import struct
import subprocess
import sys


REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_PILOT_DB = Path(os.environ.get("LOCALAPPDATA", "")) / "upow-pilot-881" / "chain" / "chain.db"
DEFAULT_PRE_START_DB = (
    Path(os.environ.get("LOCALAPPDATA", "")) / "upow-pilot-881" / "maintenance" / "phase893" / "pre-start.db"
)
DEFAULT_DEVNET_DB = Path(os.environ.get("LOCALAPPDATA", "")) / "upow-devnet" / "node-data" / "chain.db"
DEFAULT_SCRATCH = Path(os.environ.get("TEMP", ".")) / "upow-phase894-scratch"
DEFAULT_OUT_DIR = REPO_ROOT / "target" / "reports" / "phase-8-9-4" / "raw"
REFERENCE_SIZE_JSON = REPO_ROOT / "target" / "reports" / "phase-8-9-3" / "size.json"

CLUSTER_SIZE = 4096  # Measured NTFS allocation unit on C:


def round_cluster(n: int, cluster: int = CLUSTER_SIZE) -> int:
    if n <= 0:
        return 0
    return ((n + cluster - 1) // cluster) * cluster


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def file_stat_or_zero(path: Path) -> dict[str, int]:
    if not path.exists():
        return {"logical": 0, "cluster_alloc": 0}
    sz = path.stat().st_size
    return {"logical": sz, "cluster_alloc": round_cluster(sz)}


def online_backup_ro(src_db: Path, dst_db: Path) -> None:
    if dst_db.exists():
        dst_db.unlink()
    dst_db.parent.mkdir(parents=True, exist_ok=True)
    src_uri = src_db.resolve().as_uri() + "?mode=ro"
    src_con = sqlite3.connect(src_uri, uri=True)
    try:
        dst_con = sqlite3.connect(str(dst_db))
        try:
            src_con.backup(dst_con, pages=128)
        finally:
            dst_con.close()
    finally:
        src_con.close()


def read_varint(buf: bytes, off: int) -> tuple[int, int]:
    val = 0
    for i in range(8):
        b = buf[off + i]
        val = (val << 7) | (b & 0x7F)
        if not (b & 0x80):
            return val, off + i + 1
    val = (val << 8) | buf[off + 8]
    return val, off + 9


def measure_sqlite_btrees(db_path: Path) -> dict:
    data = db_path.read_bytes()
    ps = struct.unpack_from(">H", data, 16)[0]
    if ps == 1:
        ps = 65536
    npages = len(data) // ps

    con = sqlite3.connect(db_path.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        freelist_count = con.execute("PRAGMA freelist_count").fetchone()[0]
        page_count = con.execute("PRAGMA page_count").fetchone()[0]
        journal_mode = con.execute("PRAGMA journal_mode").fetchone()[0]
        user_version = con.execute("PRAGMA user_version").fetchone()[0]
        objs = con.execute(
            "SELECT type, name, tbl_name, rootpage FROM sqlite_master WHERE rootpage > 0 ORDER BY rootpage"
        ).fetchall()
    finally:
        con.close()

    def walk_btree(root: int) -> dict[str, int]:
        visited: set[int] = set()
        overflows: set[int] = set()
        logical_payload = 0
        cell_count = 0
        free_bytes_in_pages = 0
        stack = [root]
        u = ps
        x_leaf_tbl = u - 35
        x_idx = ((u - 12) * 64 // 255) - 23
        m = ((u - 12) * 32 // 255) - 23
        while stack:
            pg = stack.pop()
            if pg in visited or pg < 1 or pg > npages:
                continue
            visited.add(pg)
            base = (pg - 1) * ps
            hdr_off = 100 if pg == 1 else 0
            ptype = data[base + hdr_off]
            ncells = struct.unpack_from(">H", data, base + hdr_off + 3)[0]
            content_start = struct.unpack_from(">H", data, base + hdr_off + 5)[0]
            if content_start == 0:
                content_start = 65536
            frag = data[base + hdr_off + 7]
            is_int = ptype in (0x02, 0x05)
            hdr_len = 12 if is_int else 8
            ptr_end = hdr_off + hdr_len + 2 * ncells
            unalloc = max(0, content_start - ptr_end)
            free_bytes_in_pages += unalloc + frag
            ptr_off = base + hdr_off + hdr_len
            if is_int:
                right = struct.unpack_from(">I", data, base + hdr_off + 8)[0]
                stack.append(right)
            for i in range(ncells):
                cptr = struct.unpack_from(">H", data, ptr_off + 2 * i)[0]
                pos = base + cptr
                if ptype == 0x05:  # interior table
                    child = struct.unpack_from(">I", data, pos)[0]
                    stack.append(child)
                elif ptype == 0x02:  # interior index / WITHOUT ROWID interior
                    child = struct.unpack_from(">I", data, pos)[0]
                    stack.append(child)
                    psize, pos = read_varint(data, pos + 4)
                    logical_payload += psize
                    cell_count += 1
                    if psize > x_idx:
                        k = m + ((psize - m) % (u - 4))
                        local = k if k <= x_idx else m
                        ov = struct.unpack_from(">I", data, pos + local)[0]
                        while ov and ov not in overflows and ov <= npages:
                            overflows.add(ov)
                            ov = struct.unpack_from(">I", data, (ov - 1) * ps)[0]
                elif ptype == 0x0A:  # leaf index / WITHOUT ROWID leaf
                    psize, pos = read_varint(data, pos)
                    logical_payload += psize
                    cell_count += 1
                    if psize > x_idx:
                        k = m + ((psize - m) % (u - 4))
                        local = k if k <= x_idx else m
                        ov = struct.unpack_from(">I", data, pos + local)[0]
                        while ov and ov not in overflows and ov <= npages:
                            overflows.add(ov)
                            ov = struct.unpack_from(">I", data, (ov - 1) * ps)[0]
                elif ptype == 0x0D:  # leaf rowid table
                    psize, pos = read_varint(data, pos)
                    _, pos = read_varint(data, pos)
                    logical_payload += psize
                    cell_count += 1
                    if psize > x_leaf_tbl:
                        k = m + ((psize - m) % (u - 4))
                        local = k if k <= x_leaf_tbl else m
                        ov = struct.unpack_from(">I", data, pos + local)[0]
                        while ov and ov not in overflows and ov <= npages:
                            overflows.add(ov)
                            ov = struct.unpack_from(">I", data, (ov - 1) * ps)[0]
        total_pages = len(visited) + len(overflows)
        return {
            "btree_pages": len(visited),
            "overflow_pages": len(overflows),
            "total_pages": total_pages,
            "allocated_bytes": total_pages * ps,
            "logical_payload_bytes": logical_payload,
            "unalloc_plus_frag_in_btree_bytes": free_bytes_in_pages,
            "leaf_plus_idx_cells": cell_count,
        }

    entries = []
    accounted_pages = 1  # page 1 (sqlite_master)
    for typ, name, tbl, root in objs:
        info = walk_btree(root)
        # Note: root page 1 is not used by user tables; sqlite_master lives on page 1.
        accounted_pages += info["total_pages"]
        entries.append({"type": typ, "name": name, "table": tbl, "rootpage": root, **info})

    return {
        "page_size": ps,
        "page_count": page_count,
        "file_bytes": len(data),
        "freelist_count": freelist_count,
        "freelist_bytes": freelist_count * ps,
        "journal_mode": journal_mode,
        "user_version": user_version,
        "accounted_pages": accounted_pages,
        "unaccounted_pages_incl_ptrmap_or_meta": page_count - accounted_pages - freelist_count,
        "objects": entries,
    }


def categorize_sqlite_objects(btrees: dict) -> dict[str, int]:
    cats = collections.Counter()
    for o in btrees["objects"]:
        t = o["table"]
        typ = o["type"]
        b = o["allocated_bytes"]
        if t == "blocks" and typ == "table":
            cats["block_bodies_table"] += b
        elif t == "blocks" and typ == "index":
            cats["indexes_blocks"] += b
        elif t in ("headers", "active_chain") and typ == "table":
            cats["headers_and_active_chain_tables"] += b
        elif t in ("headers", "active_chain") and typ == "index":
            cats["indexes_headers_and_active_chain"] += b
        elif t == "utxo":
            cats["active_state_utxo"] += b
        elif t == "owner_utxos":
            cats["owner_index"] += b
        elif t in ("undo_blocks", "undo_ops"):
            cats["undo_data"] += b
        elif t == "meta":
            cats["meta"] += b
        else:
            cats["other"] += b
    cats["sqlite_master_page1"] = btrees["page_size"]
    cats["freelist_pages"] = btrees["freelist_bytes"]
    return dict(cats)


def decompose_wire_blocks(rows: list[tuple[int, bytes, bytes]]) -> dict:
    """Decompose canonical U-PoW wire blocks into exact field byte buckets."""
    stats = collections.Counter()
    owners: collections.Counter[bytes] = collections.Counter()
    pks: collections.Counter[bytes] = collections.Counter()
    targets: collections.Counter[bytes] = collections.Counter()
    chain_ids: collections.Counter[bytes] = collections.Counter()
    versions: collections.Counter[int] = collections.Counter()
    tx_counts_hist: collections.Counter[int] = collections.Counter()
    outpoint_txids: collections.Counter[bytes] = collections.Counter()
    block_sizes: list[int] = []
    cb_height_matches = 0
    cb_parent_matches = 0
    cb_chain_matches = 0
    cb_ver_matches = 0
    cb_extra_nonce_zero = 0
    cb_claimed_fee_nonzero = 0
    normal_tx_blocks = 0
    normal_tx_heights: list[int] = []
    mldsa_sig_hint_tail_zero = 0
    total_sigs = 0

    for h, bid, raw in rows:
        block_sizes.append(len(raw))
        hdr = raw[0:234]
        ver = struct.unpack_from("<H", hdr, 0)[0]
        cid = hdr[2:34]
        hh = struct.unpack_from("<Q", hdr, 34)[0]
        parent = hdr[50:98]
        target = hdr[194:226]
        versions[ver] += 1
        chain_ids[cid] += 1
        targets[target] += 1

        stats["hdr_total_bytes"] += 234
        stats["hdr_version_bytes"] += 2
        stats["hdr_chain_id_bytes"] += 32
        stats["hdr_height_bytes"] += 8
        stats["hdr_timestamp_bytes"] += 8
        stats["hdr_parent_id_bytes"] += 48
        stats["hdr_tx_root_bytes"] += 48
        stats["hdr_witness_root_bytes"] += 48
        stats["hdr_target_bytes"] += 32
        stats["hdr_nonce_bytes"] += 8

        pos = 234
        tx_cnt = struct.unpack_from("<I", raw, pos)[0]
        pos += 4
        stats["block_tx_count_field_bytes"] += 4
        tx_counts_hist[tx_cnt] += 1
        if tx_cnt > 1:
            normal_tx_blocks += 1
            normal_tx_heights.append(h)

        for _ in range(tx_cnt):
            blen = struct.unpack_from("<I", raw, pos)[0]
            pos += 4
            body = raw[pos : pos + blen]
            pos += blen
            wlen = struct.unpack_from("<I", raw, pos)[0]
            pos += 4
            wit = raw[pos : pos + wlen]
            pos += wlen
            stats["tx_frame_headers_bytes"] += 8
            kind = body[2]
            if kind == 1:
                stats["cb_count"] += 1
                stats["cb_body_bytes"] += blen
                cb_ver = struct.unpack_from("<H", body, 0)[0]
                cb_cid = body[3:35]
                cb_h = struct.unpack_from("<Q", body, 35)[0]
                cb_p = body[43:91]
                cb_en = struct.unpack_from("<Q", body, 91)[0]
                cb_fee = struct.unpack_from("<Q", body, 107)[0]
                if cb_ver == ver:
                    cb_ver_matches += 1
                if cb_cid == cid:
                    cb_chain_matches += 1
                if cb_h == hh:
                    cb_height_matches += 1
                if cb_p == parent:
                    cb_parent_matches += 1
                if cb_en == 0:
                    cb_extra_nonce_zero += 1
                if cb_fee != 0:
                    cb_claimed_fee_nonzero += 1
                stats["cb_version_kind_chain_bytes"] += 35
                stats["cb_height_parent_bytes"] += 56
                stats["cb_extranonce_sub_fee_outcnt_bytes"] += 28
                out_cnt = struct.unpack_from("<I", body, 115)[0]
                if out_cnt == 1:
                    stats["cb_output_amount_bytes"] += 8
                    stats["cb_output_owner_bytes"] += 48
                    owners[body[127:175]] += 1
            elif kind == 0:
                stats["norm_tx_count"] += 1
                stats["norm_body_bytes"] += blen
                stats["norm_wit_bytes"] += wlen
                stats["norm_body_fixed_hdr_footer_bytes"] += 59  # ver(2)+kind(1)+cid(32)+in(4)+out(4)+fee(8)+burn(8)
                bpos = 35
                in_cnt = struct.unpack_from("<I", body, bpos)[0]
                bpos += 4
                stats["norm_inputs"] += in_cnt
                for _i in range(in_cnt):
                    outpoint_txids[body[bpos : bpos + 48]] += 1
                    bpos += 54
                stats["norm_input_txid_bytes"] += in_cnt * 48
                stats["norm_input_vout_bytes"] += in_cnt * 4
                stats["norm_input_authidx_bytes"] += in_cnt * 2
                out_cnt = struct.unpack_from("<I", body, bpos)[0]
                bpos += 4
                stats["norm_outputs"] += out_cnt
                for _o in range(out_cnt):
                    bpos += 8
                    owners[body[bpos : bpos + 48]] += 1
                    bpos += 48
                stats["norm_output_amount_bytes"] += out_cnt * 8
                stats["norm_output_owner_bytes"] += out_cnt * 48
                g_cnt = struct.unpack_from("<H", wit, 0)[0]
                stats["norm_wit_group_count_bytes"] += 2
                stats["auth_groups"] += g_cnt
                wpos = 2
                for _g in range(g_cnt):
                    pk = wit[wpos : wpos + 1312]
                    wpos += 1312
                    sig = wit[wpos : wpos + 2420]
                    wpos += 2420
                    pks[pk] += 1
                    total_sigs += 1
                    # ML-DSA-44 hint vector `h` sits in the last 84 bytes (omega + k = 80 + 4 = 84)
                    mldsa_sig_hint_tail_zero += sum(1 for b in sig[-84:] if b == 0)
                stats["norm_pk_bytes"] += g_cnt * 1312
                stats["norm_sig_bytes"] += g_cnt * 2420
            else:
                raise ValueError(f"Unknown tx kind {kind} at height {h}")
        if pos != len(raw):
            raise ValueError(f"Trailing bytes at height {h}: {pos} != {len(raw)}")

    bs_sorted = sorted(block_sizes)
    n = len(bs_sorted)
    return {
        "block_count": n,
        "total_raw_bytes": sum(bs_sorted),
        "size_min": bs_sorted[0] if n else 0,
        "size_p50": bs_sorted[n // 2] if n else 0,
        "size_p95": bs_sorted[int(n * 0.95)] if n else 0,
        "size_p99": bs_sorted[int(n * 0.99)] if n else 0,
        "size_max": bs_sorted[-1] if n else 0,
        "size_mean": round(sum(bs_sorted) / n, 3) if n else 0.0,
        "field_bytes": dict(sorted(stats.items())),
        "normal_tx_blocks": normal_tx_blocks,
        "normal_tx_height_min": min(normal_tx_heights) if normal_tx_heights else None,
        "normal_tx_height_max": max(normal_tx_heights) if normal_tx_heights else None,
        "tx_counts_hist": {str(k): v for k, v in sorted(tx_counts_hist.items())},
        "redundancy": {
            "unique_versions": len(versions),
            "unique_chain_ids": len(chain_ids),
            "unique_targets": len(targets),
            "unique_owners": len(owners),
            "total_owner_refs": sum(owners.values()),
            "top_owners": [{"prefix": k.hex()[:12], "count": v} for k, v in owners.most_common(10)],
            "unique_public_keys": len(pks),
            "total_pk_refs": sum(pks.values()),
            "unique_input_txids": len(outpoint_txids),
            "total_input_txid_refs": sum(outpoint_txids.values()),
            "cb_ver_matches_hdr": cb_ver_matches,
            "cb_chain_matches_hdr": cb_chain_matches,
            "cb_height_matches_hdr": cb_height_matches,
            "cb_parent_matches_hdr": cb_parent_matches,
            "cb_extra_nonce_zero": cb_extra_nonce_zero,
            "cb_claimed_fee_nonzero": cb_claimed_fee_nonzero,
            "mldsa_sig_hint_tail_zero_bytes": mldsa_sig_hint_tail_zero,
            "mldsa_sig_hint_tail_total_bytes": total_sigs * 84,
        },
    }


def measure_vacuum_and_backup_peak(copy_db: Path, scratch_dir: Path) -> dict:
    """Measure SQLite VACUUM compact size and peak temporary space on the SCRATCH COPY ONLY."""
    vac_db = scratch_dir / "pilot_vacuumed.db"
    if vac_db.exists():
        vac_db.unlink()
    con = sqlite3.connect(copy_db.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        before_bytes = copy_db.stat().st_size
        # VACUUM INTO creates a fresh defragmented copy (peak temp = copy_db + vac_db).
        con.execute(f"VACUUM INTO '{vac_db.as_posix()}'")
    finally:
        con.close()
    after_bytes = vac_db.stat().st_size

    # Also measure SQLite backup-v2 style copy
    bkp_db = scratch_dir / "pilot_backup.db"
    online_backup_ro(copy_db, bkp_db)
    bkp_bytes = bkp_db.stat().st_size

    return {
        "source_copy_bytes": before_bytes,
        "vacuumed_bytes": after_bytes,
        "backup_bytes": bkp_bytes,
        "peak_temp_vacuum_into_bytes": before_bytes + after_bytes,
        "peak_temp_backup_bytes": before_bytes + bkp_bytes,
        "vacuum_reclaimed_bytes": before_bytes - after_bytes,
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pilot-db", type=Path, default=DEFAULT_PILOT_DB)
    parser.add_argument("--pre-start-db", type=Path, default=DEFAULT_PRE_START_DB)
    parser.add_argument("--devnet-db", type=Path, default=DEFAULT_DEVNET_DB)
    parser.add_argument("--scratch", type=Path, default=DEFAULT_SCRATCH)
    parser.add_argument("--out-dir", type=Path, default=DEFAULT_OUT_DIR)
    args = parser.parse_args()

    args.scratch.mkdir(parents=True, exist_ok=True)
    args.out_dir.mkdir(parents=True, exist_ok=True)

    # Refuse if output/scratch overlaps source live directories
    for src in (args.pilot_db, args.pre_start_db, args.devnet_db):
        src_parent = src.resolve().parent
        for dst in (args.scratch.resolve(), args.out_dir.resolve()):
            if dst == src_parent or src_parent in dst.parents:
                raise SystemExit(f"REFUSING overlapping path: {dst} inside {src_parent}")

    # 1. Consistent online backup copy of live pilot chain.db
    copy_db = args.scratch / "pilot_consistent_copy.db"
    online_backup_ro(args.pilot_db, copy_db)

    # 2. Run scripts/measure-archive.py on the consistent copy
    proc = subprocess.run(
        [sys.executable, str(REPO_ROOT / "scripts" / "measure-archive.py"), str(copy_db)],
        capture_output=True,
        text=True,
        check=True,
    )
    repro = json.loads(proc.stdout)
    ref = json.loads(REFERENCE_SIZE_JSON.read_text(encoding="utf-8"))

    # Also collect live pilot file sizes (db + wal + shm) read-only without modifying them
    pilot_files = {
        "chain_db": file_stat_or_zero(args.pilot_db),
        "chain_db_wal": file_stat_or_zero(Path(str(args.pilot_db) + "-wal")),
        "chain_db_shm": file_stat_or_zero(Path(str(args.pilot_db) + "-shm")),
    }
    pilot_total_logical = sum(v["logical"] for v in pilot_files.values())
    pilot_total_cluster = sum(v["cluster_alloc"] for v in pilot_files.values())

    pre_start_files = {}
    if args.pre_start_db.exists():
        pre_start_files = {
            "pre_start_db": file_stat_or_zero(args.pre_start_db),
            "pre_start_wal": file_stat_or_zero(Path(str(args.pre_start_db) + "-wal")),
            "pre_start_shm": file_stat_or_zero(Path(str(args.pre_start_db) + "-shm")),
        }

    devnet_files = {}
    devnet_meta = None
    if args.devnet_db.exists():
        devnet_files = {
            "chain_db": file_stat_or_zero(args.devnet_db),
            "chain_db_wal": file_stat_or_zero(Path(str(args.devnet_db) + "-wal")),
            "chain_db_shm": file_stat_or_zero(Path(str(args.devnet_db) + "-shm")),
        }
        dcon = sqlite3.connect(args.devnet_db.resolve().as_uri() + "?mode=ro", uri=True)
        try:
            dm = dcon.execute(
                "SELECT active_height, hex(active_tip_id), (SELECT COUNT(*) FROM headers), (SELECT COUNT(*) FROM blocks) FROM meta"
            ).fetchone()
            devnet_meta = {"height": dm[0], "tip_prefix": dm[1][:16].lower(), "headers": dm[2], "blocks": dm[3]}
        finally:
            dcon.close()

    repro_report = {
        "measured_at_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "python_version": sys.version,
        "sqlite_version": sqlite3.sqlite_version,
        "source_db_path": str(args.pilot_db),
        "consistent_copy_sha256": sha256_file(copy_db),
        "measure_archive_on_copy": repro,
        "reference_phase_8_9_3_size_json": ref,
        "matches_reference_tip_and_codecs": (
            repro["height"] == ref["height"]
            and repro["tip"] == ref["tip"]
            and repro["blocks"] == ref["blocks"]
            and repro["bytes"] == ref["bytes"]
        ),
        "db_file_delta_copy_vs_ref": repro["db_file"] - ref["db_file"],
        "scope_explanation": (
            "scripts/measure-archive.py reports only db_file.stat().st_size for the main .db file. "
            "On the live pilot directory, chain.db-wal and chain.db-shm add extra bytes, and SQLite's "
            "online backup into a DELETE-journal copy merges active WAL pages (and drops unused space), "
            "explaining any small delta versus ref size.json."
        ),
        "live_pilot_files": pilot_files,
        "live_pilot_total_logical_bytes": pilot_total_logical,
        "live_pilot_total_ntfs_alloc_bytes": pilot_total_cluster,
        "pre_start_files": pre_start_files,
        "devnet_files": devnet_files,
        "devnet_meta": devnet_meta,
    }

    # 3. SQLite B-tree anatomy on consistent copy
    btrees = measure_sqlite_btrees(copy_db)
    categories = categorize_sqlite_objects(btrees)

    # Also measure raw logical row payload sum for non-block tables from SQLite directly
    con = sqlite3.connect(copy_db.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        active_rows = con.execute(
            "SELECT a.height, a.block_id, b.raw_block "
            "FROM active_chain a JOIN blocks b USING(block_id) ORDER BY a.height"
        ).fetchall()
        side_rows = con.execute(
            "SELECT b.height, b.block_id, b.raw_block "
            "FROM blocks b LEFT JOIN active_chain a ON a.block_id = b.block_id "
            "WHERE a.block_id IS NULL AND b.raw_block IS NOT NULL ORDER BY b.height, b.block_id"
        ).fetchall()
        table_counts = {
            t: con.execute(f"SELECT COUNT(*) FROM {t}").fetchone()[0]
            for t in ("meta", "utxo", "headers", "active_chain", "blocks", "undo_blocks", "undo_ops", "owner_utxos")
        }
        pruned_count = con.execute("SELECT COUNT(*) FROM blocks WHERE pruned = 1").fetchone()[0]
        header_only_side = con.execute(
            "SELECT COUNT(*) FROM headers h LEFT JOIN blocks b ON b.block_id = h.block_id WHERE b.block_id IS NULL"
        ).fetchone()[0]
    finally:
        con.close()

    # 4. Decompose active & side-branch wire bytes
    active_decomp = decompose_wire_blocks(active_rows)
    side_decomp = decompose_wire_blocks(side_rows) if side_rows else {"block_count": 0, "total_raw_bytes": 0}

    # 5. Measure peak temp space for VACUUM / backup
    temp_peak = measure_vacuum_and_backup_peak(copy_db, args.scratch)

    # 6. Quick split check: heights 0..=15000 (calibration) vs 15001..=20014 (held-out)
    calib_raw = sum(len(r[2]) for r in active_rows if r[0] <= 15000)
    held_raw = sum(len(r[2]) for r in active_rows if r[0] > 15000)

    # Check exact zstd group128 byte total on copy
    zstd_sanity_raw = sum(len(r[2]) for r in active_rows)
    zstd_sanity_single = sum(len(zstd.compress(r[2], level=1)) for r in active_rows)

    breakdown = {
        "measured_at_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
        "table_counts": table_counts,
        "pruned_blocks": pruned_count,
        "header_only_side_branches": header_only_side,
        "side_branch_blocks_with_body": len(side_rows),
        "sqlite_btrees": btrees,
        "sqlite_category_allocated_bytes": categories,
        "active_wire_decomposition": active_decomp,
        "side_branch_wire_decomposition": side_decomp,
        "calibration_0_15000_raw_bytes": calib_raw,
        "heldout_15001_20014_raw_bytes": held_raw,
        "zstd_sanity": {"raw": zstd_sanity_raw, "per_block_zstd1": zstd_sanity_single},
        "temp_space_and_vacuum": temp_peak,
        "ntfs_cluster_size_bytes": CLUSTER_SIZE,
    }

    (args.out_dir / "pilot_repro.json").write_text(json.dumps(repro_report, indent=2), encoding="utf-8")
    (args.out_dir / "pilot_breakdown.json").write_text(json.dumps(breakdown, indent=2), encoding="utf-8")
    print(json.dumps({
        "matches_reference": repro_report["matches_reference_tip_and_codecs"],
        "copy_db_file": repro["db_file"],
        "ref_db_file": ref["db_file"],
        "live_pilot_total_logical": pilot_total_logical,
        "live_pilot_total_ntfs_alloc": pilot_total_cluster,
        "vacuumed_bytes": temp_peak["vacuumed_bytes"],
        "active_raw_bytes": active_decomp["total_raw_bytes"],
        "side_raw_bytes": side_decomp["total_raw_bytes"],
        "categories": categories,
    }, indent=2))


if __name__ == "__main__":
    main()
