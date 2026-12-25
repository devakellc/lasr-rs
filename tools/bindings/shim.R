# Runs a pipeline through the C interface, as a package of R would (P6c-2). $SHIM is what
# run.sh made of shim.c.
dyn.load(Sys.getenv("SHIM"))

# `show` gets each event, a list with its `kind`. An interrupt of the user stops the run,
# and is one for the caller too, once the run has ended and removed what it had begun.
run_pipeline <- function(file, options = NULL, show = show_event) {
  ran <- .Call("lasr_shim_run", enc2utf8(file), options, function(event) show(jsonlite::fromJSON(event)))
  names(ran) <- c("kind", "result", "error", "stopped")
  if (ran$stopped) stop(structure(class = c("interrupt", "condition"), list(message = ran$error, call = NULL)))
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
