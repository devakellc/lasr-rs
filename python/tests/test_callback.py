"""The points in Python: `callback` (ST-44). It needs NumPy."""

import threading
import unittest
from pathlib import Path
from unittest import mock

import numpy

import lasrust

TILES = Path(__file__).resolve().parents[2] / "tests/data/synthetic/edges/tiles"


def both(*stages, chunk=0, threads=4):
    pipeline = sum(stages, lasrust.Pipeline())
    pipeline.set_chunk(chunk)
    return pipeline.execute(TILES, threads=threads)["data"]


class Callback(unittest.TestCase):
    def test_the_function_of_a_script(self):
        seen = []

        def collect(data, seen=seen):
            times = data.get("gpstime")
            if times is not None and len(times):
                seen.append(float(times.max()))

        pipeline = lasrust.Pipeline()
        pipeline += lasrust.reader_rectangles([-1e9], [-1e9], [1e9], [1e9])
        pipeline += lasrust.callback(collect, expose="xyzt", drop_buffer=True, no_las_update=True)
        pipeline += lasrust.summarise(metrics=["gpstime_max"])
        ran = pipeline.execute([str(TILES)])
        # All of it was None.
        self.assertEqual([list(one) for one in ran["data"]], [["summary"]])
        newest = ran["data"][0]["summary"]["metrics"]["gpstime_max"][0]
        self.assertAlmostEqual(max(seen), newest, delta=1e-6 * abs(newest))

    def test_the_arrays(self):
        kept = []
        added = lasrust.add_attribute("short", "HAG", "", 0.01) + lasrust.edit_attribute(
            attribute="HAG", value=2.5
        )
        both(added, lasrust.callback(kept.append, "*", drop_buffer=True))
        self.assertEqual(sum(len(one["X"]) for one in kept), 225)
        self.assertEqual(
            {str(values.dtype) for one in kept for values in one.values()}, {"float64"}
        )
        asked = {"Z", "gpstime", "HAG", "Intensity", "Classification", "Withheld"}
        self.assertLessEqual(asked, set(kept[0]))
        intensity = numpy.concatenate([one["Intensity"] for one in kept])
        self.assertTrue(intensity.any() and (intensity % 1 == 0).all())
        for one in kept:
            # They are there after the run, and belong to whoever has them.
            self.assertTrue(numpy.allclose(one["HAG"], 2.5))
            one["Z"] += 1

    def test_what_it_returns(self):
        caller = threading.current_thread()

        def count(data):
            self.assertIs(threading.current_thread(), caller)
            self.assertEqual({len(values) for values in data.values()}, {len(data["X"])})
            return len(data["X"]) or None

        first, second, summary = both(
            lasrust.callback(count, drop_buffer=True),
            lasrust.callback(lambda data: sorted(data), ["Z", "none", "c"], no_las_update=True),
            lasrust.summarise(),
            chunk=40,
        )
        # In the order of the chunks, those without points too.
        again = both(lasrust.callback(count, drop_buffer=True), chunk=40, threads=1)
        self.assertEqual([first], again)
        self.assertIn(None, first["callback"])
        self.assertEqual(sum(filter(None, first["callback"])), summary["summary"]["npoints"])
        self.assertEqual(second["callback"], [["Classification", "Z"]] * len(first["callback"]))

    def test_more_arguments(self):
        given = []
        both(lasrust.callback(lambda data, *more: given.append(more), "z", [2, "a"]))
        self.assertEqual(given, [(2, "a")] * 2)
        with self.assertRaisesRegex(TypeError, "a tuple or a list"):
            lasrust.callback(len, args="ab")

    def test_errors(self):
        with self.assertRaisesRegex(ZeroDivisionError, "division"):
            both(lasrust.callback(lambda data: 1 / 0))
        with self.assertRaisesRegex(TypeError, "no_las_update"):
            both(lasrust.callback(lambda data: data))
        kept = both(lasrust.callback(lambda data: {"n": 1}, no_las_update=True))
        self.assertEqual(kept, [{"callback": [{"n": 1}] * 2}])
        with self.assertRaisesRegex(TypeError, "not a function"):
            lasrust.callback("print")
        with self.assertRaisesRegex(lasrust.PipelineError, "'q', which names no attribute"):
            both(lasrust.callback(len, "xq"))
        twice = lasrust.callback(len)
        with self.assertRaisesRegex(lasrust.PipelineError, "twice"):
            both(twice, twice)
        with (
            mock.patch("lasrust._stages.find_spec", return_value=None),
            self.assertRaisesRegex(ImportError, "pip install numpy"),
        ):
            lasrust.callback(len)

    def test_without_a_run(self):
        pipeline = lasrust.callback(len)
        self.assertFalse(lasrust.pipeline_info(pipeline).streamable)
        self.assertEqual(len(pipeline.plan(TILES)["chunks"]), 2)
        path = Path(pipeline.write_json())
        self.addCleanup(path.unlink)
        self.assertIn('"fun": null', path.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
