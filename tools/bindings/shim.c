/* What a package of R needs in C to run a pipeline of lasrust through its C interface:
   run.sh compiles it with `R CMD SHLIB`, and shim.R calls it. The rules are in
   docs/c-interface.md. */

#include "lasrust.h"

#include <R.h>
#include <Rinternals.h>

/* R calls this when a jump left the function below before its end: an error of R, or
   memory that it does not have. */
static void forget(SEXP handle) {
    lasrust_run_free(R_ExternalPtrAddr(handle));
    R_ClearExternalPtr(handle);
}

/* Alone it leaves by a jump, and the run would go on. */
static void look(void *none) {
    (void)none;
    R_CheckUserInterrupt();
}

static void keep(SEXP list, int at, const char *text) {
    if (text)
        SET_VECTOR_ELT(list, at, ScalarString(mkCharCE(text, CE_UTF8)));
}

static void check(SEXP text, const char *what) {
    if (!isString(text) || LENGTH(text) != 1 || STRING_ELT(text, 0) == NA_STRING)
        error("%s is not one text", what);
}

/* Runs the pipeline of a file, calls `show` with the JSON of each event, and gives the
   kind, the result, the error, and whether the user interrupted it. When `show` gives
   FALSE it is stopped too, and that is no interrupt. */
SEXP lasrust_shim_run(SEXP file, SEXP options, SEXP show) {
    check(file, "the name of the pipeline");
    if (!isNull(options))
        check(options, "the JSON of the options");
    const char *path = translateCharUTF8(STRING_ELT(file, 0));
    const char *given = isNull(options) ? NULL : translateCharUTF8(STRING_ELT(options, 0));
    SEXP handle = PROTECT(R_MakeExternalPtr(NULL, R_NilValue, R_NilValue));
    SEXP list = PROTECT(allocVector(VECSXP, 4));
    R_RegisterCFinalizerEx(handle, forget, TRUE);

    lasrust_pipeline *pipeline = lasrust_pipeline_from_file(path);
    lasrust_run *run = lasrust_run_start(pipeline, given);
    lasrust_pipeline_free(pipeline);
    R_SetExternalPtrAddr(handle, run);

    int32_t next;
    const char *event;
    int stopped = 0, interrupted = 0;
    while ((next = lasrust_run_next(run, 100, &event)) != LASRUST_ENDED) {
        if (next == LASRUST_EVENT && !stopped) {
            /* Whether an interrupt left `show` by a jump; its errors stay in shim.R. */
            int jumped = 0;
            SEXP text = PROTECT(ScalarString(mkCharCE(event, CE_UTF8)));
            SEXP call = PROTECT(lang2(show, text));
            SEXP goes_on = R_tryEval(call, R_GlobalEnv, &jumped);
            interrupted = jumped;
            stopped = jumped || !asLogical(goes_on);
            UNPROTECT(2);
        }
        if (!stopped && !R_ToplevelExec(look, NULL))
            stopped = interrupted = 1;
        if (stopped)
            lasrust_run_stop(run);
    }

    SET_VECTOR_ELT(list, 0, ScalarInteger(lasrust_run_kind(run)));
    keep(list, 1, lasrust_run_result(run));
    keep(list, 2, lasrust_run_error(run));
    SET_VECTOR_ELT(list, 3, ScalarLogical(interrupted));
    forget(handle);
    UNPROTECT(2);
    return list;
}
