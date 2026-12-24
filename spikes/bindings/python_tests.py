"""Runs pylasr's own tests through pylasr or through lasr-rs: python_tests.py lasr|ours
Only `execute` is replaced, as in tests.R."""
import os
import sys
import unittest

sys.path[:0] = ["/work/spikes/bindings", "/opt/lasr/src/python/tests"]
import pylasr

if sys.argv[1] == "ours":
    from call import run

    def execute(first, second=None):
        path = first
        if isinstance(first, pylasr.Pipeline):
            files = [second] if isinstance(second, str) else list(second)
            first.set_files(files)
            path = first.write_json()
        status, result, told = run(path)
        if status:
            raise ValueError("Execution failed: " + told)
        return {"success": True, "json_config": path, "data": result}

    pylasr.execute = execute
    pylasr.Pipeline.execute = execute


class Lines(unittest.TextTestResult):
    def line(self, test, status, why=""):
        os.environ["TEST"] = ""
        with open(os.environ["RESULTS"], "a") as out:
            out.write("\t".join([type(test).__module__, test.id().split(".")[-1], status, " ".join(str(why).split())[-600:]]) + "\n")

    def startTest(self, test):
        super().startTest(test)
        os.environ["TEST"] = "python: " + test.id()

    def addSuccess(self, test): self.line(test, "pass")
    def addFailure(self, test, err): self.line(test, "fail", err[1])
    def addError(self, test, err): self.line(test, "fail", f"ERROR {err[1]}")
    def addSubTest(self, test, subtest, err):
        super().addSubTest(test, subtest, err)
        if err:
            self.line(test, "fail", f"SUBTEST {err[1]}")

    def addSkip(self, test, reason): self.line(test, "skip " + reason)


os.chdir("/opt/lasr/src/python")
names = sorted(f[:-3] for f in os.listdir("tests") if f.startswith("test_") and f != "test_utils.py")
unittest.TextTestRunner(resultclass=Lines).run(unittest.defaultTestLoader.loadTestsFromNames(names))
