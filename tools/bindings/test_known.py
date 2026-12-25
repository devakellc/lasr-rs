"""What known.py finds, on a list of two tests: python3 tools/bindings/test_known.py"""
import contextlib
import io
import json
import tempfile
from pathlib import Path

import call
import known

FAILS, PASSES = "test-a.R: one", "test-a.R: two"


def status(fails="1 is not 2", said=("", ""), classes=("fail", "pass"), code=0, turned=False):
    """That of `check` after such a run, against the list of a run as the defaults say."""
    with tempfile.TemporaryDirectory() as runs:
        runs = Path(runs)
        calls = [[FAILS, ["info"], code, said[0], turned], [PASSES, ["info"], 0, said[1], False]]
        (runs / "calls.jsonl").write_text("".join(json.dumps(c) + "\n" for c in calls))
        lines = zip(("one", "two"), classes, (fails, ""))
        (runs / "ours.tsv").write_text("".join(f"test-a.R\t{t}\t{c}\t{w}\n" for t, c, w in lines))
        known.LIST = runs / "known.tsv"
        known.LIST.write_text("test-a.R\tone\tdiffers\tV1: so\t1 is not 2\ntest-a.R\ttwo\tpass\t\t\n")
        with contextlib.redirect_stdout(io.StringIO()):
            return known.check(runs)


assert status() == 0
# A test that fails in another way, or whose run warns of something new.
assert status(fails="1 is not 3") == 1
assert status(said=("warning: new\n", "")) == 1
assert status(said=("", "warning: new\n")) == 1
# What the failure repeats is there once.
assert status(said=("1 is not 2\n", "")) == 0
assert status(classes=("fail", "fail")) == 1
assert status(classes=("pass", "pass"), fails="") == 0
# Whatever the list says.
assert status(code=-11) == 1
assert status(fails="1 is not 2", said=("internal error: a panic\n", "")) == 1
# Words alone are not what differed, and neither is a value behind a refused format.
assert status(classes=("text", "pass")) == 1
assert status(turned=True) == 1
# A test that wants an error of a stage that is refused by decision is refused.
refused = "another text: 'aggregate' is not supported and not planned: it runs R code"
assert known.classify("text", refused, "pass") == "refused:aggregate"
assert known.classify("text", "another text: no such file", "pass") == "text"
# Python's tests look for the words after the error has come.
missing = "AssertionError: 'File not found' not found in 'Execution failed: error: cannot open a.las'"
assert known.classify("fail", missing, "pass") == "text"
# Two records mixed into each other are told by their line, and no result is given.
with tempfile.TemporaryDirectory() as runs:
    runs = Path(runs)
    (runs / "calls.jsonl").write_text(json.dumps([PASSES, ["info"], 0, "", False]) + '\n["["test-a.R: onetest-b.R: one", "lasR", 0, "", false]\n')
    try:
        known.results(runs)
        raise AssertionError("a broken line was taken")
    except SystemExit as told:
        assert "line 2 " in str(told) and "onetest-b.R" in str(told)
# The reason of a test that passes and looks at no value stays when the list is made anew.
with tempfile.TemporaryDirectory() as runs:
    runs = Path(runs)
    (runs / "calls.jsonl").write_text(json.dumps([PASSES, ["info"], 0, "", False]) + "\n")
    (runs / "ours.tsv").write_text("test-a.R\ttwo\tpass\t\n")
    known.LIST = runs / "known.tsv"
    known.LIST.write_text("test-a.R\ttwo\tpass\tno value: no error comes\t\n")
    with contextlib.redirect_stdout(io.StringIO()):
        assert known.write(runs, from_lasr=False) == 0
    assert "\tno value: no error comes\t" in known.LIST.read_text()
# The GeoJSON behind a .gpkg lies in a directory of its own, and one that the
# pipeline asks for itself keeps its name.
with tempfile.TemporaryDirectory() as beside:
    path = Path(beside) / "asked.json"
    outputs = ["/d/x.gpkg", "/d/x.geojson", "/e/*.gpkg", ""]
    path.write_text(json.dumps({"pipeline": [{"output": o} for o in outputs]}))
    path, places = call.as_geojson(path, beside)
    turned = [stage["output"] for stage in json.load(open(path))["pipeline"]]
    assert turned[1::2] == outputs[1::2] and all(t.startswith(beside) for t in turned[::2])
    made = {}
    asked = [{"a": turned[0]}, {"b": "/d/x.geojson"}, {"c": [turned[2].replace("*", "t")]}]
    assert call.as_gpkg(asked, places, made) == [{"a": "/d/x.gpkg"}, {"b": "/d/x.geojson"}, {"c": ["/e/t.gpkg"]}]
    assert sorted(made.values()) == ["/d/x.gpkg", "/e/t.gpkg"]
print("ok")
