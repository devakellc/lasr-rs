#!/bin/sh
# Inside the image: inside.sh lasr|ours. All tests of R and Python, several files
# at once; writes /runs/<who>.tsv and, for ours, /runs/calls.jsonl. Each file of
# tests has its own of both, joined at the end: two that append to one file at the
# same time can mix their lines.
who=$1
export WHO="$who" HOME=/tmp TMPDIR=/tmp
rm -f "/runs/$who.tsv" "/runs/$who".*.tsv "/runs/$who".*.log
[ "$who" = lasr ] || rm -f /runs/calls.jsonl /runs/calls.*.jsonl
case $who:$LASRUST in ours:*.so)
  mkdir /tmp/shim && cp /work/tools/bindings/shim.c /tmp/shim && cd /tmp/shim || exit 1
  PKG_CFLAGS="-I/work/crates/lasrust-capi/include -Wall -Wextra -Werror" PKG_LIBS="$LASRUST" R CMD SHLIB shim.c > /runs/shim.log 2>&1 ||
    { cat /runs/shim.log >&2; exit 1; }
  export SHIM=/tmp/shim/shim.so
  python3 -B /work/tools/bindings/stop.py > /runs/stop.log 2>&1 || { cat /runs/stop.log >&2; exit 1; } ;;
esac
for file in /opt/lasr/src/tests/testthat/test-*.R; do basename "$file"; done |
  RESULTS= xargs -P "${JOBS:-2}" -I{} sh -c 'CALLS=/runs/calls.{}.jsonl RESULTS=/runs/$WHO.{}.tsv timeout 300 Rscript /work/tools/bindings/tests.R $WHO {} > /runs/$WHO.{}.log 2>&1 ||
    printf "%s\t(the file)\tfail\tERROR it ended with status %s\n" {} $? >> /runs/$WHO.{}.tsv'
cd /opt/lasr/src/python || exit 1
CALLS=/runs/calls.python.jsonl RESULTS="/runs/$who.python.tsv" PYTHONPATH="/work/tools/bindings:/opt/lasr/src/python/tests:$PYTHONPATH" PYTHONDONTWRITEBYTECODE=1 \
  timeout 600 python3 -m pytest -q -p no:cacheprovider -p ours tests > "/runs/$who.python.log" 2>&1
cat "/runs/$who".*.tsv > "/runs/$who.tsv"
[ "$who" = lasr ] || cat /runs/calls.*.jsonl > /runs/calls.jsonl
