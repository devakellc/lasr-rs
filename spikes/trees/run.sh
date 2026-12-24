#!/bin/sh
# P4-0: what lasR's stages of trees and vectors do, run inside the reference
# image with the checkout mounted at /work, the data at /data and an empty
# directory at /runs:
#   sh /work/spikes/trees/run.sh > p4-0-lasr.log
# The figures and what they led to are in docs/benchmarks.md, P4-0.
set -eu
cp /work/spikes/trees/* /runs/ && cd /runs
g++ -O2 -o /tmp/tops tops.cpp
for file in MixedConifer Megaplot; do
  for ws in 2 3 5 10; do /tmp/tops /data/lasr/$file.las $ws 2; done
done
for ws in 3 5; do /tmp/tops /data/lasr/Topography.las $ws 800; done
for part in a b c d f g h i j k l m; do
  echo "== $part.py"
  python3 -u $part.py
done
