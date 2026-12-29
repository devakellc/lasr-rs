"""The functions for the stages, against the JSON of pylasr."""

import json
import re
import tempfile
import unittest
from pathlib import Path

import cases

import lasrust
from lasrust import _run

ROOT = Path(__file__).resolve().parents[2]
CLOUD = ROOT / "tests/data/synthetic/pdrf6/dataset.las"
# Keys that only pylasr writes, without effect here, and that only lasrust writes.
PASSED_OVER = {"experimental_writer"}
ADDED = {"rigidness"}
# What pylasr's fork reads out of `aoi` the engine does itself.
OF_AOI = {"xmin", "ymin", "xmax", "ymax"}


def warnings_of(made):
    """What the engine says of a pipeline, on a file that it does not open."""
    return _run.describe({**made, "processing": {**made["processing"], "files": ["a.las"]}})[
        "warnings"
    ]


def comparable(stage):
    left_out = PASSED_OVER | ADDED | (OF_AOI if "aoi" in stage else set())
    kept = {key: value for key, value in stage.items() if key not in left_out}
    # Its default is one empty condition.
    kept["filter"] = [one for one in kept["filter"] if one]
    return kept


class Stages(unittest.TestCase):
    maxDiff = None

    def test_the_json_is_that_of_pylasr(self):
        golden = json.loads(cases.GOLDEN.read_text(encoding="utf-8"))
        for call in cases.PYLASR + cases.FORK:
            with self.subTest(call):
                ours = [comparable(one) for one in cases.made(call, lasrust)["pipeline"]]
                self.assertEqual(ours, [comparable(one) for one in golden.pop(call)])
        self.assertEqual(set(golden), {"lasR", "fork"})

    def test_the_engine_takes_each(self):
        for call in cases.PYLASR + cases.FORK + cases.OURS:
            if "local_maximum_raster" in call and "Z > 3" in call:
                with self.assertRaisesRegex(lasrust.PipelineError, "`filter` cannot choose"):
                    warnings_of(cases.made(call, lasrust))
                continue
            with self.subTest(call):
                self.assertEqual(warnings_of(cases.made(call, lasrust)), [])

    def test_every_stage_and_every_key_of_the_guide(self):
        guide = (ROOT / "docs/pipelines.md").read_text(encoding="utf-8")
        guide = guide.split("\n## The stages\n")[1].split("\n## ")[0]
        documented = {}
        for section in re.split(r"\n### ", guide)[1:]:
            name = re.match(r"`(\w+)`", section)[1]
            table = section.split("| Key | Default | Meaning |\n|---|---|---|\n")[1:]
            rows = table[0].split("\n\n")[0].splitlines() if table else []
            documented[name] = {
                key for row in rows for key in re.findall(r"`(\w+)`", row.split("|")[1])
            }
        self.assertGreater(len(documented), 30)
        written = {}
        for call in cases.PYLASR + cases.FORK + cases.OURS:
            for stage in cases.made(call, lasrust)["pipeline"]:
                written.setdefault(stage["algoname"], set()).update(stage)
        # Two names of one stage, and one key that stands for three.
        written["remove_attribute"] |= written.pop("remove_attributes")
        written["keep_attributes"] = {"keep"}
        written["classify_with_ivf"].add("res")
        for name, keys in documented.items():
            with self.subTest(name):
                self.assertLessEqual(keys, written.get(name, set()))

    def test_wrong_arguments(self):
        for call in (
            "delete_points()",
            'write_copc("points.laz")',
            'write_copc("points.copc.laz", density="most")',
            "reader_circles([1, 2], [3], [4])",
            "reader_rectangles([1], [2], [3], [4, 5])",
            "classify_with_ivf([1, 2])",
            "load_matrix([1, 2])",
            "focal(rasterize(1, 1) + rasterize(1, 1), 3)",
            "focal(Pipeline(), 3)",
            "reader_polygons([[0, 0], [1, 1]])",
            'reader_polygons("")',
        ):
            with self.subTest(call), self.assertRaises(ValueError):
                eval(call, vars(lasrust).copy())
        with self.assertRaises(TypeError):
            lasrust.focal(3, 3)

    def test_polygons(self):
        ring = [(0, 0), (9, 0), (9, 9.5), (0, 0)]

        class Shape:
            wkt = "POLYGON ((0 0, 1 0, 1 1, 0 0))"

        for given, wkt in (
            ([ring], "POLYGON ((0.0 0.0, 9.0 0.0, 9.0 9.5, 0.0 0.0))"),
            ([[ring]], "MULTIPOLYGON (((0.0 0.0, 9.0 0.0, 9.0 9.5, 0.0 0.0)))"),
            (Shape(), Shape.wkt),
        ):
            made = lasrust.reader_polygons(given).to_dict()
            self.assertEqual(made["pipeline"][0]["aoi"], wkt)
            self.assertEqual(warnings_of(made), [])

    def test_numbers_of_numpy(self):
        class Number(float):
            """As one of `numpy`, which the tests do without: `float32` is no `float`."""

            def tolist(self):
                return float(self)

        class Other:
            def tolist(self):
                return 2.5

        ran = lasrust.classify_with_ivf(Other()) + lasrust.sampling_voxel(Number(3))
        path = Path(ran.write_json())
        self.addCleanup(path.unlink)
        ran = json.loads(path.read_bytes())["pipeline"]
        self.assertEqual((ran[1]["res_z"], ran[2]["res"]), (2.5, 3))


