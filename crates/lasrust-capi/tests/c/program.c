/* A program that uses the library as any other in C would: tests/c_program.rs compiles
   it with the compiler of the platform, with and without the address sanitizer, and
   runs it: program <a small LAS file> <one with damage> <an empty directory>. Alone it
   says whether its library reads servers, by which the test tells one from another.
   It writes what the library gives to files in that directory, for the test to hold
   against the schemas. */

#if !defined(_WIN32)
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#endif
#if defined(_MSC_VER)
#define _CRT_SECURE_NO_WARNINGS
#endif

#include "lasrust.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(what) \
    ((what) ? (void)0 : (fprintf(stderr, "line %d: %s\n", __LINE__, #what), exit(1)))
#define HAS(text, part) CHECK((text) && strstr((text), (part)))

#if defined(_WIN32)
#include <windows.h>
typedef HANDLE thread;
typedef DWORD(WINAPI *body)(LPVOID);
#define BODY(name) static DWORD WINAPI name(LPVOID given)
#define BODY_END return 0
static thread begin(body work, void *given) {
    thread made = CreateThread(NULL, 0, work, given, 0, NULL);
    CHECK(made);
    return made;
}
static void join(thread made) {
    CHECK(WaitForSingleObject(made, INFINITE) == WAIT_OBJECT_0);
    CloseHandle(made);
}
static void pause_for(int milliseconds) { Sleep(milliseconds); }
#else
#include <dirent.h>
#include <pthread.h>
#include <signal.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
typedef pthread_t thread;
typedef void *(*body)(void *);
#define BODY(name) static void *name(void *given)
#define BODY_END return NULL
static thread begin(body work, void *given) {
    thread made;
    CHECK(pthread_create(&made, NULL, work, given) == 0);
    return made;
}
static void join(thread made) { CHECK(pthread_join(made, NULL) == 0); }
static void pause_for(int milliseconds) { usleep(1000 * (unsigned)milliseconds); }
#endif

static const char *las, *damaged, *dir;

/* JSON of a name: Windows has backslashes in them. */
static void quote(char *to, const char *name) {
    for (*to++ = '"'; *name; *to++ = *name++)
        if (*name == '\\' || *name == '"') *to++ = '\\';
    strcpy(to, "\"");
}

static lasrust_pipeline *pipeline_of(const char *file, const char *chunk, const char *processing,
                                  const char *stages) {
    char name[2048], text[16384];
    quote(name, file);
    snprintf(text, sizeof text,
             "{\"processing\": {%s}, \"pipeline\": [{\"algoname\": \"build_catalog\", "
             "\"chunk\": %s, \"files\": [%s]}, {\"algoname\": \"reader\"}, %s]}",
             processing, chunk, name, stages);
    lasrust_pipeline *made = lasrust_pipeline_from_text(text);
    if (lasrust_pipeline_error(made)) fprintf(stderr, "%s\n", lasrust_pipeline_error(made));
    CHECK(!lasrust_pipeline_error(made));
    /* It is a copy that the library has. */
    memset(text, 'x', sizeof text - 1);
    return made;
}

#define SUMMARY "{\"algoname\": \"summarise\"}"

/* Many events, and a file for each run to remove. */
static lasrust_pipeline *long_pipeline(void) {
    char name[2048], file[1024], stages[4096] = "";
    int i;
    snprintf(file, sizeof file, "%s/all.las", dir);
    quote(name, file);
    for (i = 0; i < 4; i++) strcat(stages, "{\"algoname\": \"info\"}, ");
    snprintf(stages + strlen(stages), sizeof stages - strlen(stages),
             "{\"algoname\": \"write_las\", \"output\": %s}", name);
    return pipeline_of(las, "1.5", "", stages);
}

/* Each text in one line: a line end within JSON is a space, since one in a string is
   escaped. */
static void keep(const char *name, const char *text) {
    char path[2048];
    FILE *file;
    CHECK(text);
    snprintf(path, sizeof path, "%s/%s", dir, name);
    file = fopen(path, "ab");
    CHECK(file);
    for (; *text; text++) fputc(*text == '\n' ? ' ' : *text, file);
    CHECK(fputc('\n', file) == '\n' && fclose(file) == 0);
}

static int is_there(const char *name) {
    char path[2048];
    FILE *file;
    snprintf(path, sizeof path, "%s/%s", dir, name);
    file = fopen(path, "rb");
    if (file) fclose(file);
    return file != NULL;
}

static void null_and_wrong_texts(void) {
    const char *event = "not touched";
    const char *names[2];
    lasrust_pipeline *pipeline;
    lasrust_run *run;

    HAS(lasrust_version(), ".");
    HAS(lasrust_reference_version(), ".");
    CHECK(lasrust_has_remote() == 0 || lasrust_has_remote() == 1);

    HAS(lasrust_pipeline_error(NULL), "null");
    CHECK(!lasrust_pipeline_error_line(NULL) && !lasrust_pipeline_error_column(NULL));
    CHECK(!lasrust_pipeline_error_stage(NULL) && !lasrust_pipeline_describe(NULL));
    lasrust_pipeline_free(NULL);
    HAS(lasrust_run_error(NULL), "null");
    CHECK(!lasrust_run_result(NULL) && !lasrust_run_report(NULL) && !lasrust_run_plan_json(NULL));
    CHECK(!lasrust_run_plan_text(NULL) && !lasrust_run_info_json(NULL) && !lasrust_run_info_text(NULL));
    CHECK(lasrust_run_kind(NULL) == LASRUST_REFUSED && lasrust_run_wait(NULL) == LASRUST_REFUSED);
    CHECK(!lasrust_run_column(NULL, 0));
    CHECK(lasrust_run_next(NULL, 1000, NULL) == LASRUST_ENDED);
    CHECK(lasrust_run_next(NULL, 1000, &event) == LASRUST_ENDED && !event);
    lasrust_run_stop(NULL);
    lasrust_run_free(NULL);

    run = lasrust_run_start(NULL, NULL);
    CHECK(run && lasrust_run_kind(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "null");
    lasrust_run_free(run);
    run = lasrust_run_info(NULL, 1);
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    lasrust_run_free(run);
    names[0] = las;
    names[1] = NULL;
    run = lasrust_run_info(names, 2);
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "source 2");
    lasrust_run_free(run);

    pipeline = lasrust_pipeline_from_text(NULL);
    HAS(lasrust_pipeline_error(pipeline), "null");
    lasrust_pipeline_free(pipeline);
    pipeline = lasrust_pipeline_from_text("\xff{}");
    HAS(lasrust_pipeline_error(pipeline), "UTF-8");
    lasrust_pipeline_free(pipeline);
    pipeline = lasrust_pipeline_from_text("{\n  \"pipeline\": [");
    CHECK(lasrust_pipeline_error_line(pipeline) == 2 && lasrust_pipeline_error_column(pipeline) > 0);
    lasrust_pipeline_free(pipeline);
    pipeline = lasrust_pipeline_from_file("no_such.json");
    HAS(lasrust_pipeline_error(pipeline), "no_such.json");
    /* It can be given on, and the error is found at the end. */
    run = lasrust_run_plan(pipeline, NULL);
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "no_such.json");
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);
}

static void every_outcome(void) {
    const char *names[2], *event, *result;
    char *options;
    int events = 0, next;
    lasrust_pipeline *pipeline = pipeline_of(las, "1.5", "", "{\"algoname\": \"info\"}, " SUMMARY);
    lasrust_run *run;

    /* Completed. What was given is overwritten and freed at once. */
    keep("pipeline", lasrust_pipeline_describe(pipeline));
    options = malloc(64);
    CHECK(options);
    strcpy(options, "{\"threads\": 2}");
    run = lasrust_run_start(pipeline, options);
    memset(options, 'x', 63);
    free(options);
    lasrust_pipeline_free(pipeline);
    while ((next = lasrust_run_next(run, 100, &event)) != LASRUST_ENDED) {
        CHECK((next == LASRUST_EVENT) == (event != NULL));
        if (next == LASRUST_EVENT) keep("event", event), events++;
    }
    CHECK(events > 2 && !event && lasrust_run_next(run, 1000, &event) == LASRUST_ENDED);
    CHECK(lasrust_run_kind(run) == LASRUST_COMPLETED && lasrust_run_wait(run) == LASRUST_COMPLETED);
    CHECK(!lasrust_run_error(run));
    result = lasrust_run_result(run);
    HAS(result, "npoints");
    keep("result", result);
    keep("report", lasrust_run_report(run));
    CHECK(lasrust_run_result(run) == result);
    CHECK(!lasrust_run_plan_json(run) && !lasrust_run_plan_text(run));
    CHECK(!lasrust_run_info_json(run) && !lasrust_run_info_text(run));
    lasrust_run_free(run);

    /* Nobody takes the events until it has ended: they are there, also after the
       questions how it ended. */
    pipeline = pipeline_of(las, "1.5", "", "{\"algoname\": \"info\"}, " SUMMARY);
    run = lasrust_run_start(pipeline, NULL);
    while (lasrust_run_kind(run) == LASRUST_RUNNING) pause_for(1);
    CHECK(lasrust_run_wait(run) == LASRUST_COMPLETED && lasrust_run_result(run));
    for (events = 0; lasrust_run_next(run, 0, &event) == LASRUST_EVENT;)
        events += strstr(event, "\"text\"") != NULL;
    CHECK(events);
    lasrust_run_free(run);

    /* The plan. */
    run = lasrust_run_plan(pipeline, NULL);
    CHECK(lasrust_run_wait(run) == LASRUST_COMPLETED);
    keep("plan", lasrust_run_plan_json(run));
    CHECK(lasrust_run_plan_text(run) && strcmp(lasrust_run_plan_text(run), lasrust_run_plan_json(run)));
    CHECK(!lasrust_run_result(run) && !lasrust_run_info_json(run));
    lasrust_run_free(run);

    /* Refused, by its options. */
    run = lasrust_run_start(pipeline, "{\"thread\": 2}");
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "thread");
    lasrust_run_free(run);
    run = lasrust_run_start(pipeline, "\xff");
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "UTF-8");
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);

    /* Refused, by its source. */
    pipeline = pipeline_of("no_such.las", "0", "", SUMMARY);
    run = lasrust_run_start(pipeline, NULL);
    CHECK(lasrust_run_wait(run) == LASRUST_REFUSED);
    HAS(lasrust_run_error(run), "no_such.las");
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);

    /* Failed, by a file with damage. */
    pipeline = pipeline_of(damaged, "0", "", SUMMARY);
    run = lasrust_run_start(pipeline, NULL);
    CHECK(lasrust_run_wait(run) == LASRUST_FAILED);
    CHECK(lasrust_run_error(run) && !lasrust_run_result(run));
    keep("report", lasrust_run_report(run));
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);

    /* The headers, and incomplete, by a source that is not there. */
    names[0] = las;
    names[1] = "no_such.las";
    run = lasrust_run_info(names, 1);
    CHECK(lasrust_run_wait(run) == LASRUST_COMPLETED && !lasrust_run_error(run));
    keep("info", lasrust_run_info_json(run));
    CHECK(lasrust_run_info_text(run) && strcmp(lasrust_run_info_text(run), lasrust_run_info_json(run)));
    CHECK(!lasrust_run_result(run));
    lasrust_run_free(run);
    run = lasrust_run_info(names, 2);
    CHECK(lasrust_run_wait(run) == LASRUST_INCOMPLETE);
    CHECK(lasrust_run_error(run) && lasrust_run_info_json(run));
    lasrust_run_free(run);
}

