"""The package as it is installed: `python -m unittest discover python/tests`."""

import contextlib
import io
import json
import os
import pickle
import re
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import warnings
from importlib import metadata, resources
from pathlib import Path

import lasrust

DATA = Path(__file__).resolve().parents[2] / "tests/data"
CLOUD = DATA / "synthetic/pdrf6/dataset.las"
# A run of this has progress, a file that it began, and stops while it goes on.
SLOW = 0.05

# In a process of its own, which gets a real Ctrl-C.
INTERRUPTED = """
import json, os, sys
import lasrust
try:
    lasrust.run(json.loads(sys.argv[1]), progress=True)
    after = "it went through"
except KeyboardInterrupt:
    after = "stopped"
print(after, os.listdir("made"), lasrust.run(json.loads(sys.argv[2]))["success"])
"""


def pipeline(*stages, files=CLOUD, chunk=0):
    first = {"algoname": "build_catalog", "files": [str(files)], "chunk": chunk}
    return {"pipeline": [first, {"algoname": "reader"}, *stages]}


SUMMARY = pipeline({"algoname": "summarise"})


class Base(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        (self.directory / "made").mkdir()

    def slow(self, chunk=SLOW):
        output = str(self.directory / "made/all.las")
        return pipeline({"algoname": "write_las", "output": output}, chunk=chunk)

    def made(self):
        return os.listdir(self.directory / "made")


class Run(Base):
    def test_a_dict_and_a_file(self):
        path = self.directory / "größe.json"
        path.write_text(json.dumps(SUMMARY), encoding="utf-8")
        for given, name in ((SUMMARY, None), (path, str(path)), (str(path), str(path))):
            ran = lasrust.run(given, threads=2, memory="1G")
            self.assertEqual(ran["data"][0]["summary"]["npoints"], 3002)
            self.assertEqual(ran["json_config"], name)
            self.assertIs(ran["success"], True)
            self.assertEqual(ran["report"]["lasrust"], lasrust.__version__)

    def test_options_reach_the_engine(self):
        result, report = self.directory / "result.json", self.directory / "report.json"
        ran = lasrust.run(SUMMARY, result=result, report=report, temp_dir=self.directory)
        self.assertEqual(json.loads(result.read_bytes()), ran["data"])
        self.assertEqual(json.loads(report.read_bytes())["format"], ran["report"]["format"])
        with self.assertRaisesRegex(lasrust.RunError, "io-concurrency") as raised:
            lasrust.run(SUMMARY, io_concurrency=0)
        self.assertEqual(raised.exception.kind, "refused")

    def test_no_pipeline(self):
        path = self.directory / "broken.json"
        path.write_text('{"pipeline":\n  [,]}', encoding="utf-8")
        with self.assertRaises(lasrust.PipelineError) as raised:
            lasrust.run(path)
        self.assertEqual(raised.exception.line, 2)
        copy = pickle.loads(pickle.dumps(raised.exception))
        self.assertEqual((str(copy), copy.line), (str(raised.exception), 2))
        with self.assertRaisesRegex(lasrust.PipelineError, "aggregate") as raised:
            lasrust.run(pipeline({"algoname": "aggregate"}))
        self.assertEqual(raised.exception.stage, 3)
        with self.assertRaises(lasrust.PipelineError):
            lasrust.run(self.directory / "none.json")
        with self.assertRaisesRegex(ValueError, "zero byte"):
            lasrust.run("a\0b")
        with self.assertRaises(ValueError):
            lasrust.run({"pipeline": [{"algoname": "summarise", "zwbin": float("nan")}]})

    def test_a_source_that_is_not_there(self):
        with self.assertRaisesRegex(lasrust.RunError, "none.las") as raised:
            lasrust.run(pipeline(files=self.directory / "none.las"))
        self.assertIsInstance(raised.exception, ValueError)
        copy = pickle.loads(pickle.dumps(raised.exception))
        self.assertEqual((str(copy), copy.kind), (str(raised.exception), raised.exception.kind))

    def test_a_chunk_that_fails(self):
        (self.directory / "tiles").mkdir()
        whole = (DATA / "synthetic/pdrf6/dataset.laz").read_bytes()
        broken = self.directory / "tiles/broken.laz"
        # Damage in the middle of the points, which the header does not show.
        middle = len(whole) // 2
        broken.write_bytes(whole[:middle] + bytes(200) + whole[middle + 200 :])
        given = pipeline({"algoname": "summarise"}, files=broken)
        with self.assertRaises(lasrust.RunError) as raised:
            lasrust.run(given)
        self.assertEqual(raised.exception.kind, "failed")
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            ran = lasrust.run(given, keep_going=True)
        self.assertIs(ran["success"], False)
        self.assertTrue(any("broken.laz" in str(one.message) for one in caught), caught)

    def test_callback_as_json(self):
        path = self.directory / "p.json"
        path.write_text(json.dumps(pipeline({"algoname": "callback"})), encoding="utf-8")
        for given in (path, pipeline({"algoname": "callback"})):
            with self.assertRaisesRegex(lasrust.PipelineError, "no function") as raised:
                lasrust.run(given)
            self.assertEqual(raised.exception.stage, 3)
        self.assertEqual(len(lasrust.plan(path)["chunks"]), 1)
        given = pipeline({"algoname": "callback", "fun": lambda points: len(points["X"])})
        self.assertEqual(lasrust.run(given)["data"], [{"callback": [3002]}])

    def test_events(self):
        events, thread = [], []

        def take(event):
            events.append(event)
            thread.append(threading.current_thread())

        lasrust.run(pipeline({"algoname": "info"}, {"algoname": "summarise"}), on_event=take)
        self.assertEqual({"text", "progress"}, {event["kind"] for event in events})
        self.assertEqual({threading.current_thread()}, set(thread))

        out, told = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(told):
            lasrust.run(pipeline({"algoname": "info"}), progress=True)
        texts = [event["text"] for event in events if event["kind"] == "text"]
        self.assertEqual(out.getvalue(), "".join(text + "\n" for text in texts))
        self.assertRegex(told.getvalue(), r"100 %, chunk 1 of 1\n$")

    def test_a_warning_is_one_of_python(self):
        given = {**SUMMARY, "pipeline": [*SUMMARY["pipeline"]]}
        given["pipeline"][2] = {"algoname": "summarise", "no_such_key": 1}
        with self.assertWarns(lasrust.LasrustWarning) as caught:
            lasrust.run(given)
        self.assertIn("no_such_key", str(caught.warning))
        # It names the line of the caller.
        self.assertEqual(caught.filename, __file__)
        with warnings.catch_warnings():
            warnings.simplefilter("error")
            with self.assertRaises(lasrust.LasrustWarning):
                lasrust.run(given)

    def test_an_exception_of_the_caller_stops_the_run(self):
        begun = []

        def fail(event):
            if event["kind"] == "progress":
                begun.extend(self.made())
                raise RuntimeError("enough")

        with self.assertRaisesRegex(RuntimeError, "enough"):
            lasrust.run(self.slow(), on_event=fail)
        self.assertTrue(begun)
        self.assertEqual(self.made(), [])

    def test_ctrl_c(self):
        flags = {}
        interrupt = signal.SIGINT
        if sys.platform == "win32":
            # Ctrl-C goes to a console; Ctrl-Break can be sent to one group of processes.
            flags = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
            interrupt = signal.CTRL_BREAK_EVENT
        code = "import signal\n"
        code += "getattr(signal, 'SIGBREAK', None) and "
        code += "signal.signal(signal.SIGBREAK, signal.default_int_handler)\n" + INTERRUPTED
        command = [sys.executable, "-c", code, json.dumps(self.slow()), json.dumps(SUMMARY)]
        with subprocess.Popen(
            command, cwd=self.directory, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **flags
        ) as child:
            shown = b""
            while b"%" not in shown:
                one = child.stderr.read(1)
                self.assertTrue(one, shown)
                shown += one
            self.assertTrue(self.made())
            child.send_signal(interrupt)
            out, told = child.communicate(timeout=60)
        self.assertEqual(out.split(), [b"stopped", b"[]", b"True"], shown + told)

    @unittest.skipUnless(hasattr(signal, "setitimer"), "needs a timer that interrupts")
    def test_ctrl_c_while_a_run_starts(self):
        before = signal.signal(signal.SIGALRM, signal.default_int_handler)
        self.addCleanup(signal.signal, signal.SIGALRM, before)
        given = self.slow(chunk=0.25)  # planned in a moment
        for turn in range(50):
            start = time.monotonic()

            def lost(event, turn=turn, start=start):
                if time.monotonic() - start > 5:
                    self.fail(f"interrupt {turn} was lost")

            with self.assertRaises(KeyboardInterrupt):
                signal.setitimer(signal.ITIMER_REAL, 1e-5 + turn * 3e-5)
                lasrust.run(given, on_event=lost)
            time.sleep(0.02)
            self.assertEqual(self.made(), [], f"a run goes on after interrupt {turn}")

    def test_runs_side_by_side(self):
        points = []

        def one():
            points.append(lasrust.run(SUMMARY, threads=1)["data"][0]["summary"]["npoints"])

        threads = [threading.Thread(target=one) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(points, [3002] * 4)


class Others(Base):
    def test_plan(self):
        self.assertGreater(len(lasrust.plan(self.slow(chunk=8), threads=1)["chunks"]), 1)
        self.assertEqual(self.made(), [])
        with self.assertRaises(lasrust.RunError):
            lasrust.plan(pipeline(files=self.directory / "none.las"))

    def test_info(self):
        self.assertEqual(lasrust.info(CLOUD)["catalog"]["point_count"], 3002)
        two = lasrust.info([CLOUD, str(CLOUD.with_name("dataset.copc.laz"))])
        self.assertEqual(two["catalog"]["point_count"], 6004)
        with self.assertRaisesRegex(lasrust.RunError, "none.las") as raised:
            lasrust.info([CLOUD, self.directory / "none.las"])
        self.assertEqual(raised.exception.kind, "incomplete")
        self.assertEqual(raised.exception.result["catalog"]["point_count"], 3002)

    def test_the_numbers_of_trees_are_the_keys_of_a_geopackage(self):
        """Read by SQLite itself, which every Python has."""
        tiles = DATA / "synthetic/edges/tiles"
        keys = []
        for name in ["tops.geojson", "tops.gpkg", "tops_*.gpkg"]:
            stage = lasrust.local_maximum(3, ofile=str(self.directory / name))
            stage.set_chunk(20)
            made = stage.execute(tiles, threads=4)["data"][0]["local_maximum"]
            if name.endswith(".geojson"):
                features = json.loads(Path(made[0]).read_bytes())["features"]
                keys.append([feature["id"] for feature in features])
                continue
            found = []
            for file in made:
                with contextlib.closing(sqlite3.connect(file)) as database:
                    check = database.execute("PRAGMA integrity_check").fetchall()
                    self.assertEqual(check, [("ok",)])
                    of = database.execute("SELECT table_name FROM gpkg_contents").fetchone()[0]
                    found += [row[0] for row in database.execute(f'SELECT fid FROM "{of}"')]
            keys.append(sorted(found))
        self.assertGreater(len(keys[0]), 10)
        self.assertEqual(keys, [list(range(len(keys[0])))] * 3)

    def test_the_package(self):
        self.assertEqual(lasrust.__version__, metadata.version("lasrust"))
        self.assertIs(lasrust.has_remote(), True)
        self.assertTrue((resources.files("lasrust") / "py.typed").is_file())
        notices = resources.files("lasrust") / "licenses"
        found = {file.name: file.read_text(encoding="utf-8") for file in notices.iterdir()}
        # D13: the text of the bundled root certificates goes with every binary.
        text = "Community Data License Agreement - Permissive - Version 2.0"
        self.assertIn(text, found["THIRD-PARTY-NOTICES.txt"])
        self.assertIn("GNU GENERAL PUBLIC LICENSE", found["LICENSE"])
        self.assertEqual(len(found), 4)

    def test_every_option_is_there(self):
        """Those of the schema, but for the names that Python spells with `_`."""
        schema = DATA.parents[1] / "docs/schemas/options.schema.json"
        options = json.loads(schema.read_bytes())["properties"]
        parameters = lasrust.run.__annotations__.keys()
        self.assertEqual({re.sub("-", "_", name) for name in options} - parameters, set())


if __name__ == "__main__":
    unittest.main()
