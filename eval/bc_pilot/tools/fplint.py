#!/usr/bin/env python3
"""Unpack pinned static musl fplint v0.8.0 into /tmp and exec it."""

from __future__ import annotations

import base64
import gzip
import os
import sys
from pathlib import Path

BIN_PATH = Path("/tmp/fplint-af4a2be")


def ensure_fplint() -> Path:
    if BIN_PATH.is_file() and os.access(BIN_PATH, os.X_OK):
        return BIN_PATH
    payload = (Path(__file__).resolve().parent / "fplint.gz.b64").read_text(encoding="ascii")
    raw = gzip.decompress(base64.b64decode(payload))
    tmp = BIN_PATH.with_name(f".fplint-af4a2be.{os.getpid()}.tmp")
    tmp.write_bytes(raw)
    tmp.chmod(0o755)
    os.replace(tmp, BIN_PATH)
    return BIN_PATH


def main() -> int:
    exe = ensure_fplint()
    os.execv(str(exe), [str(exe), *sys.argv[1:]])
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
