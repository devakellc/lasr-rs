#!/bin/sh
# lasR's own tests of R and Python against lasrust; see README.md here.
#   run.sh build          the image, on top of the reference image
#   run.sh check <lasrust>   the tests through the program, against known.tsv
#   run.sh check <liblasrust_capi.so>   the same through the C interface, and whether
#                         Ctrl-C stops a run in R and in Python
#   run.sh update <lasrust>  the same, and a new known.tsv
#   run.sh write <lasrust>   through lasR too, and a new known.tsv
# LASRUST_RUNS is an empty or old directory for what the tests write (default
# data/bindings), JOBS the files that run at once (default 2).
set -eu
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../.." && pwd)
image=${LASRUST_BINDINGS_IMAGE:-lasr-rs-bindings:c16f7aa9}
if [ "${1:-}" = build ]; then
  exec docker build --platform linux/amd64 -t "$image" \
    --build-arg REFERENCE="${LASRUST_REFERENCE_IMAGE:-lasr-rs-reference:c16f7aa9}" "$here"
fi
case ${1:-} in check|update|write) ;; *) sed -n '2,11p' "$0" >&2; exit 2 ;; esac
[ -f "${2:-}" ] && [ -x "$2" ] || { echo "no program or library: ${2:-}" >&2; exit 2; }
program=$(realpath "$2"); name=lasrust; case $program in *.so) name=liblasrust_capi.so ;; esac
runs=${LASRUST_RUNS:-$repo/data/bindings}; mkdir -p "$runs"
through() {
  docker run --rm --name "lasrust-bindings-$1-$$" --platform linux/amd64 --network none --cpus "${JOBS:-2}" --user "$(id -u):$(id -g)" \
    -e JOBS="${JOBS:-2}" -v "$repo:/work:ro" -e LASRUST="/lasrust/$name" -v "$program:/lasrust/$name:ro" -v "$runs:/runs" \
    "$image" sh /work/tools/bindings/inside.sh "$1"
}
[ "$1" != write ] || through lasr
through ours
exec python3 "$here/known.py" "$1" "$runs"