/* The next event with points, or null when the run has ended. */
static const char *next_points(lasrust_run *run) {
    const char *event;
    int next;
    while ((next = lasrust_run_next(run, 1000, &event)) != LASRUST_ENDED)
        if (next == LASRUST_EVENT && strstr(event, "\"points\",")) return event;
    return NULL;
}

static size_t points_of(const char *event) {
    const char *count = strstr(event, "\"points\":");
    CHECK(count);
    return (size_t)strtoul(count + strlen("\"points\":"), NULL, 10);
}

/* The points of each chunk (ST-44). */
static void points(void) {
    lasrust_pipeline *pipeline = pipeline_of(
        las, "1.5", "",
        "{\"algoname\": \"callback\", \"expose\": \"zc\", \"drop_buffer\": true}, " SUMMARY);
    lasrust_run *run = lasrust_run_start(pipeline, NULL);
    const char *event;
    char all[64];
    size_t count = 0, i;
    double sum = 0;
    unsigned long classes = 0;
    CHECK(!lasrust_run_column(run, 0));
    while ((event = next_points(run))) {
        size_t n = points_of(event);
        const double *z = lasrust_run_column(run, 0);
        const uint8_t *class_of = lasrust_run_column(run, 1);
        HAS(event, "{\"name\":\"Z\",\"type\":\"f64\"}");
        HAS(event, "{\"name\":\"Classification\",\"type\":\"u8\"}");
        CHECK((n > 0) == (z != NULL) && (n > 0) == (class_of != NULL));
        CHECK(!lasrust_run_column(run, 2) && !lasrust_run_column(run, (size_t)-1));
        CHECK(lasrust_run_kind(run) == LASRUST_RUNNING);
        for (i = 0; i < n; i++) sum += z[i], classes += class_of[i];
        count += n;
        keep("event", event);
    }
    CHECK(!lasrust_run_column(run, 0) && lasrust_run_kind(run) == LASRUST_COMPLETED);
    CHECK(count > 0 && sum != 0 && classes > 0);
    snprintf(all, sizeof all, "\"npoints\": %lu", (unsigned long)count);
    HAS(lasrust_run_result(run), all);
    keep("result", lasrust_run_result(run));
    lasrust_run_free(run);

    /* Whoever has points can wait for the end, and still has them. */
    run = lasrust_run_start(pipeline, NULL);
    do {
        event = next_points(run);
        CHECK(event);
    } while (!points_of(event));
    sum = *(const double *)lasrust_run_column(run, 0);
    CHECK(lasrust_run_wait(run) == LASRUST_COMPLETED);
    CHECK(sum == *(const double *)lasrust_run_column(run, 0));
    lasrust_run_free(run);
    /* And free the run while it goes on. */
    run = lasrust_run_start(pipeline, NULL);
    CHECK(next_points(run));
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);
}

