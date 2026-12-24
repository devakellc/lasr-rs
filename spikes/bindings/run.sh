#!/bin/sh
# P6-0: lasR's own R and Python tests, through lasR and through `lasr run`, inside
# the reference image, with the checkout at /work, a directory with the program
# `lasr` at /scratch and an empty directory at /runs:
#   docker run --rm --network none -v $PWD:/work:ro -v <dir>:/scratch:ro \
#     -v <empty dir>:/runs lasr-rs-reference:c16f7aa9 sh /work/spikes/bindings/run.sh
# Writes /runs/lasr.tsv, /runs/ours.tsv and /runs/calls.jsonl; table.py reads them.
export TMPDIR=/tmp HOME=/tmp
for who in lasr ours; do
  export RESULTS=/runs/$who.tsv; [ $who = ours ] && export CALLS=/runs/calls.jsonl
  for file in ${FILES:-$(ls /opt/lasr/src/tests/testthat | grep ^test-)}; do
    timeout 240 Rscript /work/spikes/bindings/tests.R $who $file > /runs/$who-$file.log 2>&1 \
      || echo "$who $file: status $?"
  done
  [ -n "${FILES:-}" ] || timeout 600 python3 /work/spikes/bindings/python_tests.py $who > /runs/$who-python.log 2>&1
done
echo END
