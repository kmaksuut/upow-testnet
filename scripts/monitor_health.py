"""Read-only health-poll monitor for U-PoW endpoints (LIVE01, LIVE02).

Compares one or two independent status/dashboard endpoints without writing to
nodes, sending external alerts, or leaking tokens/IPs in output.

Exit codes:
  0  Healthy (or single-source healthy with comparison_unavailable)
  1  Unhealthy / degraded (outage, tip mismatch, stale tip, large gap, no peers, network mismatch)
  2  Configuration error
"""

from __future__ import annotations

import argparse
import ipaddress
import json
import re
import sys
import time
from pathlib import Path
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

SCHEMA_VERSION = "1.0"
DEFAULT_STALE_SECONDS = 600
DEFAULT_MAX_GAP_SECONDS = 1800

_TOKEN_RE = re.compile(
    r"(?i)(bearer\s+)[a-z0-9._\-~+/=]+|"
    r"((?:token|key|secret|password|auth)=)[^&\s\"']+"
)
_IPV4_RE = re.compile(r"\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b")
_IPV6_RE = re.compile(r"\b(?:[0-9a-fA-F]{1,4}:){2,7}[0-9a-fA-F]{1,4}\b")


def redact_text(value: str) -> str:
    """Redact bearer tokens, query secrets, and IP addresses from logs/reports."""
    out = _TOKEN_RE.sub(lambda m: (m.group(1) or m.group(2)) + "<redacted>", value)

    def _mask_ip(match: re.Match[str]) -> str:
        raw = match.group(0)
        host = raw.rsplit(":", 1)[0] if raw.count(":") == 1 and "." in raw else raw
        try:
            ipaddress.ip_address(host)
            return "<redacted-ip>"
        except ValueError:
            return raw

    out = _IPV4_RE.sub(_mask_ip, out)
    out = _IPV6_RE.sub("<redacted-ip>", out)
    return out


def redact_url(url: str) -> str:
    """Return a redacted endpoint label safe for operator logs."""
    try:
        parts = urlsplit(url)
    except ValueError:
        return "<invalid-url>"
    host = parts.hostname or "unknown"
    try:
        ipaddress.ip_address(host)
        host = "<redacted-ip>"
    except ValueError:
        pass
    port = f":{parts.port}" if parts.port else ""
    path = parts.path or "/"
    return f"{parts.scheme}://{host}{port}{path}"


def redact_obj(obj: Any) -> Any:
    if isinstance(obj, str):
        return redact_text(obj)
    if isinstance(obj, list):
        return [redact_obj(x) for x in obj]
    if isinstance(obj, dict):
        out: dict[str, Any] = {}
        for k, v in obj.items():
            kl = k.lower()
            if kl in {"token", "authorization", "secret", "password", "api_key"}:
                out[k] = "<redacted>"
            else:
                out[k] = redact_obj(v)
        return out
    return obj