BODY(stop_it) {
    pause_for(5);
    lasrust_run_stop(given);
    BODY_END;
}

BODY(wait_for_it) {
    CHECK(lasrust_run_wait(given) == LASRUST_STOPPED);
    BODY_END;
}

/* Until the run has begun: its text is there, and it stands still soon, since it has more
   to say than it keeps. */
static void until_a_text(lasrust_run *run) {
    const char *event;
    do
        CHECK(lasrust_run_next(run, 10000, &event) == LASRUST_EVENT);
    while (!strstr(event, "\"text\""));
}

static void stopped_and_freed(void) {
    lasrust_pipeline *pipeline = long_pipeline();
    int i;
    for (i = 0; i < 20; i++) {
        const char *event;
        thread stopper, waiters[2];
        lasrust_run *run = lasrust_run_start(pipeline, NULL);
        until_a_text(run);
        CHECK(lasrust_run_kind(run) == LASRUST_RUNNING && !lasrust_run_error(run));
        CHECK(!lasrust_run_result(run) && !lasrust_run_report(run));
        /* One thread takes the events and another stops it, then two wait. */
        stopper = begin(stop_it, run);
        while (lasrust_run_next(run, 1000, &event) != LASRUST_ENDED) {}
        waiters[0] = begin(wait_for_it, run);
        waiters[1] = begin(wait_for_it, run);
        join(waiters[0]);
        join(waiters[1]);
        join(stopper);
        CHECK(lasrust_run_error(run) && !lasrust_run_result(run));
        keep("report", lasrust_run_report(run));
        lasrust_run_free(run);
        CHECK(!is_there("all.las"));

        /* Freed while it goes on. */
        run = lasrust_run_start(pipeline, NULL);
        if (i % 2) until_a_text(run);
        lasrust_run_free(run);
        CHECK(!is_there("all.las"));
    }
    lasrust_pipeline_free(pipeline);
}

