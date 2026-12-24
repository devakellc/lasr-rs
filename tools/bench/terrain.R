# The lasR side of tools/bench/terrain.py: one process for each round and case.
#
#   Rscript terrain.R RLIB WARM PIPELINE
#
# RLIB is the private library that holds lasR. WARM and PIPELINE are pipelines in JSON,
# as lasR writes them, with the threads and the strategy in `processing`. WARM, over a
# small file, runs first and untimed: it starts what the first run of a process starts.
# Of PIPELINE the line RESULT gives the wall time of exec(), the CPU time of the process
# during it and the highest resident memory; and, when the last stage is `summarise`, how
# many points there are, and how many of each class, as CLASS:COUNT.

args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) == 3)
library(lasR, lib.loc = args[1])
go <- function(json) exec(json, on = character(), noread = TRUE)
invisible(go(args[2]))
t <- system.time(r <- go(args[3]))
status <- readLines("/proc/self/status")
peak <- as.numeric(gsub("[^0-9]", "", grep("^VmHWM", status, value = TRUE)))
cat(sprintf("RESULT wall_s=%.4f cpu_s=%.2f peak_mib=%.0f", t[["elapsed"]],
            t[["user.self"]] + t[["sys.self"]], peak / 1024))
if (is.list(r) && is.null(r$npoints) && !is.null(r$summary)) r <- r$summary
if (is.list(r) && !is.null(r$npoints)) {
  classes <- r$npoints_per_class
  cat(sprintf(" points=%.0f classes=%s", r$npoints,
              paste0(names(classes), ":", sprintf("%.0f", unlist(classes)), collapse = ",")))
}
cat("\n")
