"""The examples of the guide, docs/python.md, run as they stand."""

import contextlib
import io
import os
import re
import shutil
import tempfile
import unittest
import warnings
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


class Documents(unittest.TestCase):
    def test_guide(self):
        guide = ROOT.joinpath("docs/python.md").read_text(encoding="utf-8")
        blocks = re.findall(r"```python\n(.*?)```", guide, re.DOTALL)
        self.assertGreater(len(blocks), 8)
        before, session, printed = os.getcwd(), {}, io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            shutil.copytree(ROOT / "tests/data/synthetic/edges/tiles", Path(directory, "tiles"))
            os.chdir(directory)
            try:
                with contextlib.redirect_stdout(printed), warnings.catch_warnings():
                    warnings.simplefilter("error")
                    for block in blocks:
                        exec(compile(block, "docs/python.md", "exec"), session)  # noqa: S102
                self.assertTrue(os.listdir("clipped"))
            finally:
                os.chdir(before)
        self.assertIn("['highest.tif']", printed.getvalue())
        self.assertIn("100 %", printed.getvalue())
        self.assertIn("missing.las", printed.getvalue())


if __name__ == "__main__":
    unittest.main()