#if !defined(_WIN32)

static int entries(const char *of) {
    DIR *open = opendir(of);
    int count = 0;
    CHECK(open);
    while (readdir(open)) count++;
    closedir(open);
    return count;
}

static void handler(int signal) { (void)signal; }

/* What belongs to the process is as it was (BN-5). */
static void the_process_stays(void) {
    struct rlimit before, after;
    int files = entries("/dev/fd"), names = entries(dir), i;
    lasrust_pipeline *pipeline = long_pipeline();
    signal(SIGINT, handler);
    CHECK(getrlimit(RLIMIT_NOFILE, &before) == 0);
    for (i = 0; i < 5; i++) {
        lasrust_run *run = lasrust_run_start(pipeline, NULL);
        until_a_text(run);
        lasrust_run_free(run);
    }
    lasrust_pipeline_free(pipeline);
    CHECK(getrlimit(RLIMIT_NOFILE, &after) == 0 && before.rlim_cur == after.rlim_cur);
    CHECK(signal(SIGINT, SIG_DFL) == handler);
    CHECK(entries("/dev/fd") == files && entries(dir) == names);
}

/* A pipeline whose log goes to a named pipe: nothing happens until somebody reads it. */
static lasrust_pipeline *with_log(char *path, size_t size) {
    char name[2048], processing[4096];
    snprintf(path, size, "%s/pipe", dir);
    CHECK(mkfifo(path, 0600) == 0);
    quote(name, path);
    snprintf(processing, sizeof processing, "\"log_file\": %s", name);
    return pipeline_of(las, "1.5", processing, SUMMARY);
}

