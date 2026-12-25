# For the scripts beside it, which read it before anything else: what keeps hours from being
# lost to a variable.

block='first the block "Each time you open a shell" of docs/benchmarks.md'

# ready OUT: refuses settings that are empty or name nothing, as in a new shell, where
# "$RUNS/exits" is /exits. Who gives a directory of his own needs no RUNS.
ready() {
    for name in RUNS LASR_RS_DATA; do
        if [ -n "${!name+set}" ] && [ ! -d "${!name}" ]; then
            echo "not begun: $name, '${!name}', is no directory: $block" >&2
            exit 2
        fi
    done
    if [ "$(dirname "$1")" = / ]; then
        echo "not begun: $1 is in the root of the disk: RUNS was empty: $block" >&2
        exit 2
    fi
}

# judged [all]: says on what it runs and whether the verdicts are judged, and refuses
# when they are not, unless TRIAL=1 says that this is wanted. With ROUNDS=0 engine.sh and
# the like compare the points alone; night.sh, which gives "all", is there to measure.
judged() {
    [ -z "${NOTHING:-}${JUDGED_BY:-}" ] || return 0
    why=
    [ -z "${CPUS:-}" ] || why="CPUS is set, $CPUS"
    for name in ROUNDS PASSES; do
        # Five is the least of tools/bench/readers.py.
        [ -z "${!name:-}" ] || [ "${!name}" -ge 5 ] || why="${why:+$why; }$name is ${!name}, and 5 is the least"
    done
    if [ "${ROUNDS:-}" = 0 ] && [ -z "${1:-}" ]; then
        echo "ROUNDS is 0: only the points are compared, and nothing is timed" >&2
    elif [ -z "$why" ]; then
        echo "on as many of the $(nproc) processors as each run has threads, ${ROUNDS:-7} rounds: the verdicts are judged" >&2
    elif [ -n "${TRIAL:-}" ]; then
        echo "a trial, of which no verdict is judged: $why" >&2
    else
        echo "not begun: no verdict would be judged: $why. Unset it, or give TRIAL=1 if a trial is wanted" >&2
        exit 2
    fi
}
