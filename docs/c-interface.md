# The C interface, on paper

A design for P6b-1, and no promise: nothing of it is built. It waits for the
answer to OQ-401 of the [specification](spec.md), since a C interface needs
`unsafe`. A trial of it, outside of the repository, passed the tests below on
Linux, but for those that the table marks.

The library is a thin layer over `lasr_engine::api` (BN-3). Options go in as
JSON, and events, result, report and plan come out as JSON, by the
[schemas](results.md) that the program uses, so that no struct can change.

## The header

```c
#ifndef LASR_H
#define LASR_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct lasr_pipeline lasr_pipeline;
typedef struct lasr_run lasr_run;

/* How a run ended: lasr_run_kind. A later version may have more. */
#define LASR_RUNNING (-1)
#define LASR_COMPLETED 0
#define LASR_INCOMPLETE 1
#define LASR_REFUSED 2
#define LASR_FAILED 3
#define LASR_STOPPED 4

/* What came: lasr_run_next. */
#define LASR_QUIET 0
#define LASR_EVENT 1
#define LASR_ENDED 2

/* The version of this library, and that of lasR which it follows. */
const char *lasr_version(void);
const char *lasr_reference_version(void);
/* 1 when http, https and s3 can be read, 0 otherwise. */
int32_t lasr_has_remote(void);

/* A pipeline from its JSON text, or from a file. Never null. */
lasr_pipeline *lasr_pipeline_from_text(const char *text);
lasr_pipeline *lasr_pipeline_from_file(const char *path);
/* Why it is none, and the line, the column and the stage of that, from 1, or 0.
   Null for a pipeline that can be run. */
const char *lasr_pipeline_error(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_line(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_column(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_stage(const lasr_pipeline *pipeline);
/* Its stages, its needs and its warnings as JSON. Null when it has an error. */
const char *lasr_pipeline_describe(const lasr_pipeline *pipeline);
void lasr_pipeline_free(lasr_pipeline *pipeline);

/* A run, the plan of one, and the headers of sources. Each starts at once, on a
   thread of its own. `options` is JSON, or null for the defaults. Never null. */
lasr_run *lasr_run_start(const lasr_pipeline *pipeline, const char *options);
lasr_run *lasr_run_plan(const lasr_pipeline *pipeline, const char *options);
lasr_run *lasr_run_info(const char *const *sources, size_t count);

/* Waits for the next event, so many milliseconds at most. With LASR_EVENT, `event`
   is its JSON, until the next call with this run. */
int32_t lasr_run_next(lasr_run *run, uint32_t milliseconds, const char **event);
/* Asks it to stop, and does not wait. From any thread. */
void lasr_run_stop(const lasr_run *run);
/* Waits for its end, passes over its events, and says how it ended. */
int32_t lasr_run_wait(const lasr_run *run);
/* LASR_RUNNING before the end. Does not wait. */
int32_t lasr_run_kind(const lasr_run *run);

/* Texts of a run that has ended: null before the end, and when there is none. */
const char *lasr_run_error(const lasr_run *run);
const char *lasr_run_result(const lasr_run *run);
const char *lasr_run_report(const lasr_run *run);
const char *lasr_run_plan_json(const lasr_run *run);
const char *lasr_run_plan_text(const lasr_run *run);
const char *lasr_run_info_json(const lasr_run *run);
const char *lasr_run_info_text(const lasr_run *run);
/* Stops a run that goes on, waits for its end, and frees it. */
void lasr_run_free(lasr_run *run);

#ifdef __cplusplus
}
#endif

#endif
```

## The rules

- **Texts** are UTF-8 and end with a zero byte. A zero byte within a text that
  the library gives is U+FFFD instead. What the caller gives is copied, and may
  be freed when the function returns. A file whose name is not UTF-8 cannot be
  named.
- **A text that the library gives** belongs to its handle: it stays as it is
  until the handle is freed, but for the event of `lasr_run_next`, which stays
  until the next call. Events can be many, so they are not kept. For R each text
  is marked as UTF-8 (`mkCharCE` with `CE_UTF8`), and what comes from R goes
  through `enc2utf8` first: its own encoding can be another.
- **Errors** are in the handles, and no function that makes one gives null. A
  pipeline that is none can be given to `lasr_run_start`: that run has ended,
  refused, with the same error. So has a run whose options are wrong. A caller
  can look once, at the end.
- **Null** as a handle is no crash: its kind is `LASR_REFUSED`, its error says
  that it is null, `lasr_run_next` says `LASR_ENDED`, and to stop or free it
  does nothing. A handle that was freed is not to be used, as in all of C.
- **Order.** The texts of a run are null before its end, which `lasr_run_kind`
  tells without waiting. `lasr_run_next` after the end says `LASR_ENDED`.
