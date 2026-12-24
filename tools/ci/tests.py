#!/usr/bin/env python3
"""Run one of two parts of the tests of the workspace, for CI (plan 2.5).

    tools/ci/tests.py slow|rest [--no-default-features]

On the Windows machines of GitHub the tests take a quarter of an hour in one
job. `slow` runs the test programs of SLOW, two fifths to a half of that time;
`rest` runs everything else that `cargo test --workspace` runs, benches with
`test = true` included, and the tests in the examples, which that only builds.
What is in `rest` is taken from `cargo metadata`, so that a new test program is
in it without a change here, and a name of SLOW that is no test program any more
is an error.
"""

import json
import subprocess
import sys

# The test programs that take longest, by the logs of CI.
SLOW = {"las", "lax"}


def main():
    part, *flags = sys.argv[1:] or [""]
    if part not in ("slow", "rest") or flags not in ([], ["--no-default-features"]):
        sys.exit(__doc__)
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        check=True,
        stdout=subprocess.PIPE,
    )
    targets = [
        target
        for package in json.loads(metadata.stdout)["packages"]
        for target in package["targets"]
        if target["kind"] in (["test"], ["bench"]) and target["test"]
    ]
    # One that needs a feature is an error for cargo when it is asked for by
    # name without it, and left out in silence when it is not.
    if any(target.get("required-features") for target in targets):
        sys.exit("a test program has required-features: this script must learn of it")
    names = {target["name"] for target in targets if target["kind"] == ["test"]}
    benches = {target["name"] for target in targets if target["kind"] == ["bench"]}
    if not SLOW <= names:
        sys.exit(f"no test program of the workspace: {sorted(SLOW - names)}")
    if part == "slow":
        runs = [[f"--test={name}" for name in sorted(SLOW)]]
    else:
        tests = [f"--test={name}" for name in sorted(names - SLOW)]
        tests += [f"--bench={name}" for name in sorted(benches)]
        runs = [["--lib", "--bins", "--examples", *tests], ["--doc"]]
    for run in runs:
        command = ["cargo", "test", "--workspace", *flags, *run]
        print("+", *command, flush=True)
        code = subprocess.run(command).returncode
        if code != 0:
            sys.exit(code)


if __name__ == "__main__":
    main()
