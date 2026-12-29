# The C interface

`crates/lasrust-capi` is lasrust as a library for C, and for whatever can call C: R,
Python by `ctypes`, others (BN-7 of the [specification](spec.md)). It is a thin
layer over `lasrust_engine::api` (BN-3). Options go in as JSON, and events, result,
report and plan come out as JSON, by the [schemas](results.md) that the program
uses, so that no struct can change.

The functions are in the header, [lasrust.h](../crates/lasrust-capi/include/lasrust.h),
with what each does. Here are the rules that hold for all of them.

## The library

```sh
cargo build --release -p lasrust-capi
cc program.c -I crates/lasrust-capi/include -L target/release -llasrust_capi
```

The first makes `liblasrust_capi.so` in `target/release`, on macOS
`liblasrust_capi.dylib`, on Windows `lasrust_capi.dll` with `lasrust_capi.dll.lib` for the
linker. It gives out the functions of the header and nothing else. A static
library is made by

```sh
cargo rustc --release -p lasrust-capi --crate-type staticlib -- --print native-static-libs
```

which also prints the libraries of the system that a program then has to name.
`--no-default-features` leaves out the network (AR-4). The name has `capi` in it
because `lasrust` is the program, and lasR's own library has that name but for a
capital.

## The rules

- **Texts** are UTF-8 and end with a zero byte. A zero byte within a text that
  the library gives is U+FFFD instead. What the caller gives is copied, and may
  be freed when the function returns. A file whose name is not UTF-8 cannot be
  named.
- **A text that the library gives** belongs to its handle: it stays as it is
  until the handle is freed, but for the event of `lasrust_run_next`, which stays
  until the next call. Events can be many, so they are not kept. For R each text
  is marked as UTF-8 (`mkCharCE` with `CE_UTF8`), and what comes from R goes
  through `enc2utf8` first: its own encoding can be another.
- **Errors** are in the handles, and no function that makes one gives null. A
  pipeline that is none can be given to `lasrust_run_start`: that run has ended,
  refused, with the same error. So has a run whose options are wrong. A caller
  can look once, at the end.
- **Null** as a handle is no crash: its kind is `LASRUST_REFUSED`, its error says
  that it is null, `lasrust_run_next` says `LASRUST_ENDED`, and to stop or free it
  does nothing. A handle that was freed is not to be used, as in all of C.
- **Order.** The texts of a run are null before its end, which `lasrust_run_kind`
  tells without waiting. Events that nobody took by then stay: neither
  `lasrust_run_kind` nor a text of the run, nor `lasrust_run_wait` after the end, takes
  them away, and `lasrust_run_next` gives them in their order before it says
  `LASRUST_ENDED`.