def _extract_tip(payload: dict[str, Any]) -> dict[str, Any]:
    """Normalize height, block_id, timestamp, work, and network from /api/dashboard or /api/status."""
    active = payload.get("active") if isinstance(payload.get("active"), dict) else {}
    active_tip = payload.get("active_tip") if isinstance(payload.get("active_tip"), dict) else {}

    height = active.get("height")
    if height is None:
        height = active_tip.get("height")
    if height is None:
        height = payload.get("active_height")
    if height is None:
        height = payload.get("height")

    block_id = active.get("block_id") or active_tip.get("id") or payload.get("active_tip_id")
    tip_time = active.get("time") or active_tip.get("timestamp")
    work = active.get("work") or active_tip.get("cum_work")

    blocks = payload.get("blocks") if isinstance(payload.get("blocks"), list) else []
    max_gap: dict[str, Any] | None = None
    valid_blocks = [
        b for b in blocks
        if isinstance(b, dict) and isinstance(b.get("height"), int) and isinstance(b.get("time"), (int, float))
    ]
    valid_blocks.sort(key=lambda b: b["height"])
    for prev_b, cur_b in zip(valid_blocks, valid_blocks[1:]):
        if cur_b["height"] == prev_b["height"] + 1:
            gap = int(cur_b["time"] - prev_b["time"])
            if max_gap is None or gap > max_gap["gap_seconds"]:
                max_gap = {
                    "from_height": prev_b["height"],
                    "to_height": cur_b["height"],
                    "gap_seconds": gap,
                }

    peer_count = payload.get("peers")
    if peer_count is None:
        peer_count = payload.get("peer_count")

    return {
        "network": payload.get("network"),
        "chain_id": payload.get("chain_id"),
        "genesis_id": payload.get("genesis_id"),
        "height": int(height) if isinstance(height, int) and not isinstance(height, bool) else None,
        "block_id": str(block_id) if block_id else None,
        "tip_time": int(tip_time) if isinstance(tip_time, (int, float)) and not isinstance(tip_time, bool) else None,
        "work": str(work) if work else None,
        "peer_count": int(peer_count) if isinstance(peer_count, int) and not isinstance(peer_count, bool) else None,
        "sync_stage": payload.get("sync_stage"),
        "max_block_gap": max_gap,
        "observed_at": payload.get("updated") or payload.get("observed_at_unix"),
    }


def fetch_snapshot(url: str, timeout: float = 5.0) -> dict[str, Any]:
    """Perform a single read-only GET request and parse JSON safely."""
    label = redact_url(url)
    req = Request(url, headers={"Accept": "application/json", "User-Agent": "upow-health-monitor/1.0"})
    started = time.time()
    try:
        with urlopen(req, timeout=timeout) as resp:
            status = getattr(resp, "status", 200)
            raw = resp.read(2 * 1024 * 1024)
            if status != 200:
                return {"ok": False, "source": label, "status": status, "error": f"HTTP {status}"}
            data = json.loads(raw.decode("utf-8"))
            if not isinstance(data, dict):
                return {"ok": False, "source": label, "status": status, "error": "expected_json_object"}
            return {
                "ok": True,
                "source": label,
                "status": status,
                "latency_ms": round((time.time() - started) * 1000, 1),
                "tip": _extract_tip(data),
            }
    except HTTPError as err:
        return {"ok": False, "source": label, "status": err.code, "error": f"HTTP {err.code}"}
    except (URLError, TimeoutError, OSError, UnicodeDecodeError, json.JSONDecodeError) as err:
        return {"ok": False, "source": label, "status": None, "error": redact_text(str(err))}


