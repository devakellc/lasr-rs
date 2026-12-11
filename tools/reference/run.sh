#!/bin/sh
# Run a step of the reference tooling inside the reference image (plan 2.4).
#
#   tools/reference/run.sh corpus [--check]   regenerate tests/corpus/*.json
#   tools/reference/run.sh run [case ...]     run the corpus through lasR
#   tools/reference/run.sh golden [--check]   regenerate tests/golden from a run
#   tools/reference/run.sh shell              a shell in the image
#
# Mounts: the repository at /work, the data directory (LASR_RS_DATA, default
# data/ in the repository) read-only at /data, and the directory of runs
# (LASR_RS_RUNS, default <data directory>/reference/runs) at /runs. The
# container runs as the calling user, so that the files it writes are theirs,
# and is removed when it exits.
set -eu

repo=$(cd "$(dirname "$0")/../.." && pwd)
image=${LASR_RS_REFERENCE_IMAGE:-lasr-rs-reference:d106d8a4}
data=${LASR_RS_DATA:-$repo/data}
runs=${LASR_RS_RUNS:-$data/reference/runs}

if [ $# -lt 1 ]; then
    sed -n '2,7p' "$0" >&2
    exit 2
fi
step=$1
shift

# The repository is read-only for the run itself: lasR must not write in it.
mode=rw
case $step in
    corpus) cmd="python3 tools/reference/corpus.py" ;;
    run) cmd="python3 tools/reference/run_corpus.py"; mode=ro ;;
    golden) cmd="python3 tools/reference/golden.py" ;;
    shell) cmd="bash" ;;
    *) echo "unknown step: $step" >&2; exit 2 ;;
esac

mkdir -p "$runs"
image_id=$(docker image inspect --format '{{.Id}}' "$image")
tty=
if [ -t 0 ] && [ -t 1 ]; then tty=-it; fi

# shellcheck disable=SC2086 # $cmd and $tty are split on purpose
exec docker run --rm $tty \
    --name "lasr-rs-reference-$step-$$" \
    --user "$(id -u):$(id -g)" \
    -e HOME=/tmp \
    -e LASR_RS_REFERENCE_IMAGE="$image" \
    -e LASR_RS_REFERENCE_IMAGE_ID="$image_id" \
    -v "$repo:/work:$mode" \
    -v "$data:/data:ro" \
    -v "$runs:/runs" \
    -w /work \
    "$image" $cmd "$@"
