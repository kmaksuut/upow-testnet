"""U-PoW 1.0.3 regression tests for gateway, router, explorer accounting, wide u128 supply,
canonical hashrate normalization, relative difficulty, and reward countdown."""

import importlib.util
import pathlib
import sqlite3
import tempfile
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def run():
    gw = load_module("pilot_gw_103", REPO / "scripts" / "pilot-gateway.py")
    rt_mod = load_module("gw_router_103", REPO / "scripts" / "gateway_router.py")
    exp = load_module("explorer_103", REPO / "apps" / "explorer" / "server.py")

    # 1. Version parity
    assert gw.GATEWAY_VERSION == "1.0.3", gw.GATEWAY_VERSION
    assert exp.APP_VERSION == "1.0.3", exp.APP_VERSION

    # 2. Canonical hashrate normalizer (N1)
    live = exp.normalize_hashrate({"display_state": "live", "estimated_hps": 94.43, "source_health": "healthy"})
    assert live["display_state"] == "live" and live["estimated_hps"] == 94.43 and live["hashrate_hps"] == 94.43
    wrapped = exp.normalize_hashrate({"network_hashrate": {"display_state": "live", "estimated_hps": 12.5, "source_health": "healthy"}})
    assert wrapped["estimated_hps"] == 12.5
    for bad in [float("nan"), -1.0, float("inf"), None]:
        out = exp.normalize_hashrate({"display_state": "live", "estimated_hps": bad, "source_health": "healthy"})
        assert out["display_state"] == "unavailable" and out["estimated_hps"] is None, (bad, out)
    poisoned = exp.normalize_hashrate({"display_state": "live", "estimated_hps": 44, "source_health": "poisoned"})
    assert poisoned["display_state"] == "unavailable" and poisoned["estimated_hps"] is None
    assert exp.normalize_hashrate({"display_state": "no_recent_blocks", "estimated_hps": 99})["estimated_hps"] is None
    assert exp.normalize_hashrate({"display_state": "live", "estimated_hps": 0, "source_health": "healthy"})["estimated_hps"] == 0
    assert exp.normalize_hashrate({})["display_state"] == "unavailable"

    # 3. Relative difficulty (full-width POW_LIMIT / target)
    pow_limit_bytes = ((1 << 252) - 1).to_bytes(32, "big")
    half_bytes = (((1 << 252) - 1) >> 1).to_bytes(32, "big")
    assert exp.relative_difficulty_str(pow_limit_bytes) == "1.0000"
    assert exp.relative_difficulty_str(half_bytes).startswith("2.000")
    assert exp.relative_difficulty_str(b"\x00" * 32) is None

    # 4. Wide u128 supply counters > i64::MAX and JS safe integer
    minted_u128 = (1 << 80) + 7
    burned_u128 = (1 << 65) + 2
    with tempfile.TemporaryDirectory() as td:
        dbp = pathlib.Path(td) / "u128.db"
        con = sqlite3.connect(dbp)
        con.execute("CREATE TABLE meta (id INTEGER PRIMARY KEY, total_minted_u128 BLOB, total_burned_u128 BLOB, pruned_below_height INTEGER)")
        con.execute("INSERT INTO meta VALUES (1, ?, ?, 0)", (minted_u128.to_bytes(16, "big"), burned_u128.to_bytes(16, "big")))
        con.commit()
        got_m, got_b, got_p = exp.read_meta_u128(con)
        assert got_m == minted_u128 and got_b == burned_u128 and got_p == 0
        sv = exp.supply_view(got_m, got_b)
        assert sv["circulating_atomic"] == str(minted_u128 - burned_u128)
        assert sv["max_supply"] == "uncapped"
        con.close()

    # 5. Reward schedule & countdown boundaries
    r0 = exp.reward_info_for_height(0)
    assert r0["current_subsidy_upow"] == 0 and r0["next_reduction_height"] == 262981 and r0["remaining_blocks"] == 262981
    r_pre = exp.reward_info_for_height(262980)
    assert r_pre["remaining_blocks"] == 1 and r_pre["next_subsidy_upow"] == 700
    r_tail = exp.reward_info_for_height(1577881)
    assert r_tail["current_subsidy_upow"] == 100 and r_tail["next_reduction_height"] is None and r_tail["tail_active"] is True

    # 6. Retry-After propagation through gateway_router.py
    def fake_429(port, method, path, data=None, headers=None):
        if path == "/readyz":
            return 200, b'{"ready":true}', {}
        return 429, b'{"error":"work_capacity_full"}', {"Retry-After": "7"}

    rt = rt_mod.Router([2001, 2002], request=fake_429)
    code, body, hdrs = rt.forward("POST", "/api/work/lease", b"{}", {})
    assert code == 429 and hdrs.get("Retry-After") == "7"

    print("TEST_GATEWAY_103_OK")


if __name__ == "__main__":
    run()
