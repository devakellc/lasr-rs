/* The C interface of lasr-rs. docs/c-interface.md has its rules at length.

   Texts are UTF-8 and end with a zero byte: of a path that has one within it, only what
   is before the first is seen. What the caller gives is copied. What the library gives
   belongs to its handle, and is there until that is freed.

   A handle that is null is an error and no crash. One that was freed is not to be used.
   lasr_run_next and lasr_run_free are for one thread at a time; whatever else takes a
   run can be called by any thread until lasr_run_free.

   The library listens to no signal, and prints nothing but the message of a panic, a
   defect of its own: Rust's hook for panics writes it to standard error. Do not unload
   the library. */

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
lasr_pipeline *lasr_pipeline_from_text(const char *json);
lasr_pipeline *lasr_pipeline_from_file(const char *path);
/* Why it is none, and the line, the column and the stage of that, from 1, or 0.
   Null for a pipeline that can be run. */
const char *lasr_pipeline_error(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_line(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_column(const lasr_pipeline *pipeline);
uint64_t lasr_pipeline_error_stage(const lasr_pipeline *pipeline);
/* Its stages, its needs and its warnings as JSON. Null when it has an error. */
const char *lasr_pipeline_describe(const lasr_pipeline *pipeline);
/* The runs that were started with it go on. */
void lasr_pipeline_free(lasr_pipeline *pipeline);

/* A run, the plan of one, and the headers of sources. Each starts at once, on a
   thread of its own. `options` is JSON, or null for the defaults. Never null. */
lasr_run *lasr_run_start(const lasr_pipeline *pipeline, const char *options);
lasr_run *lasr_run_plan(const lasr_pipeline *pipeline, const char *options);
lasr_run *lasr_run_info(const char *const *sources, size_t count);

/* Waits for the next event, so many milliseconds at most. With LASR_EVENT, `event`
   is its JSON, until the next call with this run, and null otherwise. A run whose
   events nobody takes stands still at some time: take them, or call lasr_run_wait. */
int32_t lasr_run_next(lasr_run *run, uint32_t milliseconds, const char **event);
/* Asks it to stop, and does not wait. From any thread. The run then removes the files
   that it had begun, and ends. It does not end while it waits for the reader of a named
   pipe, or reads the header of a file that does not answer; and up to a second goes by
   for a server that is silent. On Windows a thread and a connection for each request to
   such a server, 64 at most, can stay behind for up to 30 seconds after the end. */
void lasr_run_stop(const lasr_run *run);
/* Waits for its end, passes over the events until then, and says how it ended. */
int32_t lasr_run_wait(const lasr_run *run);
/* LASR_RUNNING before the end. Does not wait, and takes no event. */
int32_t lasr_run_kind(const lasr_run *run);

/* Texts of a run that has ended: null before the end, and when there is none. */
const char *lasr_run_error(const lasr_run *run);
const char *lasr_run_result(const lasr_run *run);
const char *lasr_run_report(const lasr_run *run);
const char *lasr_run_plan_json(const lasr_run *run);
const char *lasr_run_plan_text(const lasr_run *run);
const char *lasr_run_info_json(const lasr_run *run);
const char *lasr_run_info_text(const lasr_run *run);
/* Stops a run that goes on, waits for its end as lasr_run_stop has it, and frees it. */
void lasr_run_free(lasr_run *run);

#ifdef __cplusplus
}
#endif

#endif
