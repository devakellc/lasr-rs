# lasR's own tests against lasr-rs

lasR's R package and its Python module write a pipeline as JSON, hand it to
lasR's engine, and shape what comes back. Here their own tests run with `lasr
run` in the place of that engine (P6c-1 of [the plan](../../docs/plan.md)): the
front ends and the tests are lasR's, unchanged, at the reference commit.

```sh
tools/reference/build.sh          # once
tools/bindings/run.sh build       # adds testthat, terra, sf, httpuv and pytest
cargo build --release -p lasr-cli
tools/bindings/run.sh check target/release/lasr   # against known.tsv
tools/bindings/run.sh write target/release/lasr   # and makes a new known.tsv
```

| File | Role |
|---|---|
| [Dockerfile](Dockerfile) | The image, on top of the reference image, which stays as it is (D401) |
| [run.sh](run.sh), [inside.sh](inside.sh) | The steps above; what runs in the image, without a network |
| [tests.R](tests.R), [ours.py](ours.py) | Run lasR's tests, with the one call to its engine replaced |
| [call.py](call.py) | Runs `lasr run`, and gives the result to R in the shape lasR gives it |
| [known.py](known.py), [known.tsv](known.tsv) | The list of all tests and of what each gives, and the check |

`check` fails when a test gives something else than the list says, when one came
or went, and when a reason is missing. A test that passes now and did not is
named, and is no failure. After a change that is meant, `write` makes the list
anew: it keeps the reasons that still hold and puts `?` where one is to be
written by hand. So a stage that is added turns its `waits:` into `pass`, or
into a difference that has to be explained by a deviation of section 12 of the
specification.

What the check does not see:

- a test of class `builds` makes pipelines and runs none, and one of class
  `aside` reads its points back with lasR's `callback`, so that lasR alone ran;
- the tests of class `lasr` do not pass through lasR here: some need the network
  or `lidR`, which Ubuntu does not have, and some skip themselves;
- a warning of lasr-rs goes to standard error. The list has the first one of
  each test that passes.