- **Points** come with a stage [`callback`](pipelines.md#callback): an event of the
  kind `points` for each chunk, which names the attributes and the type of their
  values. `lasrust_run_column` gives where those of an attribute are, one after the
  other, as many as `points` says: `u8` is `uint8_t`, `f64` is `double`, and so on.
  They stay there until the next call of `lasrust_run_next`, for which the chunk
  waits: copy what is to be kept. A caller that passes over these events loses
  nothing but the points.
- **A run waits for its caller** when 1,000 texts of its stages wait for him, and
  with each event that has points. Who only looks at `lasrust_run_kind` now and
  then, and takes no event, may never see its end: take the events, or call
  `lasrust_run_wait`.
- **Threads.** `lasrust_run_next` and `lasrust_run_free` are for one thread at a time.
  Everything else that takes a run may be called from any thread at any time
  before `lasrust_run_free`. Nothing of the caller is called from another thread.
  While the run goes on `lasrust_run_wait` takes its events, also from a thread that
  waits in `lasrust_run_next`: who wants them all calls `lasrust_run_next` until
  `LASRUST_ENDED`, and `lasrust_run_wait` after that. A pipeline does not change, and
  any threads may use it at once until it is freed.
- **Waiting.** `lasrust_run_next`, `lasrust_run_wait` and `lasrust_run_free` wait, the
  last until a run that goes on has stopped, also where a garbage collector
  calls it as a finaliser: the program stands still meanwhile, so a front end
  stops and frees its runs itself, and leaves to the finaliser what was
  forgotten. A module of Python lets go of the interpreter lock around these
  three (`ctypes.CDLL` does it, `ctypes.PyDLL` does not).
- **To stop** is to ask. The run removes the files that it had begun, and ends
  soon, but for three things. It goes on to wait for whoever reads a named pipe
  that is its log, result or report, and for the header of a local file that a
  disk does not give. A server that is silent is waited for up to a second. And
  [some of its threads](results.md) can be there for a while after its end, on
  Windows with their connections (D177).
- **Memory.** The most memory that a report names (`peak`) is that of the whole
  process: with several runs at once each report shows what all of them and the
  program held together, and not what the run took. More on it is in
  [results.md](results.md).
- **Unloading.** The library stays loaded until the program ends: no `dlclose`,
  and no `dyn.unload` in R. After a stop a thread that looks up a name or opens
  a connection can be left for a while (BN-5), and its code must be there.
- **Signals.** The library listens to none and changes no handler. The threads
  of a run block `SIGPIPE` and `SIGXFSZ`, and those alone, so that a pipe whose
  reader has gone and a file beyond `ulimit -f` are errors of the run, also in a
  program that has not said what these signals do. The threads of the program
  keep their masks. macOS sends both to the process instead: there a program
  ignores them itself, or has handlers, since a file beyond the limit would end
  it. A thread hands its mask on to the threads and the programs that it starts.
  The library starts no program, and calls nothing of the caller on a thread of
  a run, so nothing of the caller gets this mask; code that would run there one
  day, and start a program, would have to take it off first.
- **Panics** stay inside: they are the end of the run, `LASRUST_FAILED`. Their
  message goes to standard error by Rust's hook for panics, which the library
  leaves as it is; it prints nothing else. One outside of a run, in a function
  of the library itself, is an error of what that function gives: a pipeline
  with an error, a run that has failed, never null. Memory that the system
  refuses, as with `ulimit -v`, does not stay inside: it aborts the program.
- **`fork`.** A child process may start runs of its own, when no run went on in
  the parent at the moment of the `fork`. The runs of the parent have no threads
  in the child, and what they were given counts there as given, so that a run in
  the child with the default budget has a smaller one: give it a `memory`. A
  handle knows the process that made it: in another one its kind is
  `LASRUST_FAILED`, its error says why, and `lasrust_run_free` waits for nothing and
  leaves its memory. Without this the finaliser of an object in R would hang in
  each child of `mclapply`.
- **Versions** are those of BN-9. New functions, new kinds and new keys are no
  break, so that a caller passes over what it does not know.

## A caller

```c
lasrust_pipeline *pipeline = lasrust_pipeline_from_file("pipeline.json");
lasrust_run *run = lasrust_run_start(pipeline, "{\"threads\": 4}");
lasrust_pipeline_free(pipeline);

const char *event;
int32_t next;
while ((next = lasrust_run_next(run, 100, &event)) != LASRUST_ENDED) {
    if (next == LASRUST_EVENT)
        show(event);
    if (user_wants_to_stop())
        lasrust_run_stop(run);
}
if (lasrust_run_kind(run) == LASRUST_COMPLETED)
    use(lasrust_run_result(run));
else
    complain(lasrust_run_error(run));
lasrust_run_free(run);
```

## A small binding

This is a whole one in Python, with nothing beside the shared library. It loads
the library and says which types its functions have (without that `ctypes` cuts
pointers), starts a run, waits for its events and shows them, reads the result,
and frees the run. A test runs it as it stands here.

```python
import json, sys
from ctypes import CDLL, POINTER, byref, c_char_p, c_int32, c_uint32, c_void_p

class Run(c_void_p):
    def close(self):  # stops it first, if it still goes on; may be called twice
        run, self.value = self.value, None
        lasrust.lasrust_run_free(run)
    __del__ = close

lasrust = CDLL(sys.argv[1])  # target/release/liblasrust_capi.so, .dylib or lasrust_capi.dll
for name, gives, *takes in [
    ("lasrust_pipeline_from_file", c_void_p, c_char_p),
    ("lasrust_pipeline_free", None, c_void_p),
    ("lasrust_run_start", Run, c_void_p, c_char_p),
    ("lasrust_run_next", c_int32, c_void_p, c_uint32, POINTER(c_char_p)),
    ("lasrust_run_error", c_char_p, c_void_p), ("lasrust_run_result", c_char_p, c_void_p),
    ("lasrust_run_stop", None, c_void_p), ("lasrust_run_free", None, c_void_p)]:
    function = getattr(lasrust, name)
    function.restype, function.argtypes = gives, takes

def run(path, options={}, show=print):
    handle = None
    try:
        pipeline = lasrust.lasrust_pipeline_from_file(path.encode())
        handle = lasrust.lasrust_run_start(pipeline, json.dumps(options).encode())
        lasrust.lasrust_pipeline_free(pipeline)
        event = c_char_p()
        while (came := lasrust.lasrust_run_next(handle, 100, byref(event))) != 2:  # LASRUST_ENDED
            if came == 1:  # LASRUST_EVENT
                show(json.loads(event.value))
        if error := lasrust.lasrust_run_error(handle):
            raise RuntimeError(error.decode())
        return json.loads(lasrust.lasrust_run_result(handle))
    finally:
        if handle:
            handle.close()

print(json.dumps(run(sys.argv[2], {"threads": 2})))
```

```sh
python3 binding.py target/release/liblasrust_capi.so pipeline.json
```

- **To stop.** Ctrl-C comes at the latest after the 100 ms, as
  `KeyboardInterrupt`. `finally` then stops the run, waits until it has removed
  what it had begun, and frees it. It can also come while `lasrust_run_start`
  works, before the run has a name: that is what the class `Run` is for, which
  frees a run that nobody holds. A button in a window calls `lasrust_run_stop`
  instead, from any thread, and the loop ends by itself.
- **At the end of the program** a run that still goes on ends with it, and
  leaves the files that it had begun, whose names end in `.part`. It happens in
  Python to a run in a daemon thread: start none there. A run that nobody
  closed is freed by the class `Run`, and in R by a finaliser; still, close
  each run, since only that says when it ends.
- **What went wrong** is always in `lasrust_run_error`, also a file that is no
  pipeline and a wrong option: there is one place to look. A run that lost some
  chunks (`keep-going`) has an error and a result both; who wants that result
  asks `lasrust_run_kind`.
- **The options** are those of the program, by the names of
  [their schema](schemas/options.schema.json), and the events and the result
  have [schemas](results.md) too.
- **On Windows** Python writes to a file or a pipe in the code page of the
  system, and `print` raises an error for a character that it does not have, as
  the name of a file or of a reference system can hold; that ends the run. Set
  `PYTHONIOENCODING=utf-8` there.

[shim.py](../tools/bindings/shim.py) is the same with progress on one line. R
cannot call the library without a small file in C:
[shim.c](../tools/bindings/shim.c) is one, under seventy lines, with
[shim.R](../tools/bindings/shim.R) to call it. The two show what is different
there: R asks for an interrupt by `R_CheckUserInterrupt`, which leaves a
function by a jump, so that the run would go on; `R_ToplevelExec` around it
catches that. When Ctrl-C or an error of the function that shows the events
comes as the run has just ended, `shim.R` gives the result with a warning,
while Python raises it and the result is lost; the output files are complete in
both. R reads a number as a double, so that an integer beyond 2^53 is rounded;
in a result only the `bin` of a histogram with absurdly narrow bins gets there.
lasR's own tests of R and Python run through both (P6c-2).

## The tests

`tests/c_program.rs` compiles a [program in C](../crates/lasrust-capi/tests/c/program.c)
with the compiler of the platform, runs it on Linux, macOS and Windows with every
`cargo test`, and once more on Linux with the sanitizers of the compiler for
addresses, leaks and undefined behaviour. Those see no read or write of the
library's own code; the nightly workflow builds the library for the address
sanitizer too, and runs the program once more.

| What | How it is seen |
|---|---|
| The header is C99 and C++11 by itself | It compiles with all warnings as errors |
| The header and the library have the same functions with the same types, and the same constants | A test reads both |
| Null for every pointer that can be given, a null among the sources, bytes that are not UTF-8 | An error that says which; no crash |
| A text that is no pipeline, a file that is not there | The error, and the line and column of the first |
| Wrong options | `LASRUST_REFUSED`, and the error names the option |
| The options are overwritten and freed right after the start, the pipeline is freed while its run goes on | The run completes |
| A run to its end by `lasrust_run_next` | Result and report are there; a text asked for twice is the same pointer. Events, results, reports and pipelines are valid by their schemas |
| Points: a `callback` with every attribute, in chunks | The values are those that `summarise` counts, the texts name them by the schema; null for an attribute that is not there, and after the next event. A run is waited for, and freed, while the caller has points |
| A run whose events nobody takes until it has ended, and that is asked for its kind and its result first | Every event is still there |
| Each kind of outcome | Completed; incomplete, by a source that `lasrust_run_info` cannot read; refused; failed, by a LAZ file with damage; stopped |
| The plan and the headers | Each is there as JSON and as text, which are not the same, and null for a run of another sort |
| The texts before the end | Null, and the kind is `LASRUST_RUNNING` |
| Stopped from another thread, twenty times, while one thread takes events; then two threads wait | `LASRUST_STOPPED` for both |
| Freed while it goes on, twenty times | No file of the run is left, and no more files are open than before |
| A handler of `SIGINT` and the limit of open files that the program has set | They are as they were |
| `SIGPIPE` and `SIGXFSZ` as a program has them that never heard of them: a log to a pipe whose reader goes, an output larger than `ulimit -f` | The run ends, with a warning or an error; the program lives, and the mask of its thread is what it was. On macOS the log alone |
| `fork` after a run, both with `rasterize`, `focal` and `pit_fill`, which have loops in parallel | The child completes a run of its own |
| The binding in Python above | It runs as it stands, on Linux, macOS and Windows: a result, and an error for a file that is not there |
| `fork` while a run goes on | In the child the handle says so and is freed at once; in the parent the run goes on, is stopped and freed |
| Nothing is printed, as long as nothing panics | The standard error of the program is empty |
| A question while another thread waits for an event, which comes only after the answer | It is answered |

What needs no run is a unit test of the crate, which the nightly workflow runs
under Miri too: null and wrong texts, the life of an event, threads that ask,
stop and take events at once, and a panic within each sort of function. They go
through every `unsafe` block, and leave no memory behind. One test is not for
Miri, since it leaves some by design: what a panic carries panics itself when it
is dropped. A run itself is not for Miri, which has no signal masks and few
calls into the system: that a run is started, stopped and freed without a fault
of memory is what the program shows under the sanitizers. They do not judge
threads. That a stop, a question and the next event can come at once without a
race rests on the test under Miri, `threads_ask_at_once`, whose run is made up
and has ended; between a stop and the end of a run that goes on no tool looks
for one.

A machine without a C compiler, or without Python 3.8 or newer, fails these tests:
none is passed over. Only the
sanitizers and `fork` are left out where they are not to be had, by the system and
not by what is installed.
