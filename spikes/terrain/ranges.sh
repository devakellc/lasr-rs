#!/bin/sh
# P3-1: the tolerances of rasters of a triangulation, run inside the reference
# image with the checkout at /work, the data at /data, an empty directory at
# /runs and the program `triangulate` of spikes/ built for it at $1:
#   sh /work/spikes/terrain/ranges.sh /path/to/triangulate > p3-1-ranges.log
set -eu
S=/work/spikes/terrain
Rscript $S/ranges.R square
python3 $S/ranges.py one
Rscript $S/ranges.R runs 1 2 3 4 5 6 7 8 9 10 x y z
for f in topo mixed dense; do for k in one ground; do
  echo "$k $f: $("$1" port /runs/${k}_$f.xy /runs/${k}_$f.tri | sed 's/ seconds.* lost/ lost/')"
done; done
python3 $S/ranges.py port
Rscript $S/ranges.R pits
python3 $S/ranges.py check