BODY(take_all) {
    const char *event;
    while (lasrust_run_next(given, UINT32_MAX, &event) != LASRUST_ENDED) {}
    BODY_END;
}

/* A question does not wait for a thread that waits for an event: none comes before the
   pipe is read, which is after the answers. If one waits, the alarm ends the program. */
static void asked_while_another_waits(void) {
    char path[1024];
    lasrust_pipeline *pipeline = with_log(path, sizeof path);
    lasrust_run *run = lasrust_run_start(pipeline, NULL);
    thread taker = begin(take_all, run);
    FILE *pipe;
    pause_for(300);
    alarm(60);
    CHECK(lasrust_run_kind(run) == LASRUST_RUNNING && !lasrust_run_error(run) && !lasrust_run_result(run));
    alarm(0);
    pipe = fopen(path, "r");
    CHECK(pipe);
    while (fgetc(pipe) != EOF) {}
    fclose(pipe);
    join(taker);
    CHECK(lasrust_run_kind(run) == LASRUST_COMPLETED);
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);
    unlink(path);
}

/* Both signals have their default action here, and end a program (D441). */
static void writes_that_fail(void) {
    char path[1024];
    sigset_t before, after;
    lasrust_pipeline *pipeline;
    lasrust_run *run;
    FILE *pipe;
    signal(SIGPIPE, SIG_DFL);
    signal(SIGXFSZ, SIG_DFL);
    pthread_sigmask(SIG_SETMASK, NULL, &before);
    CHECK(!sigismember(&before, SIGPIPE) && !sigismember(&before, SIGXFSZ));

    /* A log to a pipe whose reader goes. */
    pipeline = with_log(path, sizeof path);
    run = lasrust_run_start(pipeline, NULL);
    pipe = fopen(path, "r");
    CHECK(pipe && fgetc(pipe) != EOF);
    fclose(pipe);
    CHECK(lasrust_run_wait(run) == LASRUST_COMPLETED);
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);
    unlink(path);

