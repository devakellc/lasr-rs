#!/usr/bin/env python3
"""lasR's own Python tests through the Python package of lasrust (P8-3).

    tools/bindings/package.py <lasR>

<lasR> is a clone of lasR at the reference commit. The Python that runs this has lasrust,
pytest and numpy installed; `import pylasr` gives lasrust to the tests, which are not
changed. package.tsv lists each test that fails, with a text that each of its errors holds,
and why. It is an error when another test fails, or one of these in another way, or when one
of these passes. Not for root, who may write where a test wants that nobody can."""

import os
import sys
from pathlib import Path

import lasrust
import pytest

KNOWN = Path(__file__).with_name("package.tsv")
# It reads from a public server.
LEFT_OUT = "test_remote.py::test_public_copc_endpoint"


class Outcomes:
    def __init__(self):
        self.errors, self.passed, self.skipped = {}, set(), {}

    def pytest_runtest_logreport(self, report):
        name = report.nodeid.removeprefix("tests/")
        if report.failed:
            crash = getattr(report.longrepr, "reprcrash", None)
            text = crash.message if crash else str(report.longrepr)
            self.errors.setdefault(name, []).append(text)
        elif report.skipped:
            self.skipped[name] = str(report.longrepr)
        elif report.when == "call":
            self.passed.add(name)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    os.chdir(Path(sys.argv[1], "python"))
    sys.path.insert(0, os.path.abspath("tests"))
    sys.modules["pylasr"] = lasrust
    sys.dont_write_bytecode = True
    outcomes = Outcomes()
    arguments = ["-q", "--tb=no", "-p", "no:cacheprovider", f"--deselect=tests/{LEFT_OUT}", "tests"]
    status = pytest.main(arguments, plugins=[outcomes])
    if status not in (pytest.ExitCode.OK, pytest.ExitCode.TESTS_FAILED):
        sys.exit(f"pytest ended with {status!r}")

    rows = KNOWN.read_text(encoding="utf-8").splitlines()[1:]
    known = {name: text for name, text, _ in (row.split("\t") for row in rows)}
    wrong = [f"{name} is skipped: {why}" for name, why in outcomes.skipped.items()]
    for name, texts in outcomes.errors.items():
        if name not in known:
            wrong.append(f"{name} fails: {texts}")
        elif not all(known[name] in text for text in texts):
            wrong.append(f"{name} fails in another way than package.tsv says: {texts}")
    wrong += [f"{name} fails no more" for name in known.keys() - outcomes.errors.keys()]
    passed = outcomes.passed - outcomes.errors.keys()
    print(f"{len(passed)} pass, {len(outcomes.errors)} fail, {len(known)} of them known")
    if len(passed) < 80:
        wrong.append("fewer tests than there were")
    if wrong:
        sys.exit("\n".join(sorted(wrong)))


if __name__ == "__main__":
    main()
