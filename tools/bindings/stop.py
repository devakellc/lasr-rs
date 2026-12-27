"""Whether an interrupt of the user stops a run in R and in Python, and progress shows in
both (P6c-2). Each is a process of its own that begins a long run; it gets SIGINT, as
from Ctrl-C, once it has shown some progress. When the process has the interrupt the run
has to have ended and to have left no file, which it counts itself, before anything else
could clean up; and it goes on and makes a whole run."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
CLOUD = os.path.join(HERE, "../../tests/data/synthetic/pdrf6/dataset.las")
R = """
source(file.path(Sys.getenv("HERE"), "shim.R"))
after <- tryCatch({ run_pipeline("long.json"); "it went through" }, interrupt = function(e) "stopped")
cat(after, length(list.files("made")), "\\n", run_pipeline("short.json")$kind, "\\n")
"""
PYTHON = """
import os
from shim import run_pipeline
try:
    run_pipeline("long.json")
    after = "it went through"
except KeyboardInterrupt:
    after = "stopped"
print(after, len(os.listdir("made")), run_pipeline("short.json").kind)
"""


def pipeline(name, chunk, *stages):
    whole = {"processing": {"progress": True}, "pipeline": [
        {"algoname": "build_catalog", "chunk": chunk, "files": [os.path.realpath(CLOUD)]},
        {"algoname": "reader"}, *stages]}
    with open(name, "w") as out:
        json.dump(whole, out)


def prepare(directory):
    os.chdir(directory)
    os.mkdir("made")
    pipeline("long.json", 0.05, {"algoname": "write_las", "output": os.path.join(directory, "made/all.las")})
    # Planned in a moment, and long enough to be there still after an interrupt.
    pipeline("start.json", 0.25, {"algoname": "write_las", "output": os.path.join(directory, "made/all.las")})
    pipeline("short.json", 0, {"algoname": "summarise"})


def stops(language, command):
    with tempfile.TemporaryDirectory() as directory:
        prepare(directory)
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                              env={**os.environ, "HERE": HERE, "PYTHONPATH": HERE}) as child:
            shown = ""
            while "%" not in shown or not shown.endswith("\r") and len(shown) < 200:
                if not (one := child.stderr.read(1)):
                    sys.exit(f"{language} ended without progress: {shown}")
                shown += one
            begun = os.listdir("made")
            child.send_signal(signal.SIGINT)
            start = time.monotonic()
            try:
                out, told = child.communicate(timeout=60)
            except subprocess.TimeoutExpired:
                child.kill()
                raise
            took = time.monotonic() - start
        print(f"{language}: {out.split()}, status {child.returncode}, after {took:.1f} s; {shown + told!r}")
        assert begun, "the run had begun no file"
        assert out.split() == ["stopped", "0", "0"] and child.returncode == 0
        assert "100 %" in told, "the short run shows its progress"
        os.chdir("/")


stops("Python", [sys.executable, "-B", "-c", PYTHON])
stops("R", ["Rscript", "-e", R])


# Ctrl-C while a run starts, at some moment of the first milliseconds: no run may go on
# that nobody holds, and no file of one may stay. The binding that docs/c-interface.md
# shows is tried like shim.py.
AT_THE_START = """
import os, random, signal, sys, time
if sys.argv[1] == "document":
    code = open(os.path.join(os.environ["HERE"], "../../docs/c-interface.md")).read()
    code = code.split("```python\\n")[1].split("```")[0].rsplit("print(", 1)[0]
    sys.argv[1] = os.environ["LASRUST"]
    exec(code)
else:
    from shim import run_pipeline as run
signal.signal(signal.SIGALRM, signal.default_int_handler)
def show(event):
    if time.monotonic() - start > 5:
        sys.exit(f"interrupt {n + 1} was lost")
random.seed(1)
for n in range(100):
    try:
        start = time.monotonic()
        signal.setitimer(signal.ITIMER_REAL, random.uniform(1e-5, 1.5e-3))
        run("start.json", show=show)
        sys.exit("it went through")
    except KeyboardInterrupt:
        pass
    time.sleep(0.02)
    if os.listdir("made"):
        sys.exit(f"a run goes on after interrupt {n + 1}")
print("ok")
"""

# An error of `show` is an error and no interrupt; and what a run gave that had ended
# already is not lost.
BY_SHOW = """
source(file.path(Sys.getenv("HERE"), "shim.R"))
kind <- function(call) tryCatch(call, error = function(e) paste("error:", conditionMessage(e)), interrupt = function(e) paste("interrupt:", conditionMessage(e)))
ends <- function(event) isTRUE(event$is_last)
warned <- NULL
whole <- function(show) {
  warned <<- NULL
  ran <- withCallingHandlers(kind(run_pipeline("short.json", show = show)), warning = function(w) { warned <<- conditionMessage(w); invokeRestart("muffleWarning") })
  is.list(ran) && ran$kind == 0 && nzchar(ran$result)
}
stopifnot(
  kind(run_pipeline("long.json", show = function(event) stop("the log is full"))) == "error: the log is full",
  length(list.files("made")) == 0,
  kind(run_pipeline("long.json", show = function(event) { tools::pskill(Sys.getpid(), 2); Sys.sleep(5) })) == "interrupt: the run was interrupted",
  length(list.files("made")) == 0,
  whole(function(event) if (ends(event)) { Sys.sleep(0.5); tools::pskill(Sys.getpid(), 2); Sys.sleep(5) }),
  warned == "the run had ended already: the run was interrupted",
  whole(function(event) if (ends(event)) { Sys.sleep(0.5); stop("the log is full") }),
  warned == "the run had ended already: the log is full",
  whole(function(event) NULL), is.null(warned),
  kind(run_pipeline(character(0))) == "error: the name of the pipeline is not one text",
  kind(run_pipeline("short.json", options = 1)) == "error: the JSON of the options is not one text",
  run_pipeline("short.json", options = \'{"threads": 1}\')$kind == 0)
cat("ok")
"""

SMALL = """
from shim import run_pipeline
assert run_pipeline("short.json", options={}).kind == 0
assert run_pipeline("short.json", options={"threads": 1}).kind == 0
try:
    run_pipeline("short.json\\0x")
except ValueError as error:
    assert "zero byte" in str(error)
    print("ok")
"""


def says_ok(what, command):
    with tempfile.TemporaryDirectory() as directory:
        prepare(directory)
        ran = subprocess.run(command, capture_output=True, text=True, timeout=300,
                             env={**os.environ, "HERE": HERE, "PYTHONPATH": HERE})
        os.chdir("/")
    print(f"{what}: {ran.stdout}")
    if ran.stdout.strip() != "ok" or ran.returncode:
        sys.exit(f"{what}: status {ran.returncode}\n{ran.stderr[-2000:]}")


for which in ("shim", "document"):
    says_ok(f"Python, interrupted at the start, {which}", [sys.executable, "-B", "-c", AT_THE_START, which])
says_ok("Python, options and names", [sys.executable, "-B", "-c", SMALL])
says_ok("R, what show does and what is given", ["Rscript", "-e", BY_SHOW])
