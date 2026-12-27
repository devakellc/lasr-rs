#!/usr/bin/env bash
# The memory and the time of two writers of FlatGeobuf files (OQ-4, docs/benchmarks.md,
# P5b-1): the `flatgeobuf` crate and that of lasrust-io, for POINTS points, 10 million by
# default. The files go to a new directory in DIRECTORY, which needs 4 GB and is not to be
# in memory, and are removed; the crate also takes 2 GB in $TMPDIR.
#
#   spikes/flatgeobuf/run.sh DIRECTORY [POINTS]
#
# WHO="ours stopped", one of them or both, leaves the others out.
set -euo pipefail
work=$(mktemp -d "${1:?a directory}/flatgeobuf-XXXXXX")
trap 'rm -rf "$work"' EXIT
export TMPDIR=$work
manifest=$(dirname "$0")/Cargo.toml
for who in ${WHO:-ours stopped crate}; do
    cargo run --release -q --locked --manifest-path "$manifest" -- "$who" "${2:-10000000}" "$work"
done
