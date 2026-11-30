#!/usr/bin/env sh
# Run from the Cargo project root. The first failed gate determines the exit status.
set -eu
fplint
fplint verify
cargo test
