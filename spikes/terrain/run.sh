#!/bin/sh
# P3-0: what lasR's terrain stages do, run inside the reference image with
# the checkout mounted at /work, the data at /data and an empty directory at
# /runs:
#   sh /work/spikes/terrain/run.sh > p3-0-lasr.log
set -eu
cp /work/spikes/terrain/* /runs/ && cd /runs
python3 focal.py
for run in "a 1" "b 1" "a 8" "b 8"; do Rscript two.R $run; done
python3 compare.py
Rscript chunks.R; python3 chunks.py
python3 findings.py make; Rscript findings.R; python3 findings.py check
python3 filters.py
python3 order.py
