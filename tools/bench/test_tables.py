#!/usr/bin/env python3
"""Tests of the verdicts of the tables: logs as the scripts write them, whole and then
with one thing wrong, which no target may be met with.

    python3 tools/bench/test_tables.py
"""

import contextlib
import io
import json
import os
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

import engine
import machine
import terrain_time as terrain
import whole

MACHINE = {"cpu": "one", "cores": 18, "logical": 36, "groups": ["0-35: 24 MiB"], "memory_mib": 92_000,
           "system": "Linux 7", "virtual": "none", "governor": "performance"}
SETUP = {"part": "setup", "commit": "0" * 40, "changes": 0, "at": "now", "machine": MACHINE,
         "on": "own", "rounds": 7, "unchecked": False, "query": whole.QUERY}
DONE = {"part": "done", "at": "now"}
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
        for lack, pieces in (({"logical": 16}, {"exits", "raster", "readers"}),
                             ({"work": 5_000}, set(machine.NEEDS) - {"readers", "hosts", "octree"}),
                             ({"available": 25_000}, {"octree"})):
            found = {piece for piece in machine.NEEDS if machine.enough(piece, desk | lack)}
            self.assertEqual(found, pieces)

    def test_rows_and_budgets_from_the_machine(self):
        self.assertEqual(machine.rows((1, 4, 8, 16), 32), [1, 4, 8, 16])
        self.assertEqual(machine.rows((1, 4, 8, 16), 12), [1, 4, 8])
        self.assertEqual(machine.budgets((1024, 4096, 16384), 64_000), [1024, 4096, 16384])
        self.assertEqual(machine.budgets((1024, 4096, 16384), 16_000), [1024, 4096])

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


if __name__ == "__main__":
    unittest.main()
