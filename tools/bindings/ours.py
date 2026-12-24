"""A plugin of pytest for lasR's Python tests (`-p ours`): writes a line for each
test to $RESULTS and, with WHO=ours, runs `lasr run` where pylasr calls lasR."""
import os

import pylasr
from call import run

if os.environ["WHO"] == "ours":
    def execute(first, second=None):
        path = first
        if isinstance(first, pylasr.Pipeline):
            first.set_files([second] if isinstance(second, str) else list(second))
            path = first.write_json()
        status, result, told = run(path)
        if status:
            raise ValueError("Execution failed: " + told)
        return {"success": True, "json_config": path, "data": result}

    pylasr.execute = execute
    pylasr.Pipeline.execute = execute


def pytest_runtest_setup(item):
    os.environ["TEST"] = f"{item.path.name}: {name(item.nodeid)}"


def name(nodeid):
    return nodeid.split("::", 1)[1].replace("::", ".")


def pytest_runtest_logreport(report):
    if report.when == "call" or report.outcome != "passed" and report.when == "setup":
        why = "" if report.passed else str(getattr(report.longrepr, "reprcrash", None) and report.longrepr.reprcrash.message or report.longrepr)
        status = {"passed": "pass", "failed": "fail", "skipped": "skip"}[report.outcome]
        with open(os.environ["RESULTS"], "a", encoding="utf-8") as out:
            out.write("\t".join([os.path.basename(report.nodeid.split("::")[0]), name(report.nodeid), status, " ".join(why.split())[:1500]]) + "\n")