#if !defined(__APPLE__)
    /* A file beyond the limit. macOS sends the signal to the process. */
    {
        struct rlimit all, small;
        CHECK(getrlimit(RLIMIT_FSIZE, &all) == 0);
        small = all;
        small.rlim_cur = 4096;
        CHECK(setrlimit(RLIMIT_FSIZE, &small) == 0);
        pipeline = long_pipeline();
        run = lasrust_run_start(pipeline, NULL);
        CHECK(lasrust_run_wait(run) == LASRUST_FAILED);
        HAS(lasrust_run_error(run), "File too large");
        lasrust_run_free(run);
        lasrust_pipeline_free(pipeline);
        CHECK(setrlimit(RLIMIT_FSIZE, &all) == 0 && !is_there("all.las"));
    }
#endif
    pthread_sigmask(SIG_SETMASK, NULL, &after);
    CHECK(!sigismember(&after, SIGPIPE) && !sigismember(&after, SIGXFSZ));
}

/* A run whose stages have loops in parallel, to its end. */
static void a_run_in_parallel(void) {
    lasrust_pipeline *pipeline = pipeline_of(
        las, "0", "",
        "{\"algoname\": \"rasterize\", \"uid\": \"r\", \"res\": 1, \"window\": 1, \"method\": "
        "\"max\", \"output\": \"\"}, {\"algoname\": \"focal\", \"connect\": \"r\", \"size\": 3, "
        "\"fun\": \"mean\", \"output\": \"\"}, {\"algoname\": \"pit_fill\", \"connect\": \"r\", "
        "\"output\": \"\"}, " SUMMARY);
    lasrust_run *run = lasrust_run_start(pipeline, "{\"threads\": 4}");
    int kind = lasrust_run_wait(run);
    if (kind != LASRUST_COMPLETED) fprintf(stderr, "%s\n", lasrust_run_error(run));
    CHECK(kind == LASRUST_COMPLETED);
    lasrust_run_free(run);
    lasrust_pipeline_free(pipeline);
}

static void wait_for_child(pid_t child) {
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static void forked(void) {
    lasrust_pipeline *pipeline = long_pipeline();
    int i;
    for (i = 0; i < 10; i++) {
        lasrust_run *run;
        pid_t child;
        /* While no run goes on, the child has runs of its own. */
        a_run_in_parallel();
        child = fork();
        if (!child) {
            alarm(60);
            a_run_in_parallel();
            _exit(0);
        }
        wait_for_child(child);

        /* While one goes on, the child lets go of it, and the parent keeps it. */
        run = lasrust_run_start(pipeline, NULL);
        until_a_text(run);
        child = fork();
        if (!child) {
            const char *event;
            alarm(60);
            CHECK(lasrust_run_next(run, 1000, &event) == LASRUST_ENDED && !event);
            CHECK(lasrust_run_kind(run) == LASRUST_FAILED && lasrust_run_wait(run) == LASRUST_FAILED);
            HAS(lasrust_run_error(run), "fork");
            CHECK(!lasrust_run_result(run) && !lasrust_run_report(run));
            lasrust_run_stop(run);
            lasrust_run_free(run);
            HAS(lasrust_pipeline_describe(pipeline), "write_las");
            lasrust_pipeline_free(pipeline);
            _exit(0);
        }
        wait_for_child(child);
        CHECK(lasrust_run_kind(run) == LASRUST_RUNNING);
        lasrust_run_stop(run);
        CHECK(lasrust_run_wait(run) == LASRUST_STOPPED);
        lasrust_run_free(run);
    }
    lasrust_pipeline_free(pipeline);
}

#endif

int main(int count, char **given) {
    if (count == 1) return printf("%d\n", (int)lasrust_has_remote()) < 0;
    CHECK(count == 4);
    las = given[1];
    damaged = given[2];
    dir = given[3];
    null_and_wrong_texts();
    every_outcome();
    points();
    stopped_and_freed();
#if !defined(_WIN32)
    the_process_stays();
    asked_while_another_waits();
    writes_that_fail();
    forked();
#endif
    puts("all of it");
    return 0;
}
