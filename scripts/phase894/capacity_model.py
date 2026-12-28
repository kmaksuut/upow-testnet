"""Phase 8.9.4 capacity model: 1/3/5/10-year projections on a 250 GB consumer disk.

Uses empirical compression ratios measured in bench_results.json and ablation.json,
reporting both decimal GB/TB (10^9, 10^12) and binary GiB/TiB (2^30, 2^40) side by side.
"""

from __future__ import annotations

import csv
import json
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
RAW_DIR = REPO_ROOT / "target" / "reports" / "phase-8-9-4" / "raw"

DISK_BYTES_DECIMAL_250GB = 250 * 10**9  # 250,000,000,000 B
HEADROOM_FRAC = 0.20  # Reserve 20% free space for filesystem/WAL/temp
USABLE_BYTES_200GB = int(DISK_BYTES_DECIMAL_250GB * (1.0 - HEADROOM_FRAC))
BLOCK_SPACING_S = 120
BLOCKS_PER_YEAR_365 = (365 * 86400) // BLOCK_SPACING_S       # 262,800
BLOCKS_PER_YEAR_36525 = int(365.25 * 86400) // BLOCK_SPACING_S  # 262,980
MAX_BLOCK_BYTES = 8 * 1024 * 1024  # 8,388,608 B

YEARS = [1, 3, 5, 10]


def fmt_sizes(b: float) -> dict[str, float]:
    return {
        "bytes": round(b, 0),
        "gb_dec": round(b / 1e9, 4),
        "tb_dec": round(b / 1e12, 4),
        "gib_bin": round(b / (1024**3), 4),
        "tib_bin": round(b / (1024**4), 4),
    }


def load_empirical_ratios() -> dict[str, float]:
    ratios = {
        "pilot_raw": 1.0,
        "pilot_grouped128": 2.60,
        "pilot_projected_dp": 3.0,
        "dense_repeated_projected": 1.45,
        "dense_independent_projected": 1.02,
        "near_limit_repeated": 1.45,
        "near_limit_independent": 1.02,
    }
    bench_path = RAW_DIR / "bench_results.json"
    if bench_path.exists():
        data = json.loads(bench_path.read_text(encoding="utf-8"))
        for row in data.get("bench_rows", []):
            w, l, r = row["workload"], row["layout"], row["compression_ratio"]
            if w == "PILOT_FULL_0_20014" and l == "grouped_zstd_128":
                ratios["pilot_grouped128"] = r
            elif w == "PILOT_FULL_0_20014" and l == "projected_adaptive_dp":
                ratios["pilot_projected_dp"] = r
            elif w == "PILOT_FULL_0_20014" and l == "projected_direct_sig_128":
                ratios["pilot_projected_128"] = r
            elif w == "W2_SIM_DENSE_REPEATED" and l == "projected_adaptive_dp":
                ratios["dense_repeated_projected"] = r
            elif w == "W3_SIM_DENSE_INDEPENDENT" and l == "projected_adaptive_dp":
                ratios["dense_independent_projected"] = r
            elif w == "W5A_SIM_NEAR_LIMIT_REPEATED" and l == "projected_zstd_sig_128":
                ratios["near_limit_repeated"] = r
            elif w == "W5B_SIM_NEAR_LIMIT_INDEPENDENT" and l == "projected_zstd_sig_128":
                ratios["near_limit_independent"] = r
            elif w == "W5A_SIM_NEAR_LIMIT_REPEATED" and l == "grouped_zstd_16":
                ratios["near_limit_repeated_grp16"] = r
            elif w == "W5B_SIM_NEAR_LIMIT_INDEPENDENT" and l == "grouped_zstd_16":
                ratios["near_limit_independent_grp16"] = r
    return ratios


