#!/usr/bin/env python3
"""Tests of the verdicts of the tables: logs as the scripts write them, whole and then
with one thing wrong, which no target may be met with.

    python3 tools/bench/test_tables.py
"""

import ast
import contextlib
import fcntl
import io
import json
import os
import pty
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import termios
import threading
import time
import types
import unittest
from pathlib import Path
from unittest import mock
from importlib.util import find_spec

import copc
import engine
import machine
import terrain_time as terrain
import whole

MACHINE = {"cpu": "one", "cores": 18, "logical": 36, "groups": ["0-35: 24 MiB"], "memory_mib": 92_000,
           "system": "Linux 7", "virtual": "none", "governor": "performance"}
SETUP = {"part": "setup", "commit": "0" * 40, "changes": 0, "at": "now", "machine": MACHINE,
         "on": "own", "rounds": 7, "unchecked": False, "query": whole.QUERY}
DONE = {"part": "done", "at": "now"}
HAS_GDAL = bool(find_spec("numpy") and find_spec("osgeo"))
QUIET = {"steal_pct": 0.0, "foreign_cpus": 0.0}
BUSY = {"steal_pct": 9.0, "foreign_cpus": 20.0}
CELLS = {"part": "cells", "fields": {"same_place": "yes", "ours": "85253", "lasr": "85253",
                                     "alone": "0", "differ": "0", "beyond_1_mm": "0", "most": "0.0",
                                     "deflate_cpu_s": "0.12", "zstd_cpu_s": "0.16"}}
POINTS = {"part": "points", "fields": {"same_points": "yes", "ours_points": "195851148"}}


def ran(part: str, who: str, case: str, threads: int, n: int, wall: float, **more) -> dict:
    what = {key: more.pop(key) for key in ("strategy", "file", "way") if key in more}
    fields = {"wall_s": wall, "cpu_s": wall * threads, "peak_mib": 1000} | more
    return {"part": part, "who": who, "case": case, "threads": threads, "round": n, "fields": fields,
            "watch": QUIET} | what


def of_engine() -> list:
    runs = [ran("tile", who, "tile-load", 8, n, wall) for n in range(1, 8)
            for who, wall in (("lasr", 3.0), ("lasr-spare", 2.5), ("engine", 2.0))]
    runs += [ran("memory", "engine", "file-load", 16, n, 2.0, peak_mib=3000) for n in range(1, 8)]
    return [SETUP, {"part": "same", "of": "tile"}, {"part": "same", "of": "file"}, *runs, DONE]


def of_whole() -> list:
    runs = [CELLS, POINTS]
    for n in range(1, 8):
        runs.append(ran("raster", "lasr-rs", "written", 1, n, 32.0))
        runs.append(ran("raster", "lasr-rs", "written", 16, n, 2.5))
        for threads, ours, loop in ((1, 16.0, 16.0), (16, 1.25, 1.0)):
            runs.append(ran("raster", "loop", "compute", threads, n, loop))
            runs.append(ran("raster", "lasr-rs", "raster", threads, n, ours))
            for who, wall in (("lasr", 20.0 / threads * 1.5), ("lasr-spare", 20.0 / threads * 1.2)):
                if threads > 1 or who == "lasr":
                    runs.append(ran("raster", who, "raster-raster", threads, n, wall, strategy="nested",
                                    peak_mib=1500, before_mib=200))
    runs += [ran("memory", "lasr-rs", case, 16, n, 2.0) for n in range(1, 6) for case in ("raster", "written")]
    for n in range(1, 6):
        counts = {"requests": 800, "retries": 1, "throttled": 0, "bytes": 1}
        runs.append(ran("remote", "lasr-rs", "defaults", 16, n, 30.0, status=0, kept=58_636_837,
                        io={"metadata": counts, "points": counts}))
        runs.append(ran("remote", "lasr-spare" if n % 2 else "lasr", "concurrent_files", 16, n, 150.0, status=0, npoints="58636837"))
    return [SETUP, *runs, DONE]


def of_terrain() -> list:
    runs = [CELLS | {"part": "alike", "case": "dtm", "way": way} for way in ("one", "chunks")]
    for n in range(1, 8):
        for threads, way in ((1, "one"), (8, "one"), (8, "chunks")):
            for who, wall in (("lasr", 3.0), ("lasr-spare", 2.5), ("lasr-rs", 2.0)):
                if threads > 1 or who != "lasr-spare":
                    peaks = {"peak_mib": 900} if who == "lasr-rs" else {"peak_mib": 1500, "before_mib": 200}
                    runs.append(ran("dtm", who, "dtm", threads, n, wall, file="tile", way=way, **peaks))
    return [SETUP, *runs, DONE]


def of_copc() -> list:
    runs = []
    for n in range(1, 6):
        for threads, who in ((1, "lasr"), (8, "lasr-spare"), (16, "lasr-spare")):
            for one, writer, wall, size in ((who, "branch", 100.0, 270), (who, "release", 80.0, 280),
                                            ("lasr-rs", None, 90.0 / threads, 271)):
                of = {"who": one, "case": "as it is", "strategy": writer, "threads": threads}
                runs.append(ran("tile", one, "as it is", threads, n, wall, strategy=writer, before_mib=200))
                runs.append(of | {"part": "made", "fields": {"bytes": size * 1_000_000, "copc": True}})
                if n == 1:
                    runs.append(of | {"part": "same points", "fields": {"same_points": "yes"}})
    return [SETUP | {"memory": "600M"}, *runs, DONE]


def copy(entries: list) -> list:
    return json.loads(json.dumps(entries))


