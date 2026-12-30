#!/usr/bin/env python3
"""Backward-compatible wrapper for canonical `scripts/upow-gateway.py`.

Preserves existing CLI paths, module imports, and monkeypatch targets during the
transition from `pilot-gateway.py` to `upow-gateway.py`.
"""
from pathlib import Path

_CANONICAL = Path(__file__).resolve().with_name("upow-gateway.py")
_SOURCE = _CANONICAL.read_text(encoding="utf-8")
exec(compile(_SOURCE, str(_CANONICAL), "exec"), globals())
