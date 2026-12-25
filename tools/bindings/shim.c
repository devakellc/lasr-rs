/* What a package of R needs in C to run a pipeline of lasr-rs through its C interface:
   run.sh compiles it with `R CMD SHLIB`, and shim.R calls it. The rules are in
   docs/c-interface.md. */

#include "lasr.h"

#include <R.h>
#include <Rinternals.h>

/* R calls this when a jump left the function below before its end: an error of R, or
   memory that it does not have. */
static void forget(SEXP handle) {
    lasr_run_free(R_ExternalPtrAddr(handle));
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

/* Runs the pipeline of a file, calls `show` with the JSON of each event, and gives the
   kind, the result, the error, and whether the user stopped it. */
SEXP lasr_shim_run(SEXP file, SEXP options, SEXP show) {
    const char *path = translateCharUTF8(STRING_ELT(file, 0));
    const char *given = isNull(options) ? NULL : translateCharUTF8(STRING_ELT(options, 0));
    SEXP handle = PROTECT(R_MakeExternalPtr(NULL, R_NilValue, R_NilValue));
    SEXP list = PROTECT(allocVector(VECSXP, 4));
    R_RegisterCFinalizerEx(handle, forget, TRUE);

    lasr_pipeline *pipeline = lasr_pipeline_from_file(path);
    lasr_run *run = lasr_run_start(pipeline, given);
    lasr_pipeline_free(pipeline);
    R_SetExternalPtrAddr(handle, run);

    int32_t next;
    const char *event;
    int stopped = 0;
    while ((next = lasr_run_next(run, 100, &event)) != LASR_ENDED) {
        int failed = 0;
        if (next == LASR_EVENT && !stopped) {
            SEXP text = PROTECT(ScalarString(mkCharCE(event, CE_UTF8)));
            SEXP call = PROTECT(lang2(show, text));
            R_tryEval(call, R_GlobalEnv, &failed);
            UNPROTECT(2);
        }
        if (!stopped && (failed || !R_ToplevelExec(look, NULL))) {
            lasr_run_stop(run);
            stopped = 1;
        }
    }

    SET_VECTOR_ELT(list, 0, ScalarInteger(lasr_run_kind(run)));
    keep(list, 1, lasr_run_result(run));
    keep(list, 2, lasr_run_error(run));
    SET_VECTOR_ELT(list, 3, ScalarLogical(stopped));
    forget(handle);
    UNPROTECT(2);
    return list;
}