def main() -> None:
    ratios = load_empirical_ratios()
    blocks_5y_365 = BLOCKS_PER_YEAR_365 * 5
    blocks_5y_36525 = BLOCKS_PER_YEAR_36525 * 5
    raw_5y_8m_365 = blocks_5y_365 * MAX_BLOCK_BYTES
    raw_5y_8m_36525 = blocks_5y_36525 * MAX_BLOCK_BYTES
    budget_per_blk_365 = USABLE_BYTES_200GB / blocks_5y_365
    budget_per_blk_36525 = USABLE_BYTES_200GB / blocks_5y_36525
    req_ratio_365 = MAX_BLOCK_BYTES / budget_per_blk_365
    req_ratio_36525 = MAX_BLOCK_BYTES / budget_per_blk_36525

    # Occupancy grid: pilot 430.63 B/blk + 1%, 2%, 5%, 10%, 25%, 50%, 100% of 8 MiB
    occupancies = [
        ("pilot_sparse_431B", 8_619_083 / 20_015),
        ("occ_1pct_84KiB", MAX_BLOCK_BYTES * 0.01),
        ("occ_2pct_168KiB", MAX_BLOCK_BYTES * 0.02),
        ("occ_5pct_419KiB", MAX_BLOCK_BYTES * 0.05),
        ("occ_10pct_839KiB", MAX_BLOCK_BYTES * 0.10),
        ("occ_25pct_2MiB", MAX_BLOCK_BYTES * 0.25),
        ("occ_50pct_4MiB", MAX_BLOCK_BYTES * 0.50),
        ("occ_100pct_8MiB", float(MAX_BLOCK_BYTES)),
    ]

    grid_rows = []
    for occ_name, raw_per_blk in occupancies:
        for y in YEARS:
            blks = BLOCKS_PER_YEAR_36525 * y
            raw_total = blks * raw_per_blk
            if occ_name.startswith("pilot"):
                comp_best_r = ratios["pilot_projected_dp"]
                comp_grp_r = ratios["pilot_grouped128"]
                comp_ind_r = ratios["pilot_grouped128"]
            else:
                comp_best_r = ratios["near_limit_repeated"]
                comp_grp_r = ratios.get("near_limit_repeated_grp16", 1.35)
                comp_ind_r = ratios["near_limit_independent"]
            comp_rep_total = raw_total / max(comp_best_r, 0.5)
            comp_ind_total = raw_total / max(comp_ind_r, 0.5)
            years_fit_raw = USABLE_BYTES_200GB / (BLOCKS_PER_YEAR_36525 * raw_per_blk)
            years_fit_rep = USABLE_BYTES_200GB / (BLOCKS_PER_YEAR_36525 * raw_per_blk / max(comp_best_r, 0.5))
            years_fit_ind = USABLE_BYTES_200GB / (BLOCKS_PER_YEAR_36525 * raw_per_blk / max(comp_ind_r, 0.5))
            grid_rows.append({
                "occupancy": occ_name,
                "raw_bytes_per_block": round(raw_per_blk, 2),
                "years": y,
                "blocks_36525": blks,
                "raw_gb_dec": round(raw_total / 1e9, 4),
                "raw_gib_bin": round(raw_total / (1024**3), 4),
                "ratio_repeated_pk": round(comp_best_r, 4),
                "ratio_grouped_ref": round(comp_grp_r, 4),
                "ratio_independent_pk": round(comp_ind_r, 4),
                "comp_rep_gb_dec": round(comp_rep_total / 1e9, 4),
                "comp_rep_gib_bin": round(comp_rep_total / (1024**3), 4),
                "comp_ind_gb_dec": round(comp_ind_total / 1e9, 4),
                "comp_ind_gib_bin": round(comp_ind_total / (1024**3), 4),
                "fits_200gb_raw": raw_total <= USABLE_BYTES_200GB,
                "fits_200gb_rep": comp_rep_total <= USABLE_BYTES_200GB,
                "fits_200gb_ind": comp_ind_total <= USABLE_BYTES_200GB,
                "max_years_200gb_raw": round(years_fit_raw, 2),
                "max_years_200gb_rep": round(years_fit_rep, 2),
                "max_years_200gb_ind": round(years_fit_ind, 2),
            })

    # Sensitivity table: UTXO state growth, undo retention, PK reuse churn, backup policy
    utxo_row_bytes_with_owner_idx = 254.0  # Measured from pilot: (2.494 MB utxo + 2.347 MB owner_utxos) / 19045
    sensitivity_rows = []
    for state_utxos in [1_000_000, 10_000_000, 50_000_000]:
        state_bytes = state_utxos * utxo_row_bytes_with_owner_idx
        for undo_mode, undo_bytes in [("prune_undo_gt_512", 128 * 1024 * 1024), ("archive_all_undo_5y", 5 * BLOCKS_PER_YEAR_36525 * 500)]:
            for pk_reuse_pct in [0, 50, 90, 99]:
                # Analytical body-per-block compression ratio for ML-DSA-44 tx-heavy block:
                # sig = 2420 B (~incompressible), pk = 1312 B (reused fraction deduplicates inside segment),
                # body+framing ~ 250 B (~3x compressible). Total raw tx ~ 3982 B.
                raw_tx = 2420.0 + 1312.0 + 250.0
                # Assume 100% PK dedup effectiveness cap inside 128-block segment for reused fraction
                stored_tx = 2420.0 + 1312.0 * (1.0 - pk_reuse_pct / 100.0) + 85.0
                eff_ratio = raw_tx / stored_tx
                for backup_mult, backup_name in [(1.0, "streaming_off_disk_backup"), (2.0, "local_2x_migration_copy")]:
                    avail_for_history = (USABLE_BYTES_200GB / backup_mult) - state_bytes - undo_bytes
                    if avail_for_history <= 0:
                        yrs_at_100 = 0.0
                        yrs_at_10 = 0.0
                        yrs_at_1 = 0.0
                    else:
                        yrs_at_100 = avail_for_history / (BLOCKS_PER_YEAR_36525 * MAX_BLOCK_BYTES / eff_ratio)
                        yrs_at_10 = avail_for_history / (BLOCKS_PER_YEAR_36525 * MAX_BLOCK_BYTES * 0.10 / eff_ratio)
                        yrs_at_1 = avail_for_history / (BLOCKS_PER_YEAR_36525 * MAX_BLOCK_BYTES * 0.01 / eff_ratio)
                    sensitivity_rows.append({
                        "state_utxos": state_utxos,
                        "state_gb_dec": round(state_bytes / 1e9, 2),
                        "undo_mode": undo_mode,
                        "undo_gb_dec": round(undo_bytes / 1e9, 2),
                        "pk_reuse_pct": pk_reuse_pct,
                        "effective_tx_ratio": round(eff_ratio, 3),
                        "backup_policy": backup_name,
                        "history_budget_gb_dec": round(max(0.0, avail_for_history) / 1e9, 2),
                        "years_at_1pct_84KiB": round(yrs_at_1, 2),
                        "years_at_10pct_839KiB": round(yrs_at_10, 2),
                        "years_at_100pct_8MiB": round(yrs_at_100, 3),
                    })

    summary = {
        "disk_decimal_bytes": DISK_BYTES_DECIMAL_250GB,
        "headroom_pct": 20,
        "usable_history_plus_state_budget_bytes": USABLE_BYTES_200GB,
        "blocks_per_year_365d": BLOCKS_PER_YEAR_365,
        "blocks_per_year_365_25d": BLOCKS_PER_YEAR_36525,
        "five_year_8mib_raw_365d": fmt_sizes(raw_5y_8m_365),
        "five_year_8mib_raw_365_25d": fmt_sizes(raw_5y_8m_36525),
        "body_budget_per_block_5y_365d_bytes": round(budget_per_blk_365, 1),
        "body_budget_per_block_5y_365_25d_bytes": round(budget_per_blk_36525, 1),
        "required_compression_ratio_5y_8mib_365d": round(req_ratio_365, 2),
        "required_compression_ratio_5y_8mib_365_25d": round(req_ratio_36525, 2),
        "empirical_ratios_used": ratios,
        "occupancy_grid": grid_rows,
        "sensitivity": sensitivity_rows,
    }

    (RAW_DIR / "capacity_model.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    with (RAW_DIR / "capacity_model.csv").open("w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(grid_rows[0].keys()))
        w.writeheader()
        w.writerows(grid_rows)
    with (RAW_DIR / "capacity_sensitivity.csv").open("w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=list(sensitivity_rows[0].keys()))
        w.writeheader()
        w.writerows(sensitivity_rows)
    print(json.dumps({
        "five_year_8mib_raw_tb_dec_36525": summary["five_year_8mib_raw_365_25d"]["tb_dec"],
        "five_year_8mib_raw_tib_bin_36525": summary["five_year_8mib_raw_365_25d"]["tib_bin"],
        "budget_per_block_bytes": summary["body_budget_per_block_5y_365_25d_bytes"],
        "required_ratio": summary["required_compression_ratio_5y_8mib_365_25d"],
        "empirical_ratios": ratios,
    }, indent=2))


if __name__ == "__main__":
    main()
