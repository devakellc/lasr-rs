/* The C interface of lasrust. docs/c-interface.md has its rules at length.

   Texts are UTF-8 and end with a zero byte: of a path that has one within it, only what
   is before the first is seen. What the caller gives is copied. What the library gives
   belongs to its handle, and is there until that is freed.

   A handle that is null is an error and no crash. One that was freed is not to be used.
   lasrust_run_next and lasrust_run_free are for one thread at a time; whatever else takes a
   run can be called by any thread until lasrust_run_free.

   The library listens to no signal, and prints nothing but the message of a panic, a
   defect of its own: Rust's hook for panics writes it to standard error. Do not unload
   the library. */

#ifndef LASRUST_H
#define LASRUST_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct lasrust_pipeline lasrust_pipeline;
typedef struct lasrust_run lasrust_run;

/* How a run ended: lasrust_run_kind. A later version may have more. */
#define LASRUST_RUNNING (-1)
#define LASRUST_COMPLETED 0
#define LASRUST_INCOMPLETE 1
#define LASRUST_REFUSED 2
#define LASRUST_FAILED 3
#define LASRUST_STOPPED 4

/* What came: lasrust_run_next. */
#define LASRUST_QUIET 0
#define LASRUST_EVENT 1
#define LASRUST_ENDED 2

/* The version of this library, and that of lasR which it follows. */
const char *lasrust_version(void);
const char *lasrust_reference_version(void);
/* 1 when http, https and s3 can be read, 0 otherwise. */
int32_t lasrust_has_remote(void);

/* A pipeline from its JSON text, or from a file. Never null. */
lasrust_pipeline *lasrust_pipeline_from_text(const char *json);
lasrust_pipeline *lasrust_pipeline_from_file(const char *path);
/* Why it is none, and the line, the column and the stage of that, from 1, or 0.
   Null for a pipeline that can be run. */
const char *lasrust_pipeline_error(const lasrust_pipeline *pipeline);
uint64_t lasrust_pipeline_error_line(const lasrust_pipeline *pipeline);
uint64_t lasrust_pipeline_error_column(const lasrust_pipeline *pipeline);
uint64_t lasrust_pipeline_error_stage(const lasrust_pipeline *pipeline);
/* Its stages, its needs and its warnings as JSON. Null when it has an error. */
const char *lasrust_pipeline_describe(const lasrust_pipeline *pipeline);
/* The runs that were started with it go on. */
void lasrust_pipeline_free(lasrust_pipeline *pipeline);

/* A run, the plan of one, and the headers of sources. Each starts at once, on a
   thread of its own. `options` is JSON, or null for the defaults. Never null. */
lasrust_run *lasrust_run_start(const lasrust_pipeline *pipeline, const char *options);
lasrust_run *lasrust_run_plan(const lasrust_pipeline *pipeline, const char *options);
lasrust_run *lasrust_run_info(const char *const *sources, size_t count);

/* Waits for the next event, so many milliseconds at most. With LASRUST_EVENT, `event`
   is its JSON, until the next call with this run, and null otherwise. A run whose
   events nobody takes stands still at some time: take them, or call lasrust_run_wait. */
int32_t lasrust_run_next(lasrust_run *run, uint32_t milliseconds, const char **event);
/* The points of a chunk, when the last event is of the kind "points": the values of the
   attribute at this place, from 0, in the "columns" of the event. They are as many as its
   "points" and of its "type", "f64" for a double. Null when there are none. They are
   there until the next call of lasrust_run_next with this run, for which the chunk waits.
   For the thread that calls that. */
const void *lasrust_run_column(const lasrust_run *run, size_t column);
/* Asks it to stop, and does not wait. From any thread. The run then removes the files
   that it had begun, and ends. It does not end while it waits for the reader of a named
   pipe, or reads the header of a file that does not answer; and up to a second goes by
   for a server that is silent. On Windows a thread and a connection for each request to
   such a server, 64 at most, can stay behind for up to 30 seconds after the end. */
void lasrust_run_stop(const lasrust_run *run);
/* Waits for its end, passes over the events until then, and says how it ended. */
int32_t lasrust_run_wait(const lasrust_run *run);
/* LASRUST_RUNNING before the end. Does not wait, and takes no event. */
int32_t lasrust_run_kind(const lasrust_run *run);

/* Texts of a run that has ended: null before the end, and when there is none. */
const char *lasrust_run_error(const lasrust_run *run);
const char *lasrust_run_result(const lasrust_run *run);
const char *lasrust_run_report(const lasrust_run *run);
const char *lasrust_run_plan_json(const lasrust_run *run);
const char *lasrust_run_plan_text(const lasrust_run *run);
const char *lasrust_run_info_json(const lasrust_run *run);
const char *lasrust_run_info_text(const lasrust_run *run);
/* Stops a run that goes on, waits for its end as lasrust_run_stop has it, and frees it. */
void lasrust_run_free(lasrust_run *run);

#ifdef __cplusplus
}
#endif

#endif
