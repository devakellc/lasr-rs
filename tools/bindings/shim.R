# Runs a pipeline through the C interface, as a package of R would (P6c-2). $SHIM is what
# run.sh made of shim.c.
dyn.load(Sys.getenv("SHIM"))

# `show` gets each event, a list with its `kind`. An interrupt of the user or an error of
# `show` stops the run, and is the same for the caller, once the run has ended and removed
# what it had begun. When it comes as the run has just ended by itself, the caller gets
# what the run gave, and a warning.
run_pipeline <- function(file, options = NULL, show = show_event) {
  failure <- NULL
  each <- function(event) tryCatch({ show(jsonlite::fromJSON(event)); TRUE }, error = function(e) { failure <<- e; FALSE })
  ran <- .Call("lasrust_shim_run", enc2utf8(file), options, each)
  names(ran) <- c("kind", "result", "error", "interrupted")
  if (ran$interrupted) failure <- structure(class = c("interrupt", "condition"), list(message = "the run was interrupted", call = NULL))
  if (ran$kind == 4) stop(failure)  # LASRUST_STOPPED
  if (!is.null(failure)) warning("the run had ended already: ", conditionMessage(failure), call. = FALSE)
  ran
}

# A line of progress that is written over, and what is told on lines of their own.
show_event <- function(event) {
  if (event$kind == "progress") {
    cat(sprintf("\r%3.0f %%, chunk %d of %d", floor(event$percent), event$chunks, event$of), if (event$is_last) "\n", sep = "", file = stderr())
  } else {
    cat(told(event), "\n", sep = "", file = stderr())
  }
}

told <- function(event) paste0(if (event$kind != "text") paste0(event$kind, ": "), event$text)
