# lasR's own tests against lasrust

lasR's R package and its Python module write a pipeline as JSON, hand it to
lasR's engine, and shape what comes back. Here their own tests run with `lasrust
run` in the place of that engine (P6c-1 of [the plan](../../docs/plan.md)), or
with the [C interface](../../docs/c-interface.md) of lasrust, called by R and
Python themselves (P6c-2). The front ends and the tests are lasR's, unchanged, at
the reference commit.

```sh
tools/reference/build.sh          # once
tools/bindings/run.sh build       # adds testthat, terra, sf, httpuv and pytest
cargo build --release -p lasrust-cli
tools/bindings/run.sh check target/release/lasrust   # against known.tsv
cargo build --release -p lasrust-capi
tools/bindings/run.sh check target/release/liblasrust_capi.so   # the same list
tools/bindings/run.sh update target/release/lasrust  # and makes a new known.tsv
tools/bindings/run.sh write target/release/lasrust   # the same, through lasR first
```

| File | Role |
|---|---|
| [Dockerfile](Dockerfile) | The image, on top of the reference image, which stays as it is (D401) |
| [run.sh](run.sh), [inside.sh](inside.sh) | The steps above; what runs in the image, without a network |
| [tests.R](tests.R), [ours.py](ours.py) | Run lasR's tests, with the one call to its engine replaced |
| [shim.R](shim.R), [shim.c](shim.c), [shim.py](shim.py) | Run a pipeline through the C interface: what a package of R and a module of Python would have |
| [stop.py](stop.py) | Ctrl-C in the middle of a run of R and of Python, and in Python while one starts, also with the binding that the documents show: the run ends and leaves no file, and the process goes on; and an error of the function that shows the events |
| [package.py](package.py), [package.tsv](package.tsv) | Run lasR's Python tests with the Python package of lasrust in the place of pylasr, without an image (P8-3), and the tests that fail, each with its reason |
| [pylasr.sh](pylasr.sh) | Remakes `python/tests/pylasr.json`, the JSON of pylasr that the Python package of lasrust is compared with (P8-2) |
| [call.py](call.py) | Runs lasrust, and gives the result to R in the shape lasR gives it |
| [known.py](known.py), [known.tsv](known.tsv), [test_known.py](test_known.py) | The list of all tests and of what each gives, the check, and its own test |

Beside the class and the reason of a test the list has what the test gives: the
expectations that fail, with their values, or the text of the error, and what
lasrust told on standard error beside it. Names of temporary files and
ports are left out, numbers have six digits, and of a long text there is the
beginning with a sum of the whole.

`check` fails when a test is of another class or gives something else than the
list says, when one came or went, when a reason is missing, and whenever lasrust
panics, ends by a signal or does not end. A test that passes now and did not is
named, and is no failure. A reason that begins with `open` is one still to be
found, and is named each time.

Two things are done so that a test shows all it can:

- lasrust refuses GeoPackage (IO-61). A run that asks for it is made again with
  GeoJSON in a temporary directory, of which `sf` makes the file that the test
  reads. Such a test has the
  class `gpkg:` with what it gives then: `gpkg:pass`, `gpkg:differs`.
- Where a test wants an error and it comes in other words, the words are noted
  and the test goes on. It has the class `text` when nothing else is wrong, and
  `differs` when an error that it wants does not come.

Through the C interface each test gives what it gives through the program, since
the list is one: the library's events are written as the program prints them.

**When a stage is added**, or anything else that is meant changes what a test
gives:

1. `tools/bindings/run.sh update <lasrust>` runs the tests through lasrust and
   rewrites the list. What stays as it was keeps its reason.
2. Of what it prints, `?` stands for a test that needs a reason, and `?` before
   a reason for one that differs in another way than before. Find out why, in lasR
   and in lasrust, and write it, by the number of a deviation of section 12 of the
   specification where there is one; what no deviation covers is a defect or a
   question. Take the `?` and its space away when the reason still holds.
3. `check` passes, and the list goes into the commit of the change.

`write` is for a change of the tests or of the image: it asks lasR anew which tests
pass there. The list belongs to the program of the commit it is in; it was last
made with that of `855216b7`.

What the check does not see:

- a wrong value in a test that looks at none: 26 of those that pass want no
  error, any error, a file that is there or a result of some shape. Their reason
  in the list begins with `no value` and says which. It is written by hand: a
  test that passes for the first time has to be read. The others see a wrong
  value beyond their own tolerance;
- a test of class `builds` makes pipelines and runs none, and one of class
  `aside` reads its points back with lasR's `callback`, so that lasR alone ran;
- the tests of class `lasr` do not pass through lasR here: some need the network
  or `lidR`, which Ubuntu does not have, and some skip themselves;
- a value of a long text that differs in the seventh digit alone.