def evaluate_health(
    primary: dict[str, Any],
    secondary: dict[str, Any] | None = None,
    *,
    now_unix: int | None = None,
    expected_network: str = "UPOW-TESTNET-2",
    stale_seconds: int = DEFAULT_STALE_SECONDS,
    max_gap_seconds: int = DEFAULT_MAX_GAP_SECONDS,
    max_height_lag: int = 3,
    next_check_seconds: int = 60,
) -> dict[str, Any]:
    """Evaluate health across one or two fetched snapshots."""
    now = int(time.time()) if now_unix is None else int(now_unix)
    alerts: list[dict[str, str]] = []

    def add_alert(code: str, severity: str, message: str) -> None:
        alerts.append({"code": code, "severity": severity, "message": redact_text(message)})

    if not primary.get("ok"):
        add_alert("primary_outage", "critical", f"Primary endpoint unavailable: {primary.get('error', 'unknown')}")

    p_tip = primary.get("tip") if primary.get("ok") else None
    s_tip = secondary.get("tip") if (secondary is not None and secondary.get("ok")) else None

    if p_tip:
        if p_tip.get("network") and p_tip["network"] != expected_network:
            add_alert(
                "network_mismatch",
                "critical",
                f"Primary network '{p_tip['network']}' does not match expected '{expected_network}'.",
            )
        if p_tip.get("tip_time") is not None:
            age = max(0, now - p_tip["tip_time"])
            if age > stale_seconds:
                add_alert(
                    "stale_tip",
                    "warning",
                    f"Primary tip age {age}s exceeds threshold {stale_seconds}s.",
                )
        gap = p_tip.get("max_block_gap")
        if gap and gap["gap_seconds"] > max_gap_seconds:
            add_alert(
                "stale_block_gap",
                "warning",
                f"Block interval gap {gap['gap_seconds']}s between #{gap['from_height']} and #{gap['to_height']} exceeds {max_gap_seconds}s.",
            )
        if p_tip.get("peer_count") == 0:
            add_alert("no_peers", "warning", "Primary endpoint reports 0 connected peers.")

    # Cross-source comparison (LIVE02: never report same_tip=false when second source is absent)
    same_tip: bool | None = None
    comparison_state = "comparison_unavailable"
    independent_comparison = False

    if secondary is None:
        comparison_state = "comparison_unavailable"
        same_tip = None
    elif not secondary.get("ok"):
        comparison_state = "comparison_unavailable"
        same_tip = None
        add_alert("secondary_outage", "warning", f"Secondary endpoint unavailable: {secondary.get('error', 'unknown')}")
    elif p_tip and s_tip:
        independent_comparison = primary.get("source") != secondary.get("source")
        if p_tip.get("network") and s_tip.get("network") and p_tip["network"] != s_tip["network"]:
            same_tip = False
            comparison_state = "network_mismatch"
            add_alert("cross_network_mismatch", "critical", "Primary and secondary report different networks.")
        elif p_tip.get("chain_id") and s_tip.get("chain_id") and p_tip["chain_id"] != s_tip["chain_id"]:
            same_tip = False
            comparison_state = "chain_id_mismatch"
            add_alert("chain_id_mismatch", "critical", "Primary and secondary report different chain IDs.")
        elif p_tip.get("genesis_id") and s_tip.get("genesis_id") and p_tip["genesis_id"] != s_tip["genesis_id"]:
            same_tip = False
            comparison_state = "genesis_mismatch"
            add_alert("genesis_mismatch", "critical", "Primary and secondary report different genesis IDs.")
        elif p_tip.get("height") is None or s_tip.get("height") is None:
            same_tip = None
            comparison_state = "comparison_unavailable"
        elif p_tip["height"] == s_tip["height"]:
            if p_tip.get("block_id") and s_tip.get("block_id") and p_tip["block_id"] != s_tip["block_id"]:
                same_tip = False
                comparison_state = "tip_mismatch"
                add_alert(
                    "tip_mismatch",
                    "critical",
                    f"Tip mismatch at height {p_tip['height']}: sources report different block IDs.",
                )
            elif p_tip.get("work") and s_tip.get("work") and p_tip["work"] != s_tip["work"]:
                same_tip = False
                comparison_state = "work_mismatch"
                add_alert(
                    "work_mismatch",
                    "critical",
                    f"Cumulative work mismatch at height {p_tip['height']}.",
                )
            elif p_tip.get("block_id") and s_tip.get("block_id"):
                same_tip = True
                comparison_state = "agreed"
            else:
                same_tip = None
                comparison_state = "comparison_unavailable"
        else:
            delta = abs(p_tip["height"] - s_tip["height"])
            if delta > max_height_lag:
                same_tip = False
                comparison_state = "height_lag"
                add_alert(
                    "height_lag",
                    "warning",
                    f"Height difference of {delta} blocks between primary ({p_tip['height']}) and secondary ({s_tip['height']}).",
                )
            else:
                same_tip = None
                comparison_state = "tip_advancing"

    healthy = not any(a["severity"] in {"critical", "warning"} for a in alerts)
    status = "healthy" if healthy else ("critical" if any(a["severity"] == "critical" for a in alerts) else "degraded")
    tip_age = (now - p_tip["tip_time"]) if (p_tip and p_tip.get("tip_time") is not None) else None

    return redact_obj({
        "schema_version": SCHEMA_VERSION,
        "checked_at_unix": now,
        "next_check_seconds": next_check_seconds,
        "status": status,
        "healthy": healthy,
        "expected_network": expected_network,
        "source_count": (1 if primary.get("ok") else 0) + (1 if secondary and secondary.get("ok") else 0),
        "independent_comparison": independent_comparison,
        "same_tip": same_tip,
        "comparison_state": comparison_state,
        "primary": primary,
        "secondary": secondary,
        "tip_age_seconds": tip_age,
        "alerts": alerts,
    })


