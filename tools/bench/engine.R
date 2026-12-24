# The lasR side of tools/bench/engine.py: one process for each round and case.
#
#   Rscript engine.R RLIB time NCORES CASE BUFFER CHUNK FILE...
#   Rscript engine.R RLIB check NCORES CASE BUFFER CHUNK FILE...
#
# RLIB is the private library that holds lasR. NCORES 1 runs sequential(), more
# concurrent_points(NCORES). CASE is `load`, reader() + nothing(read = TRUE), or
# `stream`, reader() + nothing(stream = TRUE), as in spikes/lasr/decode.R; BUFFER
# and CHUNK are in metres, 0 for none.
#
# time runs the pipeline once on lasR's small example, untimed, which starts what
# the first exec() of a process starts, then once on the files: the wall time of
# exec(), the CPU time of the process and its highest resident memory. check gives
# the points: how many of each chunk with those of the buffer, and of all core
# points the sums of the coordinates and how many are of class 2.

args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) >= 7)
rlib <- args[1]
what <- args[2]
ncores <- as.integer(args[3])
case <- args[4]
buffer <- as.numeric(args[5])
chunk <- as.numeric(args[6])
files <- args[-(1:6)]

library(lasR, lib.loc = rlib)
strategy <- if (ncores == 1) sequential() else concurrent_points(ncores)
go <- function(p, on, ...) {
  options <- list(p, on = on, ncores = strategy, ...)
  do.call(exec, options)
}

if (what == "check") {
  sums <- function(data) {
    core <- if ("Buffer" %in% names(data)) !data$Buffer else rep(TRUE, nrow(data))
    list(all = nrow(data), core = sum(core), x = sum(data$X[core]),
         y = sum(data$Y[core]), z = sum(data$Z[core]),
         ground = sum(data$Classification[core] == 2))
  }
  r <- go(reader() + callback(sums, expose = "xyzcB"), files, buffer = buffer,
          chunk = chunk)
  if (!is.null(names(r))) r <- list(r)
  total <- function(name) sum(vapply(r, function(one) as.numeric(one[[name]]), 0))
  cat(sprintf("CHECK all=%.0f core=%.0f x=%.3f y=%.3f z=%.3f ground=%.0f\n",
              total("all"), total("core"), total("x"), total("y"), total("z"),
              total("ground")))
} else {
  p <- reader() + switch(case,
    load = lasR:::nothing(read = TRUE),
    stream = lasR:::nothing(stream = TRUE)
  )
  small <- system.file("extdata", "las14_pdrf6.laz", package = "lasR",
                       lib.loc = rlib)
  invisible(go(p, small))
  t <- system.time(go(p, files, buffer = buffer, chunk = chunk))
  status <- readLines("/proc/self/status")
  peak <- as.numeric(gsub("[^0-9]", "", grep("^VmHWM", status, value = TRUE)))
  cat(sprintf("RESULT wall_s=%.4f cpu_s=%.2f peak_mib=%.0f\n", t[["elapsed"]],
              t[["user.self"]] + t[["sys.self"]], peak / 1024))
}