class Pipelines(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)

    def test_a_run(self):
        ofile = self.directory / "dtm.tif"
        pipeline = lasrust.dtm(2, ofile) + lasrust.summarise(metrics="z_mean")
        pipeline.set_concurrent_points_strategy(2)
        for ran in (
            pipeline.execute(CLOUD, memory="1G"),
            lasrust.execute(pipeline, [CLOUD]),
            lasrust.execute(lasrust.Pipeline() + pipeline, (one for one in [str(CLOUD)])),
        ):
            self.assertEqual(ran["data"][0], {"rasterize": [str(ofile)]})
            self.assertEqual(ran["data"][1]["summary"]["npoints"], 3002)
            self.assertIs(ran["success"], True)
        self.assertTrue(ofile.is_file())

        pipeline.set_files([CLOUD])
        path = pipeline.write_json(self.directory / "pipeline.json")
        ran = lasrust.execute(path)
        self.assertEqual(ran["json_config"], path)
        self.assertEqual(ran["data"][1]["summary"]["npoints"], 3002)
        with self.assertRaises(TypeError):
            lasrust.execute(path, [CLOUD])

    def test_options(self):
        pipeline = lasrust.summarise()
        pipeline.set_nested_strategy(2, 4)
        pipeline.set_chunk(8)
        pipeline.set_buffer(2)
        pipeline.set_noprocess([False])
        made = (pipeline + lasrust.info()).to_dict()
        self.assertEqual(made["processing"]["ncores"], [2, 4])
        self.assertNotIn("build_catalog", [stage["algoname"] for stage in made["pipeline"]])
        self.assertGreater(len(pipeline.plan(CLOUD)["chunks"]), 1)
        pipeline.set_checkpoint(self.directory / "done", resume=True)
        pipeline.set_files(CLOUD)
        self.assertIs(pipeline.to_dict()["processing"]["resume"], True)
        catalog = pipeline.to_dict()["pipeline"][0]
        self.assertEqual((catalog["chunk"], catalog["noprocess"]), (8, [False]))
        self.assertEqual(_run.describe(pipeline.to_dict())["warnings"], [])

    def test_as_a_sequence(self):
        one, two = lasrust.info(), lasrust.summarise()
        both = one + two
        self.assertEqual((len(one), len(both)), (1, 2))
        self.assertEqual(both[-1].to_string(), two.to_string())
        self.assertEqual([len(stage) for stage in both], [1, 1])
        with self.assertRaises(IndexError):
            both[2]
        same = both
        same += lasrust.info()
        self.assertIs(same, both)
        self.assertEqual((len(both), len(one)), (3, 1))
        with self.assertRaises(TypeError):
            both + 3
        self.assertEqual(repr(one + two), "<lasrust.Pipeline: info + summarise>")
        self.assertFalse(both.has_reader())
        self.assertTrue((lasrust.reader_coverage() + both).has_reader())

    def test_what_a_pipeline_needs(self):
        info = lasrust.pipeline_info(lasrust.info())
        self.assertEqual((info.read_points, info.parallelizable), (False, True))
        path = (lasrust.triangulate() + lasrust.summarise()).write_json(self.directory / "p.json")
        self.assertEqual(lasrust.pipeline_info(path)[:2], (False, True))
        path = lasrust.nothing(loop=True).write_json(self.directory / "p.json")
        self.assertIs(lasrust.pipeline_info(path).streamable, False)
        (self.directory / "p.json").write_text('{"pipeline": [{"algoname": "aggregate"}]}')
        for wrong in (path, self.directory / "none.json"):
            with self.assertRaises(lasrust.PipelineError):
                lasrust.pipeline_info(wrong)

    def test_every_name_is_there(self):
        for name in lasrust.__all__:
            self.assertTrue(getattr(lasrust, name).__doc__, name)
        self.assertGreater(lasrust.available_threads(), 0)


if __name__ == "__main__":
    unittest.main()
