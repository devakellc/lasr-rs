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


def stops(language, command):
    with tempfile.TemporaryDirectory() as directory:
        os.chdir(directory)
        os.mkdir("made")
        pipeline("long.json", 0.05, {"algoname": "write_las", "output": os.path.join(directory, "made/all.las")})
        pipeline("short.json", 0, {"algoname": "summarise"})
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