class Tables(unittest.TestCase):
    def shown(self, module, entries: list, names: tuple, every=False, cut=False) -> str:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "a.log"
            path.write_text("".join(json.dumps(e) + "\n" for e in entries), "utf-8")
            log, out = module.Log(str(path), every, cut), io.StringIO()
            with contextlib.redirect_stdout(out):
                engine.tell(log)
                for name in names:
                    module.TABLES[name](log)
        return out.getvalue()

    def rows(self, text: str, start: str) -> list:
        """The last cells of the lines that begin so."""
        found = [line for line in text.splitlines() if line.startswith(start)]
        self.assertTrue(found, f"{start} in {text}")
        return [line.strip("| ").rsplit("| ", 1)[-1] for line in found]

    # The engine: QR-1 and QR-7.

    def tile(self, entries: list, **options) -> str:
        text = self.shown(engine, entries, ("tile",), **options)
        return self.rows(text, "| load: the engine / lasR | 8")[0]

    def budget(self, entries: list, **options) -> str:
        return self.rows(self.shown(engine, entries, ("memory",), **options), "| engine | file-load")[0]

    def test_a_whole_log_of_the_engine(self):
        self.assertEqual(self.tile(of_engine()), "yes")
        self.assertEqual(self.budget(of_engine()), "yes, in 7 runs")

    def test_lasr_on_one_cpu_more_decides_too(self):
        entries = of_engine()
        for e in entries:
            if e.get("who") == "lasr-spare":
                e["fields"]["wall_s"] = 1.9
        self.assertEqual(self.tile(entries), "no")
        entries = [e for e in of_engine() if e.get("who") != "lasr-spare"]
        self.assertIn("fewer than 5 rounds", self.tile(entries))

    def test_points_that_were_not_compared(self):
        entries = [e for e in of_engine() if e["part"] != "same"]
        self.assertIn("not compared", self.tile(entries))
        self.assertIn("not compared", self.budget(entries))
        entries[0] = SETUP | {"unchecked": True}
        self.assertIn("**The points were not compared**", self.shown(engine, entries, ()))

    def test_a_trial_and_a_cut_log(self):
        entries = of_engine()
        entries[0] = SETUP | {"on": "0-7"}
        self.assertIn("a trial", self.tile(entries))
        self.assertIn("a trial", self.budget(entries))
        self.assertIn("not judged", self.tile(of_engine(), every=True))
        cut = of_engine()[:-1]
        self.assertIn("**The log is cut**", self.shown(engine, cut, (), cut=True))
        self.assertNotIn("is cut", self.shown(engine, of_engine(), (), cut=True))
        self.assertIn("not every run", self.budget(cut, cut=True))
        with self.assertRaises(SystemExit):
            self.tile(cut)

    def test_the_peak_of_a_disturbed_round(self):
        entries = of_engine()
        entries[-2]["fields"]["peak_mib"], entries[-2]["watch"] = 9000, BUSY
        text = self.shown(engine, entries, ("memory",))
        self.assertIn("| 9000 |", text)
        self.assertEqual(self.budget(entries), "no")

    def test_too_few_runs_for_the_memory(self):
        entries = [e for e in of_engine() if e["part"] != "memory" or e["round"] < 5]
        self.assertEqual(self.budget(entries), "not judged: fewer than 5 runs, 4")
        next(e for e in entries if e["part"] == "memory")["fields"]["peak_mib"] = 9000
        self.assertEqual(self.budget(entries), "no")

    def test_the_targets_of_the_split(self):
        runs = [ran("split", "engine", "dtm", 4, n, 10.0 * target, chunks=64 // target, peak_mib=100 * n)
                | {"target": target} for n in range(1, 4) for target in engine.TARGETS]
        said = self.shown(engine, [SETUP, *runs, DONE], ("split",))
        for row in ("| 2 million, 32 pieces | 20.00 ", "| 32 million, 2 pieces | 320.00 "):
            self.assertIn(row, said)
        self.assertEqual(said.count("| 300 |"), 3)

    def test_a_log_that_was_added_to(self):
        once = of_engine()
        for entries in (once + once, once + once[1:], once[:-1] + once, once[1:]):
            with self.assertRaises(SystemExit):
                self.shown(engine, entries, (), cut=True)

    def test_a_peak_that_is_not_known(self):
        entries = of_engine()
        entries[-2]["fields"]["peak_mib"] = 0
        self.assertIn("not known", self.budget(entries))
        self.assertIn("| not known |", self.shown(engine, entries, ("memory",)))

    def test_rounds_that_others_disturbed(self):
        entries = of_engine()
        disturbed = [e for e in entries if e.get("who") == "engine" and e["part"] == "tile"][:3]
        for e in disturbed:
            e["watch"] = BUSY
        self.assertIn("fewer than 5 rounds", self.tile(entries))

    def test_a_missing_round_pairs_no_others(self):
        entries = of_engine()
        for e in entries:
            if e["part"] == "tile" and e["round"] >= 4:
                e["fields"]["wall_s"] *= 10
        gone = next(e for e in entries if e.get("who") == "lasr" and e["round"] == 3)
        entries.remove(gone)
        text = self.shown(engine, entries, ("tile",))
        self.assertIn("| 1.50 (1.50 to 1.50) | 6 of 7 |", text)

    # The program: QR-3, QR-5, QR-6 and QR-7.

    def raster(self, entries: list, **options) -> tuple:
        text = self.shown(whole, entries, ("raster",), **options).split("**QR-3")[1]
        cells = next(line for line in text.splitlines() if line.startswith("| 16 |")).split(" | ")
        return cells[3], cells[6].rstrip(" |")

    def scaling(self, entries: list) -> str:
        return self.rows(self.shown(whole, entries, ("scaling",)), "| the raster | 16")[0]

    def memory(self, entries: list, **options) -> str:
        return self.rows(self.shown(whole, entries, ("memory",), **options), "| raster | 16")[0]

    def test_a_whole_log_of_the_program(self):
        self.assertEqual(self.raster(of_whole()), ("yes", "yes"))
        self.assertEqual(self.scaling(of_whole()), "yes")
        self.assertEqual(self.memory(of_whole()), "yes, in 5 runs")
        self.assertIn("0.75 and 1.00 % of the 16.0 s", self.shown(whole, of_whole(), ("raster",)))

    def test_the_points_that_were_written(self):
        """What writes points has a verdict only when they are those of the tiles."""
        def written(entries: list) -> tuple:
            text = self.shown(whole, entries, ("scaling", "memory"))
            return (self.rows(text, "| the raster and the points | 16")[0],
                    self.rows(text, "| written | 16")[0])

        self.assertEqual(written(of_whole()), ("yes", "yes, in 5 runs"))
        without = [e for e in of_whole() if e["part"] != "points"]
        other = copy(of_whole())
        next(e for e in other if e["part"] == "points")["fields"]["same_points"] = "no"
        for entries, why in ((without, "were not compared"), (other, "not those of the tiles")):
            for verdict in written(entries):
                self.assertIn(why, verdict)
            # The raster alone has nothing to do with them.
            self.assertEqual((self.scaling(entries), self.memory(entries)), ("yes", "yes, in 5 runs"))

    def test_rasters_without_cells(self):
        entries = copy(of_whole())
        entries[1]["fields"] |= {"ours": "0", "lasr": "0"}
        for verdict in (*self.raster(entries), self.scaling(entries), self.memory(entries)):
            self.assertEqual(verdict, "not judged: the rasters have no cells")

    def test_no_run_of_lasr_on_one_cpu_more(self):
        entries = [e for e in of_whole() if e.get("who") != "lasr-spare"]
        self.assertIn("fewer than 5 rounds", self.raster(entries)[0])
        self.assertIn("no time of lasR on 16 CPUs and on 17", self.remote(entries)[2])
        # One strategy without it is enough.
        entries = of_whole()
        entries[-1:-1] = [ran("raster", "lasr", "raster-raster", 16, n, 9.0, strategy="other") for n in range(1, 8)]
        self.assertIn("fewer than 5 rounds", self.raster(entries)[0])
        entries = [e for e in of_terrain() if e.get("who") != "lasr-spare"]
        self.assertIn("fewer than 5 rounds", self.dtm(entries, 8))

    def test_cells_that_are_not_those_of_lasr(self):
        for field, value in (("differ", "41000"), ("alone", "1"), ("same_place", "no")):
            entries = copy(of_whole())
            entries[1]["fields"][field] = value
            for verdict in (*self.raster(entries), self.scaling(entries), self.memory(entries)):
                self.assertEqual(verdict, "not judged: the cells are not lasR's")

    def test_cells_that_differ_as_v21_says(self):
        for off, verdict in (("0", "yes"), ("1", "not judged: the cells are not lasR's")):
            entries = copy(of_whole())
            entries[1]["fields"] |= {"differ": "63", "beyond_1_mm": "72", "most": "1.8", "not_by_v21": off}
            self.assertEqual((self.raster(entries)[0], self.scaling(entries)), (verdict, verdict))
        # A cell with a value in one raster alone is not of V21, nor is another place.
        for field, value in (("alone", "1"), ("same_place", "no")):
            entries = copy(of_whole())
            entries[1]["fields"] |= {"not_by_v21": "0", field: value}
            self.assertEqual(self.scaling(entries), "not judged: the cells are not lasR's")

    def test_cells_compared_later(self):
        first, later = {"commit": "c", **CELLS["fields"], "differ": "63", "bytes": "9,8"}, {"not_by_v21": "0"}

        def told(change=None, setup=None, same=0):
            with tempfile.TemporaryDirectory() as at:
                logs = [[SETUP, {"part": "cells", "fields": first}, DONE],
                        [SETUP | (setup or {}), {"part": "cells", "fields": first | later | (change or {})}, DONE]]
                paths = [Path(at, name) for name in "ab"]
                for path, entries in zip(paths, logs):
                    path.write_text("\n".join(map(json.dumps, entries)), "utf-8")
                log = whole.Log(str(paths[0]), False, False)
                with mock.patch.object(whole.subprocess, "run", return_value=types.SimpleNamespace(returncode=same)):
                    whole.compared_later(log, str(paths[1]))
                return log.apart("raster")
        self.assertEqual(told(), "")
        self.assertEqual(told({"not_by_v21": "3"}), "the cells are not lasR's")
        for wrong in ({"change": {"differ": "64"}}, {"change": {"most": "2.0"}}, {"change": {"bytes": "9,7"}},
                      {"setup": {"changes": 1}}, {"same": 1}):
            with self.assertRaises(SystemExit):
                told(**wrong)

    @unittest.skipUnless(HAS_GDAL, "needs numpy and GDAL, as the image of tools/reference has them")
    def test_what_v21_explains(self):
        import numpy
        import cells
        # Two files, one above the other, that meet at y = 100: rows 9 and 10 of a raster
        # from (0, 110), and a third beside them from x = 10 on.
        at, boxes = (0.0, 1.0, 0.0, 110.0, 0.0, -1.0), [(0, 10, 100, 110), (0, 9.99, 90, 99.99), (10, 20, 90, 110)]
        for row, column, less, may in (
                (9, 3, -1, True), (9, 3, 1, False), (10, 3, 1, True), (10, 3, -1, False),
                (8, 3, -1, False), (11, 3, 1, False), (5, 9, -1, True), (5, 9, 1, False),
                (5, 10, 1, True), (5, 10, -1, False), (15, 9, -1, False), (9, 15, -1, False)):
            apart = numpy.zeros((21, 21))
            apart[row, column] = less
            found = cells.by_v21(apart, at, boxes)
            self.assertEqual((bool(found[row, column]), int(found.sum())), (may, int(may)), (row, column, less))

    def test_cells_that_were_given_up(self):
        entries = [e for e in of_whole() if e["part"] != "cells"]
        entries.insert(1, {"part": "given up", "of": "cells", "why": "it hung"})
        for verdict in (*self.raster(entries), self.scaling(entries), self.memory(entries)):
            self.assertIn("were not compared", verdict)

    def test_the_fastest_run_of_lasr_decides(self):
        entries = of_whole()
        for e in entries:
            if e.get("who") == "lasr-spare" and e["threads"] == 16:
                e["fields"]["wall_s"] = 1.2
        self.assertEqual(self.raster(entries)[0], "no")
        # One that was hardly timed may have been the fastest.
        entries = of_whole()
        for e in entries:
            if e.get("who") == "lasr-spare" and e["round"] > 2:
                e["watch"] = BUSY
        self.assertIn("fewer than 5 rounds", self.raster(entries)[0])

    def test_the_peak_beside_lasr(self):
        for ours, before, verdict in ((1400, 200, "no"), (1400, 50, "yes"), (1600, 50, "no"),
                                      (0, 200, "not judged: a peak is not known")):
            entries = of_whole()
            for e in entries:
                if e.get("part") == "raster" and e["who"] == "lasr-rs":
                    e["fields"]["peak_mib"] = ours
                if e.get("part") == "raster" and e["who"].startswith("lasr") and e["who"] != "lasr-rs":
                    e["fields"]["before_mib"] = before
            self.assertEqual(self.raster(entries)[1], verdict)

    def test_a_trial_of_the_program(self):
        entries = of_whole()
        entries[0] = SETUP | {"on": "0-7"}
        text = self.shown(whole, entries, tuple(whole.TABLES))
        self.assertNotIn(" yes |\n", text.split("**QR-5")[0])
        self.assertEqual(text.split("- Complete")[1].count("a trial"), 4)

    def test_a_peak_over_the_budget(self):
        entries = of_whole()
        one = next(e for e in entries if e["part"] == "memory")
        one["fields"]["peak_mib"], one["watch"] = 9000, BUSY
        self.assertEqual(self.memory(entries), "no")
        del one["fields"]["peak_mib"]
        self.assertIn("not known", self.memory(entries))

    def remote(self, entries: list) -> list:
        text = self.shown(whole, entries, ("remote",))
        return [line.rstrip(".").rsplit(": ", 1)[-1] for line in text.splitlines() if line.startswith("- ")]

    def ours(self, entries: list) -> list:
        return [e for e in entries if e["part"] == "remote" and e["who"] == "lasr-rs"]

    def test_the_remote_query(self):
        self.assertEqual(self.remote(of_whole()), ["yes"] * 4)

    def test_a_failed_run_of_ours(self):
        entries = copy(of_whole())
        one = self.ours(entries)[2]["fields"]
        one["status"] = 1
        one["io"]["points"]["retries"] = 1800
        complete, retries, slowest, _ = self.remote(entries)
        self.assertEqual((complete, retries, slowest), ("no", "no", "no"))
        # Without a report its requests are not known.
        del one["io"], one["kept"]
        complete, retries, slowest, _ = self.remote(entries)
        self.assertEqual((complete, slowest), ("no", "no"))
        self.assertIn("not known", retries)

    def test_too_few_points_of_ours(self):
        entries = of_whole()
        self.ours(entries)[0]["fields"]["kept"] -= 1
        complete, _, slowest, _ = self.remote(entries)
        self.assertEqual((complete, slowest), ("no", "no"))

    def test_an_incomplete_run_of_lasr(self):
        entries = of_whole()
        theirs = [e for e in entries if e["part"] == "remote" and e["who"] != "lasr-rs"]
        theirs[0]["fields"] |= {"npoints": "1000", "wall_s": 3.0}
        theirs[1]["fields"] |= {"status": 1, "wall_s": 2.0}
        text = self.shown(whole, entries, ("remote",))
        self.assertIn("lasR's best complete run 150.0 s", text)
        for e in theirs:
            e["fields"]["status"] = 1
        self.assertIn("there is no time of lasR", self.shown(whole, entries, ("remote",)))

    def test_runs_that_say_nothing_of_qr5(self):
        entries = of_whole()
        entries[0] = SETUP | {"query": whole.QUERY | {"rectangle": [0, 0, 1, 1]}}
        self.assertEqual(self.shown(whole, entries, ("remote",)).count("not the query of QR-5"), 4)
        short = [e for e in of_whole() if e.get("round", 0) < 5]
        self.assertEqual(self.shown(whole, short, ("remote",)).count("fewer than 5 runs"), 4)
        long = of_whole()
        self.ours(long)[0]["fields"]["wall_s"] = 100.0
        self.assertIn("a run took longer", self.remote(long)[-1])

    # The terrain: the exit of phase 3.

    def dtm(self, entries: list, threads: int, way="one chunk") -> str:
        return self.exit(entries, threads, way)[4]

    def exit(self, entries: list, threads: int, way="one chunk") -> list:
        text = self.shown(terrain, entries, ("dtm",)).split("**The exit")[1]
        line = next(line for line in text.splitlines() if line.startswith(f"| {way} | {threads} |"))
        return line.strip("| ").split(" | ")

    def timed(self, entries: list, way: str, seconds: float) -> list:
        """Ours on 8 threads takes so long in one of the two ways."""
        for e in entries:
            if e.get("who") == "lasr-rs" and e["way"] == way and e["threads"] == 8:
                e["fields"]["wall_s"] = seconds
        return entries

    def test_the_fastest_way_of_ours_decides(self):
        # lasR takes 2.5 s: one chunk alone is slower, and a sentence says so.
        entries = self.timed(self.timed(of_terrain(), "one", 5.0), "chunks", 1.5)
        self.assertEqual([self.dtm(entries, 8), self.dtm(entries, 8, "chunks")], ["the other way decides", "yes"])
        text = self.shown(terrain, entries, ("dtm",))
        self.assertIn("With 8 threads the pipeline that a user writes first", text)
        self.assertIn("takes 2.00 times as long", text)
        self.assertNotIn("a user writes first", self.shown(terrain, of_terrain(), ("dtm",)))
        entries = self.timed(entries, "chunks", 3.0)
        self.assertEqual(self.dtm(entries, 8, "chunks"), "no")

    def test_a_whole_log_of_terrain(self):
        for threads in (1, 8):
            row = self.exit(of_terrain(), threads)
            self.assertEqual((row[4], row[7]), ("yes", "yes"))
        row = self.exit(of_terrain(), 8, "chunks")
        self.assertEqual((row[4], row[7]), ("the other way decides",) * 2)

    def test_a_dtm_that_is_not_that_of_lasr(self):
        for field, value, holds in (("beyond_1_mm", "17", True), ("beyond_1_mm", "18", False),
                                    ("alone", "18", False), ("most", "0.2", False), ("most", "nan", False),
                                    ("same_place", "no", False), ("ours", "0", False), ("lasr", "0", False)):
            entries = copy(of_terrain())
            entries[1]["fields"][field] = value
            row = self.exit(entries, 1)
            for verdict in (row[4], row[7]):
                self.assertEqual(verdict, "yes" if holds else verdict)
                self.assertEqual(verdict.startswith("not judged"), not holds)
            # The run in chunks has cells of its own.
            self.assertEqual(self.dtm(self.timed(entries, "chunks", 1.5), 8, "chunks"), "yes")
        entries = [e for e in of_terrain() if e["part"] != "alike"]
        self.assertIn("were not compared", self.dtm(entries, 1))

    def test_a_difference_has_a_reason_or_none(self):
        entries = copy(of_terrain())
        self.assertNotIn("V296", self.shown(terrain, entries, ("alike",)))
        entries[1]["fields"]["most"] = "0.004"
        self.assertIn("V296", self.shown(terrain, entries, ("alike",)))
        entries[1]["case"] = "pit_fill"
        self.assertIn("**not known**", self.shown(terrain, entries, ("alike",)))

    def test_the_fastest_way_of_lasr_decides_for_the_dtm(self):
        for who in ("lasr", "lasr-spare"):
            entries = of_terrain()
            for e in entries:
                if e.get("who") == who and e["way"] == "chunks":
                    e["fields"]["wall_s"] = 1.0
            self.assertEqual([self.dtm(entries, 1), self.dtm(entries, 8), self.dtm(entries, 8, "chunks")],
                             ["yes", "no", "the other way decides"])
        entries = [e for e in of_terrain() if e.get("who") == "lasr-rs" or e.get("way") != "chunks"
                   or e["part"] == "alike"]
        self.assertIn("fewer than 5 rounds", self.dtm(entries, 8))

    def test_the_peak_of_the_dtm(self):
        entries = of_terrain()
        for e in entries:
            if e.get("who") == "lasr-rs":
                e["fields"]["peak_mib"] = 1400
        self.assertEqual(self.exit(entries, 1)[7], "no")
        for e in entries:
            e.get("fields", {}).pop("before_mib", None)
        self.assertIn("a peak is not known", self.exit(entries, 1)[7])

    # The tree tops: the exit of phase 4.

    def trees(self, entries: list, threads: int) -> str:
        text = self.shown(terrain, entries, ("trees",)).split("**The exit of phase 4")[1]
        return next(line for line in text.splitlines() if line.startswith(f"| tops | {threads} |")).split(" | ")[4]

    def of_trees(self) -> list:
        runs = [e | {"part": "trees", "case": "tops"} for e in copy(of_terrain())[1:-1]
                if "round" in e and e["way"] == "one"]
        fields = {"ours": 3708, "lasr": 3743, "shared": 3708}
        return [SETUP, {"part": "alike", "case": "tops", "way": "one", "fields": fields}, *runs, DONE]

    def test_the_tops_of_trees(self):
        self.assertEqual([self.trees(self.of_trees(), threads) for threads in (1, 8)], ["yes", "yes"])
        for fields in ({"shared": 3707}, {"lasr": 3800}, {"ours": 0, "lasr": 0, "shared": 0}):
            entries = self.of_trees()
            entries[1]["fields"] |= fields
            self.assertIn("not judged", self.trees(entries, 1))
        self.assertIn("not compared", self.trees([e for e in self.of_trees() if e["part"] != "alike"], 1))

    # When a part ends, and which rounds are thrown away.

    def test_a_part_ends_when_five_rounds_count(self):
        def rounds(disturbed: tuple) -> int:
            told = []
            bench = types.SimpleNamespace(had={}, write=told.append)
            for n in range(1, 8):
                # Of two processes the second is disturbed.
                bench.had.setdefault("tile", {})[n] = [False, n in disturbed]
                if engine.Bench.enough(bench, "tile"):
                    self.assertEqual(told, [{"part": "enough", "of": "tile", "rounds": n}])
                    return n
            return 0

        self.assertEqual([rounds(()), rounds((2,)), rounds((1, 3)), rounds((1, 3, 4))], [5, 6, 7, 0])

    def test_the_rounds_that_were_thrown_away(self):
        entries = of_engine()
        tile = [e for e in entries if e["part"] == "tile"]
        tile[0]["watch"] = tile[1]["watch"] = {"steal_pct": 0.0, "foreign_cpus": 3.0}
        tile[-1]["watch"] = {"steal_pct": 2.0, "foreign_cpus": 0.0}
        text = self.shown(engine, entries, ())
        self.assertIn("| tile | 7 | 2 | others used the machine: 2; the hypervisor took its CPU: 1 | 21 |", text)
        self.assertIn("| memory | 7 | 0 | - | 7 |", text)
        waited = ran("tile", "engine", "tile-load", 1, 1, 2.0, cpu_s=1.5)
        self.assertEqual(engine.disturbed_by(waited), "it waited for its CPU")

    def test_an_earlier_comparison_of_the_points(self):
        tiles = {"a.laz": "00"}
        whole_ = [SETUP | {"tiles": tiles, "image": engine.IMAGE},
                  *({"part": "same", "of": of} for of in ("tile", "file", "buffer", "grid")), DONE]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "check.log"

            def found(entries: list, commit="0" * 40) -> list:
                path.write_text("".join(json.dumps(e) + "\n" for e in entries), "utf-8")
                return engine.checked(str(path), commit, tiles)

            here = mock.patch.object(machine, "describe", return_value=MACHINE | {"memory_mib": 91_990})
            self.enterContext(here)
            self.assertEqual(found(whole_), ["buffer", "file", "grid", "tile"])
            for entries, commit in ((whole_, "1" * 40), (whole_[:-1], "0" * 40), (whole_[:2] + whole_[3:], "0" * 40),
                                    ([whole_[0] | {"changes": 1}, *whole_[1:]], "0" * 40),
                                    ([whole_[0] | {"tiles": {"a.laz": "01"}}, *whole_[1:]], "0" * 40),
                                    ([whole_[0] | {"machine": MACHINE | {"cpu": "two"}}, *whole_[1:]], "0" * 40),
                                    ([{k: v for k, v in whole_[0].items() if k != "machine"}, *whole_[1:]],
                                     "0" * 40),
                                    ([whole_[0] | {"image": "another"}, *whole_[1:]], "0" * 40)):
                with self.assertRaises(SystemExit):
                    found(entries, commit)

    def test_memory_is_judged_where_the_target_names_it(self):
        for module, log in ((engine, of_engine()), (whole, of_whole())):
            row = lambda entries: [line for line in self.shown(module, entries, ("memory",)).splitlines()
                                   if "runs |" in line or "not judged" in line]
            self.assertIn("yes, in ", " ".join(row(log)))
            fewer = [e | {"threads": 8} if e["part"] == "memory" else e for e in log]
            told = " ".join(row(fewer))
            self.assertIn("not judged: 8 threads and 4096 MiB, not 16 and 4096", told)
            self.assertNotIn("yes, in", told)
            high = copy(fewer)
            for e in high:
                if e["part"] == "memory":
                    e["fields"]["peak_mib"] = 9000
            self.assertNotIn("| no |", " ".join(row(high)))

    def test_each_script_starts_and_ends(self):
        """From its command line to its tables, without what measures: that comes between."""
        def begun(module, *options) -> str:
            with tempfile.TemporaryDirectory() as directory:
                for name in engine.TILES:
                    (Path(directory) / name).write_bytes(b"no tile")
                log = str(Path(directory) / "a.log")
                command = [module.__file__, "run", log, "--data", directory, "--cpus", "0", *options]
                out = io.StringIO()
                with mock.patch.object(engine, "each_part") as parts, mock.patch.object(engine.Bench, "index"), \
                        mock.patch.object(terrain.Terrain, "cut"), contextlib.redirect_stdout(out):
                    with mock.patch.object(sys, "argv", command):
                        module.main()
                    self.assertEqual(parts.call_count, 1)
                    with mock.patch.object(sys, "argv", [module.__file__, "tables", log]):
                        module.main()
                # The directories of the run are gone.
                self.assertEqual(len(list(Path(directory).iterdir())), 1 + len(engine.TILES))
                return out.getvalue()

        for module, options in ((engine, ["--unchecked", "--parts", "tile", "memory"]), (whole, []), (terrain, []), (copc, [])):
            text = begun(module, *options)
            self.assertIn("**A trial**, on the CPUs 0", text)
            self.assertIn("Machine: ", text)

    def test_the_peak_is_what_the_system_says(self):
        # The most is held at the end, after the program told its own peak.
        code = "print('RESULT wall_s=1 peak_mib=1', flush=True); a = bytearray(300 << 20); print('CHECK a=2')"
        done, most, is_bound = engine.measured([sys.executable, "-c", code])
        self.assertEqual((done.returncode, done.stdout.count("\n"), is_bound), (0, 2, False))
        self.assertTrue(300 <= most < 450, most)
        bench = types.SimpleNamespace(of_threads=lambda n: "0", write=lambda entry: None)
        run = engine.Bench.process(bench, [sys.executable, "-c", code], 1, part="x", who="engine")
        self.assertGreaterEqual(engine.peak(run), 300)
        # The same from a script that held 2 GiB before, and where its peak cannot be set back.
        script = ("import sys, pathlib, engine; a = bytearray(2 << 30); a[::4096] = bytes(1 << 19); del a\n"
                  "engine.RESET = pathlib.Path(sys.argv[1])\n"
                  "print(*engine.measured([sys.executable, '-c', sys.argv[2]])[1:])")
        for reset, least, most, is_bound in (("/proc/self/clear_refs", 300, 450, "False"), ("/no/such", 2048, 2300, "True")):
            done = subprocess.run([sys.executable, "-c", script, reset, code], check=True, text=True,
                                  capture_output=True, cwd=engine.ROOT / "tools/bench")
            found = done.stdout.split()
            self.assertTrue(least <= float(found[0]) < most and found[1] == is_bound, (reset, found))
        done = engine.measured([sys.executable, "-c", "import sys; sys.exit('no')"])[0]
        self.assertEqual((done.returncode, done.stderr), (1, "no\n"))
        with mock.patch.object(engine, "LIMIT", 1), self.assertRaises(engine.Hung):
            engine.measured(["sleep", "60"])

    def test_an_upper_bound_judges_nothing(self):
        entries = of_engine()
        for e in entries:
            if e["part"] == "memory":
                e["fields"]["peak_is_bound"] = True
        self.assertEqual(self.budget(entries), engine.BOUND)
        # Also one beyond the budget says nothing.
        next(e for e in entries if e["part"] == "memory")["fields"]["peak_mib"] = 9000
        self.assertEqual(self.budget(entries), engine.BOUND)
        self.assertIn("at most 9000", self.shown(engine, entries, ("memory",)))
        entries = of_whole()
        for e in entries:
            if e.get("who") == "lasr-rs":
                e["fields"]["peak_is_bound"] = True
        self.assertIn(engine.BOUND, self.shown(whole, entries, ("raster",)))

    def test_a_comparison_holds_for_the_same_code(self):
        git = lambda *command: subprocess.run(
            ["git", "-C", directory, "-c", "user.name=a", "-c", "user.email=a@example.org", *command],
            check=True, capture_output=True, text=True).stdout.strip()
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(engine, "ROOT", Path(directory)):
            git("init", "-q")
            commits = []
            for name in ("code.rs", "docs/a.md", "tools/bench/results/a.log", "spikes/a.log", "tools/bench/a.py"):
                path = Path(directory, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(name, "utf-8")
                git("add", "-A")
                git("commit", "-q", "-m", name)
                commits.append(git("rev-parse", "HEAD"))
            self.assertEqual([engine.same_code(commits[0], one) for one in (*commits, "1" * 40)],
                             [True] * 4 + [False] * 2)

    def test_copc_files(self):
        def verdicts(entries: list) -> list:
            text = self.shown(copc, entries, ("tile",))
            return [line.split(" | ")[4].strip() for line in text.split("D370:")[1].splitlines()
                    if "| as it is |" in line and "copc-stack" in line]

        self.assertEqual(verdicts(of_copc()), ["yes"] * 3)
        text = self.shown(copc, of_copc(), ("tile",))
        self.assertIn("| as it is | 8 | lasr-rs | 11.2 (11.2 to 11.2) | 90.0 (90.0 to 90.0) | 1000 | 271.0 | yes | 5 of 5 |", text)
        # Of the writer in v0.23 no verdict is given, though it is faster here on one thread.
        self.assertIn("| as it is | 1 | lasR v0.23 | 0.89 (0.89 to 0.89) |  |", text)

        def changed(change) -> list:
            entries = copy(of_copc())
            for e in entries:
                if e.get("threads") == 8:
                    change(e)
            return verdicts(entries)

        def slow(e):
            if "round" in e and e["who"] == "lasr-rs":
                e["fields"]["wall_s"] = 101.0

        def lost(who):
            return lambda e: e["fields"].update(same_points="no") if e["part"] == "same points" and e["who"] == who else None

        def plain(e):
            if e["part"] == "made" and e["who"] == "lasr-rs":
                e["fields"]["copc"] = False

        def disturbed(e):
            if e.get("round") == 1:
                e["watch"] = BUSY

        self.assertEqual(changed(slow), ["yes", "no", "yes"])
        for change, why in ((lost("lasr-rs"), "the points of the file are not those of the tile"),
                            (lost("lasr-spare"), "the points of lasR's file are not those of the tile"),
                            (plain, "the file is not COPC"), (disturbed, "fewer than 5 rounds count")):
            self.assertEqual(changed(change), ["yes", f"not judged: {why}", "yes"])
        shuffled = [e | {"case": "shuffled"} if e.get("case") else e for e in of_copc() if e.get("threads") != 16]
        shuffled = [e | {"part": "orders"} if e["part"] == "tile" else e for e in shuffled]
        for same, told in (("yes", "| yes |"), ("no", "not judged: the tile shuffled has not the points")):
            source = {"part": "source", "case": "shuffled", "fields": {"same_points": same}}
            self.assertIn(told, self.shown(copc, [shuffled[0], source, *shuffled[1:]], ("orders",)).split("D370:")[1])
        entries = [e for e in of_copc() if e["part"] != "same points" or e["threads"] != 16]
        self.assertEqual(verdicts(entries)[2], "not judged: the points of the file were not compared with the tile's")
        entries = of_copc()
        entries[0] = entries[0] | {"on": "0-7"}
        self.assertEqual(verdicts(entries), ["not judged: a trial, on CPUs that were given"] * 3)

    def test_every_second_round_runs_backwards(self):
        for n, order in ((1, [0, 1, 2]), (2, [2, 1, 0])):
            ran_in = []
            engine.in_turn(n, [lambda i=i: ran_in.append(i) for i in range(3)])
            self.assertEqual(ran_in, order)



class Machines(unittest.TestCase):
    """What the scripts take from a machine, on trees like that of its system."""

    def ordered(self, cpus: list, fast="", nodes=True) -> dict:
        """The order on a machine given as (CPUs of the core, those of the cache, its size) for
        each CPU, without a cache when that is None."""
        with tempfile.TemporaryDirectory() as directory:
            for cpu, (core, shared, size) in enumerate(cpus):
                of = Path(directory) / f"system/cpu/cpu{cpu}"
                (of / "topology").mkdir(parents=True)
                (of / "topology/thread_siblings_list").write_text(f"{core}\n", "utf-8")
                if nodes:
                    (of / "node0").mkdir()
                if shared:
                    (of / "cache/index3").mkdir(parents=True)
                    (of / "cache/index3/shared_cpu_list").write_text(f"{shared}\n", "utf-8")
                    (of / "cache/index3/size").write_text(f"{size}K\n", "utf-8")
            if fast:
                (Path(directory) / "cpu_core").mkdir()
                (Path(directory) / "cpu_core/cpus").write_text(f"{fast}\n", "utf-8")
            with mock.patch.dict(os.environ, {"DEVICES": directory}):
                return machine.order()

    def test_two_groups_the_larger_cache_first(self):
        small, large = ("0-7,16-23", 32_768), ("8-15,24-31", 98_304)
        found = self.ordered([(f"{n % 16},{n % 16 + 16}", *(small if n % 16 < 8 else large)) for n in range(32)])
        self.assertEqual((found["cores"], found["logical"]), (16, 32))
        self.assertEqual(found["order"], [*range(8, 16), *range(8), *range(24, 32), *range(16, 24)])
        self.assertEqual([one["cache_mib"] for one in found["groups"]], [96, 32])
        self.assertEqual(machine.ranges(found["order"][:8]), "8-15")
        self.assertEqual(machine.ranges(found["order"][:17]), "0-15,24")

    def test_a_system_that_says_nothing_of_caches(self):
        found = self.ordered([(f"{n - n % 2}-{n - n % 2 + 1}", None, 0) for n in range(8)], nodes=False)
        self.assertEqual(found["order"], [0, 2, 4, 6, 1, 3, 5, 7])
        self.assertEqual(len(found["groups"]), 1)

    def test_the_performance_cores_alone(self):
        found = self.ordered([(f"{n - n % 2}-{n - n % 2 + 1}" if n < 4 else f"{n}", "0-7", 36_864)
                              for n in range(8)], fast="0-3")
        self.assertEqual((found["order"], found["cores"], found["logical"]), ([0, 2, 1, 3], 2, 4))

    def test_what_a_machine_lacks(self):
        desk = {"logical": 32, "total": 62_000, "available": 56_000, "work": 31_000}
        for piece in machine.NEEDS:
            self.assertEqual(machine.enough(piece, desk), [])
        for lack, pieces in (({"logical": 16}, {"exits", "raster", "readers", "copc"}),
                             ({"work": 5_000}, set(machine.NEEDS) - {"readers", "copc", "copc-orders", "hosts", "octree"}),
                             ({"available": 25_000}, {"octree"})):
            found = {piece for piece in machine.NEEDS if machine.enough(piece, desk | lack)}
            self.assertEqual(found, pieces)

    def test_rows_and_budgets_from_the_machine(self):
        self.assertEqual(machine.rows((1, 4, 8, 16), 32), [1, 4, 8, 16])
        self.assertEqual(machine.rows((1, 4, 8, 16), 12), [1, 4, 8])
        self.assertEqual(machine.budgets((1024, 4096, 16384), 64_000), [1024, 4096, 16384])
        self.assertEqual(machine.budgets((1024, 4096, 16384), 16_000), [1024, 4096])

    def test_the_check_starts_the_scripts_of_each_piece(self):
        night = (engine.ROOT / "tools/bench/night.sh").read_text("utf-8")
        ran = {(script, parts) for script, parts in re.findall(r'measure \S+ (\w+) "([^"$]+)"', night)}
        ran.add(("whole", re.search(r'parts="(cells raster memory remote)"', night)[1]))
        self.assertEqual(ran, {one for scripts in machine.SCRIPTS.values() for one in scripts})
        self.assertEqual(set(machine.SCRIPTS) | {"readers", "hosts", "octree"}, set(machine.NEEDS))
        with tempfile.TemporaryDirectory() as directory:
            docker = Path(directory) / "docker"
            docker.write_text("#!/bin/sh\n", "utf-8")
            docker.chmod(0o755)
            path = {"PATH": f"{directory}:{os.environ['PATH']}", "CPUS": "0"}
            with mock.patch.object(machine, "WORK_IN", directory), \
                    mock.patch.dict(os.environ, path | {"WORK_IN": directory}):
                self.assertEqual(machine.begun(list(machine.NEEDS)), [])
                # An argument that a script does not know, and an image that is not there.
                with mock.patch.dict(machine.SCRIPTS, {"copc": (("copc", "nosuch"),)}):
                    self.assertIn("invalid choice: 'nosuch'", machine.begun(["copc"])[0])
                docker.write_text("#!/bin/sh\necho no such image >&2; exit 1\n", "utf-8")
                self.assertIn("does not begin: no such image", machine.begun(["surfaces"])[0])
            self.assertEqual([one.name for one in Path(directory).iterdir()], ["docker"])

    def test_an_older_python_is_told(self):
        text = (engine.ROOT / "tools/bench/machine.py").read_text("utf-8")
        for name in ("machine", "engine", "whole", "terrain_time", "copc", "hosts"):
            # What an older one cannot even read would keep it from telling.
            ast.parse((engine.ROOT / f"tools/bench/{name}.py").read_text("utf-8"), feature_version=(3, 10))
        with mock.patch.object(sys, "version_info", (3, 10, 12)), mock.patch.object(sys, "version", "3.10.12 (main)"):
            with self.assertRaises(SystemExit) as end:
                exec(compile(text, "machine.py", "exec"), {"__name__": "machine", "__file__": __file__})
        self.assertEqual(end.exception.code, "Python 3.11 or later is needed, and this is 3.10.12")

    def test_no_directory_to_work_in(self):
        self.assertFalse(machine.usable("/nowhere/at/all"))
        with tempfile.TemporaryDirectory() as directory:
            self.assertTrue(machine.usable(directory))

    def test_figures_of_two_machines(self):
        self.assertTrue(machine.same(MACHINE, MACHINE | {"system": "Linux 8", "memory_mib": 91_000}))
        for other in ({"cpu": "two"}, {"logical": 32}, {"virtual": "wsl"}):
            self.assertFalse(machine.same(MACHINE, MACHINE | other))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            print(machine.told(MACHINE), machine.look(MACHINE | {"virtual": "wsl", "cores": 16}))
        self.assertIn("one, 18 cores, 36 logical CPUs, 90 GiB of memory", out.getvalue())
        self.assertIn("WSL", out.getvalue())
        self.assertIn("fewer than 17 cores", out.getvalue())


DOCKER = """#!/usr/bin/env bash
# Its container is a process of its own, which only `rm` ends.
of=$(dirname "$0")/containers
case $1 in
run)
    [ "${!#}" != true ] || exit 0
    while [ "$1" != --name ]; do shift; done
    setsid sleep 300 > /dev/null 2>&1 &
    echo $! > "$of/$2"
    trap "" INT
    while kill -0 "$(cat "$of/$2" 2> /dev/null)" 2> /dev/null; do sleep 0.1; done
    exit 137
    ;;
rm) [ -z "${HANGS:-}" ] || exec sleep 300
    [ ! -f "$of/$3" ] || { kill -KILL "$(cat "$of/$3")"; mv "$of/$3" "$of/../ended"; } ;;
esac
"""
READER = """#!/usr/bin/env bash
case "$*" in *" --warmup 0 --variants stream-zc") echo "REFERENCE of points=5 end"; exit ;; esac
echo $$ > "$(dirname "$0")/../../../containers/reader"
exec sleep 300
"""


class Settings(unittest.TestCase):
    """What a script says before it does anything, and that it leaves nothing then."""

    def begun(self, script: str, out: str, directory: str, **settings) -> tuple:
        environment = {key: value for key, value in os.environ.items()
                       if key not in ("CPUS", "ROUNDS", "PASSES", "TRIAL", "RUNS", "LASR_RS_DATA", "NOTHING")}
        # What comes after the settings ends at once: these tiles are not there.
        done = subprocess.run([engine.ROOT / f"tools/bench/{script}.sh", out, f"{directory}/none"], text=True,
                              capture_output=True, check=False, env=environment | settings)
        self.assertNotEqual(done.returncode, 0)
        return done.returncode, done.stderr

    def test_the_settings_of_a_shell(self):
        with tempfile.TemporaryDirectory() as directory:
            out = f"{directory}/out"
            for script in ("night", "engine", "whole", "terrain_time", "copc"):
                for path, settings, said in (
                        ("/exits", {}, "/exits is in the root of the disk: RUNS was empty"),
                        (out, {"RUNS": ""}, "RUNS, '', is no directory"),
                        (out, {"RUNS": f"{directory}/no"}, "is no directory: first the block"),
                        (out, {"LASR_RS_DATA": ""}, "LASR_RS_DATA, '', is no directory"),
                        (out, {"CPUS": "0-7"}, "no verdict would be judged: CPUS is set, 0-7. Unset it"),
                        (out, {"ROUNDS": "4", "PASSES": "1"}, "ROUNDS is 4, and 5 is the least; PASSES is 1")):
                    status, text = self.begun(script, path, directory, **settings)
                    self.assertEqual(status, 2, text)
                    self.assertIn(said, text)
                    self.assertFalse(Path(out).exists())
                points = "ROUNDS is 0, and 5 is the least" if script == "night" else "only the points are compared"
                for settings, said in (({}, "processors as each run has threads, 7 rounds: the verdicts are judged"),
                                       ({"CPUS": "0", "TRIAL": "1"}, "a trial, of which no verdict is judged: CPUS is set, 0"),
                                       ({"ROUNDS": "0"}, points)):
                    _, text = self.begun(script, out, directory, **settings)
                    self.assertIn(said, text)
                    self.assertEqual(Path(out).exists(), "not begun" not in text)
                    if Path(out).exists():
                        Path(out).rmdir()


class Stops(unittest.TestCase):
    """Ctrl-C, as a terminal sends it, while a made program or container runs that would last
    five minutes: one of each kind."""

    def stopped(self, command: list, waits_for: str, more: dict, is_left=False) -> tuple:
        """The status and what was said, once nothing is left of it."""
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            (base / "containers").mkdir()
            (base / "work").mkdir()
            (base / "tiles").mkdir()
            for name in engine.TILES:
                (base / "tiles" / name).write_bytes(b"no tile")
            git = shutil.which("git")
            for name, text in {
                "docker": DOCKER, "cargo": f"#!/bin/sh\n[ x$SLOW != x ] || case $* in *--no-run*|build*) exit 0;; esac\n"
                                           f"echo $$ > {base}/containers/cargo; exec sleep 300\n",
                "git": f'#!/bin/sh\n[ "$1" = status ] || exec {git} "$@"\n',
                "target/release/examples/readers": READER}.items():
                (base / name).parent.mkdir(parents=True, exist_ok=True)
                (base / name).write_text(text, "utf-8")
                (base / name).chmod(0o755)
            environment = os.environ | {"PATH": f"{base}:{os.environ['PATH']}", "WORK_IN": str(base / "work"),
                                        "TMPDIR": str(base / "work"), "CPUS": "0", "TRIAL": "1",
                                        "CARGO_TARGET_DIR": str(base / "target")} | \
                {key: value.replace("@", directory) for key, value in more.items()}
            (base / "replay").mkdir()
            ours, theirs = pty.openpty()
            process = subprocess.Popen([directory if one == "@" else one.replace("@/", f"{directory}/") for one in command], cwd=engine.ROOT,
                                       env=environment, stdin=theirs, stdout=theirs, stderr=theirs,
                                       start_new_session=True,
                                       preexec_fn=lambda: fcntl.ioctl(0, termios.TIOCSCTTY, 0))
            os.close(theirs)
            said = []

            def read():
                with contextlib.suppress(OSError):
                    while part := os.read(ours, 4096):
                        said.append(part)
            reading = threading.Thread(target=read)
            reading.start()
            until = time.monotonic() + 60
            while not (there := list((base / "containers").glob(waits_for))):
                self.assertIsNone(process.poll(), b"".join(said))
                self.assertLess(time.monotonic(), until, b"".join(said))
                time.sleep(0.05)
            time.sleep(0.3)
            ran = int(there[0].read_text("utf-8"))
            begun = time.monotonic()
            os.write(ours, b"\x03")
            status = process.wait(60)
            self.assertLess(time.monotonic() - begun, 15)
            time.sleep(1.2)  # the `sleep 1` of what watches the frequency
            if is_left:
                os.kill(ran, signal.SIGKILL)
                time.sleep(0.2)
            for left in (lambda: os.kill(ran, 0), lambda: os.killpg(process.pid, 0)):
                self.assertRaises(ProcessLookupError, left)
            reading.join(10)
            os.close(ours)
            self.assertEqual(list((base / "work").iterdir()), [])
            kept = {path.name: path.read_text("utf-8") for path in (base / "out").rglob("*") if path.is_file()} \
                if (base / "out").exists() else {}
            return status, b"".join(said).decode().replace(directory, "@"), kept

    def test_a_reader(self):
        # The five sizes of batch go on after one that fails, unless the script stops.
        command = ["tools/bench/readers.sh", "@/tiles/a.laz", "/rlib", "/bin", "1"]
        status, said, _ = self.stopped(command, "reader", {"PARTS": "batches", "BATCH_THREADS": "1"})
        self.assertEqual(status, 130, said)
        self.assertIn("stopped by hand", said)
        self.assertNotIn("== done", said)

    def test_a_container_of_the_readers(self):
        command = ["tools/bench/readers.sh", "@/tiles/a.laz", "/rlib", "/bin", "1"]
        status, said, _ = self.stopped(command, "lasr-rs-readers-*", {"PARTS": "checks series", "LASR_IMAGE": "one"})
        self.assertEqual(status, 130, said)
        self.assertIn("stopped by hand", said)
        self.assertNotIn("== series", said)

    def test_a_piece_of_the_night(self):
        # The functions of night.sh around a real script. night.sh itself is not started.
        night = (engine.ROOT / "tools/bench/night.sh").read_text("utf-8")
        functions = (night[night.index("# After Ctrl-C the piece"):night.index("# Nothing is begun before")] +
                     night[night.index("status=0\n"):night.index("# The readers of phase 1")])
        functions = "\n".join(line for line in functions.splitlines() if "machine.py show" not in line)
        text = ('set -euo pipefail\nOUT=$1/out TILES=$1/tiles pieces=(copc rest)\nmkdir "$OUT"\n' + functions +
                '\nmeasure copc copc tile\necho "the next piece"\n')
        status, said, kept = self.stopped(["bash", "-c", text, "night", "@"], "lasr-rs-*", {})
        self.assertEqual(status, 130, said)
        self.assertNotIn("the next piece", said)
        self.assertNotIn("Traceback", said)
        self.assertIn('to go on, with another OUT: TRIAL=1 CPUS=0 PIECES="copc rest" tools/bench/night.sh OUT @/tiles', said)
        self.assertIn("copc.py tables --cut @/out/copc/copc.log", said)
        self.assertIn('"part": "setup"', kept["copc.log"])

    def test_a_build_of_the_night(self):
        night = (engine.ROOT / "tools/bench/night.sh").read_text("utf-8")
        text = ('set -euo pipefail\nOUT=$1/out TILES=$1/tiles pieces=(copc)\nmkdir "$OUT"\n' +
                night[night.index("# After Ctrl-C the piece"):night.index("status=0\n")] + 'echo "went on"\n')
        status, said, _ = self.stopped(["bash", "-c", text, "night", "@"], "cargo", {"SLOW": "1"})
        self.assertEqual(status, 130, said)
        self.assertIn('to go on, with another OUT: TRIAL=1 CPUS=0 PIECES="copc" tools/bench/night.sh OUT @/tiles', said)
        self.assertNotIn("went on", said)

    def test_a_docker_that_hangs(self):
        readers = ["tools/bench/readers.sh", "@/tiles/a.laz", "/rlib", "/bin", "1"]
        for command, waits_for, more in ((readers, "lasr-rs-readers-*", {"PARTS": "checks", "LASR_IMAGE": "one"}),
                                         (["tools/bench/copc.sh", "@/out", "@/tiles"], "lasr-rs-*", {})):
            status, said, _ = self.stopped(command, waits_for, {"HANGS": "1", "RM_LIMIT": "1"} | more, is_left=True)
            self.assertEqual(status, 130, said)
            self.assertRegex(said, r"docker did not end the container lasr-rs-[\w-]+, which may be left")
            self.assertIn("stopped by hand", said)

    def test_the_replay(self):
        command = ["tools/bench/engine.sh", "@/out", "@/tiles"]
        # The cargo of the replay is the made one that sleeps.
        status, said, kept = self.stopped(command, "cargo", {"NOTHING": "1", "UNCHECKED": "1", "LASR_RS_DATA": "@"})
        self.assertEqual(status, 130, said)
        self.assertIn("stopped by hand in the replay", said)
        self.assertIn("tables.md", kept)

    def test_the_hosts(self):
        command = [sys.executable, "tools/bench/hosts.py", "run", "@/a.log", "--hosts", "--runs", "absent",
                   "--tiles", "one=@/git"]
        status, said, _ = self.stopped(command, "cargo", {})
        self.assertEqual(status, 130, said)
        self.assertNotIn("Traceback", said)


if __name__ == "__main__":
    unittest.main()
