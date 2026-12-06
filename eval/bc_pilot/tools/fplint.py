#!/usr/bin/env python3
"""Unpack pinned static musl fplint v0.9.1 into /tmp and exec it."""

from __future__ import annotations

import base64
import gzip
import hashlib
import os
import sys
from pathlib import Path


def ensure_fplint() -> Path:
    payload_bytes = (Path(__file__).resolve().parent / "fplint.gz.b64").read_bytes()
    digest = hashlib.sha256(payload_bytes).hexdigest()[:12]
    bin_path = Path(f"/tmp/fplint-{digest}")
    if bin_path.is_file() and os.access(bin_path, os.X_OK):
        return bin_path
    raw = gzip.decompress(base64.b64decode(payload_bytes))
    tmp = bin_path.with_name(f".fplint-{digest}.{os.getpid()}.tmp")
    tmp.write_bytes(raw)
    tmp.chmod(0o755)
    os.replace(tmp, bin_path)
    return bin_path


def main() -> int:
    exe = ensure_fplint()
    os.execv(str(exe), [str(exe), *sys.argv[1:]])
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