- **Threads.** `lasr_run_next` and `lasr_run_free` are for one thread at a time.
  Everything else that takes a run may be called from any thread at any time
  before `lasr_run_free`. Nothing of the caller is called from another thread.
  `lasr_run_wait` takes the events that are left, also from a thread that waits
  in `lasr_run_next`: who wants them all calls `lasr_run_next` until
  `LASR_ENDED`, and `lasr_run_wait` after that.
- **Waiting.** `lasr_run_next`, `lasr_run_wait` and `lasr_run_free` wait, the
  last until a run that goes on has stopped, also where a garbage collector
  calls it as a finaliser: the program stands still meanwhile, so a front end
  stops and frees its runs itself, and leaves to the finaliser what was
  forgotten. A module of Python lets go of the interpreter lock around these
  three (`ctypes.CDLL` does it, `ctypes.PyDLL` does not).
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
- **Panics** stay inside: they are the end of the run, `LASR_FAILED`. Memory
  that the system refuses, as with `ulimit -v`, does not: it aborts the program.
- **`fork`.** A child process may start runs of its own, when no run went on in
  the parent at the moment of the `fork`. The runs of the parent have no threads
  in the child, and what they were given counts there as given, so that a run in
  the child with the default budget has a smaller one: give it a `memory`. A
  handle knows the process that made it: in another one its kind is
  `LASR_FAILED`, its error says why, and `lasr_run_free` waits for nothing and
  leaves its memory. Without this the finaliser of an object in R would hang in
  each child of `mclapply`.
- **Versions** are those of BN-9. New functions, new kinds and new keys are no
  break, so that a caller passes over what it does not know.

## A caller

```c
lasr_pipeline *pipeline = lasr_pipeline_from_file("pipeline.json");
lasr_run *run = lasr_run_start(pipeline, "{\"threads\": 4}");
lasr_pipeline_free(pipeline);

const char *event;
int32_t next;
while ((next = lasr_run_next(run, 100, &event)) != LASR_ENDED) {
    if (next == LASR_EVENT)
        show(event);
    if (user_wants_to_stop())
        lasr_run_stop(run);
}
if (lasr_run_kind(run) == LASR_COMPLETED)
    use(lasr_run_result(run));
else
    complain(lasr_run_error(run));
lasr_run_free(run);
```

In R, `user_wants_to_stop` has to call `R_CheckUserInterrupt` by
`R_ToplevelExec`: called alone it leaves the function by a jump, and the run
would go on.

## The tests of a program in C

| What | How it is seen |
|---|---|
| The header is C99 and C++11 by itself | It compiles with all warnings as errors |
| The header and the library have the same functions with the same types | A test reads both. *Not in the trial* |
| Null for every pointer that can be given, a null among the sources, bytes that are not UTF-8 | An error that says which; no crash |
| A text that is no pipeline, a file that is not there | The error, and the line and column of the first |
| Wrong options | `LASR_REFUSED`, and the error names the option |
| The options are overwritten and freed right after the start, the pipeline is freed while its run goes on | The run completes |
| A run to its end by `lasr_run_next` | Every event has a `kind`; result and report are there; a text asked for twice is the same pointer. That all of it is valid by the schemas: *not in the trial* |
| Each kind of outcome | Completed; incomplete, by a source that `lasr_run_info` cannot read; refused; stopped. Failed, by a file with damage: *not in the trial* |
| The plan and the headers | JSON and text of each are there, and null for a run of another sort |
| The texts before the end | Null, and the kind is `LASR_RUNNING` |
| Stopped from another thread, twenty times, while one thread takes events; then two threads wait | `LASR_STOPPED` for both |
| Freed while it goes on, twenty times | No file of the run is left, and no more files are open than before |
| A handler of `SIGINT` and the limit of open files that the program has set | They are as they were |
| `SIGPIPE` and `SIGXFSZ` as a program has them that never heard of them: a log to a pipe whose reader goes, an output larger than `ulimit -f` | The run ends, with a warning or an error; the program lives, and the mask of its thread is what it was. On macOS the log alone |
| `fork` after a run, both with `rasterize`, `focal` and `pit_fill`, which have loops in parallel | The child completes a run of its own |
| `fork` while a run goes on | In the child the handle says so and is freed at once; in the parent the run goes on, is stopped and freed |
| A panic within a function | `LASR_FAILED`; a build for tests has a function that panics. *Not in the trial* |
| All of this with the address sanitizer and that of undefined behaviour | No finding. In the trial the C side alone was compiled with them |
| The functions that read no file, under Miri | No finding. *Not in the trial* |
| Windows and macOS | The same, without `fork` on Windows. *Not in the trial* |

## What the library has for it

- `lasr_pipeline_describe` gives `Pipeline::to_json`, whose schema is
  [pipeline.schema.json](schemas/pipeline.schema.json).
- `lasr_run_kind` asks `Run::has_ended`, which does not wait.
