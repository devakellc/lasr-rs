#!/bin/sh
# Inside the image: inside.sh lasr|ours. All tests of R and Python, several files
# at once; writes /runs/<who>.tsv and, for ours, /runs/calls.jsonl. Each file of
# tests has its own of both, joined at the end: two that append to one file at the
# same time can mix their lines.
who=$1
export WHO="$who" HOME=/tmp TMPDIR=/tmp
rm -f "/runs/$who.tsv" "/runs/$who".*.tsv "/runs/$who".*.log
[ "$who" = lasr ] || rm -f /runs/calls.jsonl /runs/calls.*.jsonl
for file in /opt/lasr/src/tests/testthat/test-*.R; do basename "$file"; done |
  RESULTS= xargs -P "${JOBS:-2}" -I{} sh -c 'CALLS=/runs/calls.{}.jsonl RESULTS=/runs/$WHO.{}.tsv timeout 300 Rscript /work/tools/bindings/tests.R $WHO {} > /runs/$WHO.{}.log 2>&1 ||
    printf "%s\t(the file)\tfail\tERROR it ended with status %s\n" {} $? >> /runs/$WHO.{}.tsv'
cd /opt/lasr/src/python || exit 1
CALLS=/runs/calls.python.jsonl RESULTS="/runs/$who.python.tsv" PYTHONPATH="/work/tools/bindings:/opt/lasr/src/python/tests:$PYTHONPATH" PYTHONDONTWRITEBYTECODE=1 \
  timeout 600 python3 -m pytest -q -p no:cacheprovider -p ours tests > "/runs/$who.python.log" 2>&1
cat "/runs/$who".*.tsv > "/runs/$who.tsv"
[ "$who" = lasr ] || cat /runs/calls.*.jsonl > /runs/calls.jsonl