def update_alert_state(state_path: Path, report: dict[str, Any]) -> dict[str, Any]:
    """Deduplicate active alerts and record state transitions locally (never sends external alerts)."""
    previous: dict[str, Any] = {"active_codes": [], "last_healthy_unix": None}
    if state_path.is_file():
        try:
            loaded = json.loads(state_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                previous = loaded
        except (OSError, json.JSONDecodeError):
            pass

    prev_codes = set(previous.get("active_codes") or [])
    cur_codes = {a["code"] for a in report.get("alerts") or []}
    opened = sorted(cur_codes - prev_codes)
    cleared = sorted(prev_codes - cur_codes)
    last_healthy = report["checked_at_unix"] if report["healthy"] else previous.get("last_healthy_unix")

    new_state = {
        "active_codes": sorted(cur_codes),
        "last_checked_unix": report["checked_at_unix"],
        "last_healthy_unix": last_healthy,
    }
    state_path.parent.mkdir(parents=True, exist_ok=True)
    state_path.write_text(json.dumps(new_state, indent=2) + "\n", encoding="utf-8")

    report["transitions"] = {
        "opened": opened,
        "cleared": cleared,
        "active_deduped": sorted(cur_codes),
        "last_healthy_unix": last_healthy,
    }
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Read-only U-PoW endpoint health monitor")
    parser.add_argument("--primary", required=True, help="Primary status/dashboard URL")
    parser.add_argument("--secondary", default=None, help="Optional independent secondary status/dashboard URL")
    parser.add_argument("--network", default="UPOW-TESTNET-2", help="Expected network name")
    parser.add_argument("--stale-seconds", type=int, default=DEFAULT_STALE_SECONDS)
    parser.add_argument("--max-gap-seconds", type=int, default=DEFAULT_MAX_GAP_SECONDS)
    parser.add_argument("--max-height-lag", type=int, default=3)
    parser.add_argument("--timeout", type=float, default=5.0)
    parser.add_argument("--state-file", type=Path, default=None, help="Optional JSON file for alert deduplication")
    parser.add_argument("--json", action="store_true", help="Print JSON output")
    args = parser.parse_args(argv)

    for candidate in (args.primary, args.secondary):
        if candidate is None:
            continue
        parsed = urlsplit(candidate)
        if parsed.scheme not in {"http", "https"} or not parsed.netloc:
            print("ERROR: endpoint URLs must use http:// or https://", file=sys.stderr)
            return 2

    primary = fetch_snapshot(args.primary, timeout=args.timeout)
    secondary = fetch_snapshot(args.secondary, timeout=args.timeout) if args.secondary else None
    report = evaluate_health(
        primary,
        secondary,
        expected_network=args.network,
        stale_seconds=args.stale_seconds,
        max_gap_seconds=args.max_gap_seconds,
        max_height_lag=args.max_height_lag,
    )
    if args.state_file is not None:
        report = update_alert_state(args.state_file, report)

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(
            f"status={report['status']} healthy={report['healthy']} "
            f"source_count={report['source_count']} "
            f"same_tip={report['same_tip']} comparison_state={report['comparison_state']}"
        )
        for alert in report["alerts"]:
            print(f"[{alert['severity'].upper()}] {alert['code']}: {alert['message']}")

    return 0 if report["healthy"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
