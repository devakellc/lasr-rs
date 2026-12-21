# P0-6: lasR reads the rectangle of the remote EPT benchmark and counts its
# points with summarise(), as lasR's own EPT benchmark does
# (benchmarks/ept/ept_parallel_acquisition.R on lasR's branch
# benchmark-ept-acqusition).
#
#   CPL_VSIL_SHOW_NETWORK_STATS=YES \
#       Rscript lasr/ept.R RLIB URL XMIN YMIN XMAX YMAX [STRATEGY [N [MODE]]]
#
# RLIB is the private library that holds the lasR to run. STRATEGY is
# "default" (exec() without ncores), "sequential", "concurrent_files" or
# "concurrent_points", with N threads. MODE "query" (the default) runs the
# warm-up and then the query; "warmup" runs the warm-up alone, with the same
# strategy, so that its requests can be subtracted from those of a query
# process. STRATEGY "warmup" is the warm-up alone with the default strategy
# (the first version of this script). Prints the thread counts lasR sees, a
# WARMUP line and, for a query, one RESULT line. With
# CPL_VSIL_SHOW_NETWORK_STATS=YES, GDAL prints the requests and bytes of the
# whole process as JSON when it exits.
args <- commandArgs(trailingOnly = TRUE)
rlib <- args[1]
url <- args[2]
r <- as.numeric(args[3:6])
strategy <- if (length(args) >= 7) args[7] else "default"
n <- if (length(args) >= 8) as.integer(args[8]) else 1L
mode <- if (length(args) >= 9) args[9] else "query"
if (strategy == "warmup") {
  strategy <- "default"
  mode <- "warmup"
}

suppressMessages(library(lasR, lib.loc = rlib))

# What lasR sees of the CPUs: the default strategy of exec() is
# concurrent_points(half_cores()).
cat(sprintf("THREADS ncores=%d half_cores=%d\n", lasR::ncores(), lasR::half_cores()))

ncores <- switch(strategy,
  default = NULL,
  sequential = sequential(),
  concurrent_files = concurrent_files(n),
  concurrent_points = concurrent_points(n),
  stop("unknown strategy ", strategy)
)
run <- function(pipeline) {
  if (is.null(ncores)) exec(pipeline, on = url, progress = FALSE)
  else exec(pipeline, on = url, ncores = ncores, progress = FALSE)
}

# Warm-up: the root tile only, as in lasR's benchmark, but with the strategy
# of the run, where lasR's benchmark uses sequential(). It loads what the
# first exec() of a process loads; GDAL then also holds in its cache the
# files the warm-up read.
t0 <- Sys.time()
w <- run(reader(depth = 0) + summarise())
cat(sprintf(
  "WARMUP strategy=%s n=%d mode=%s wall_s=%.3f npoints=%.0f\n", strategy, n, mode,
  as.numeric(difftime(Sys.time(), t0, units = "secs")), as.numeric(w$npoints)
))
if (mode == "warmup") quit(save = "no")

q <- reader_rectangles(r[1], r[2], r[3], r[4]) + summarise()
invisible(gc(full = TRUE))
cpu0 <- proc.time()
t0 <- Sys.time()
ans <- run(q)
wall <- as.numeric(difftime(Sys.time(), t0, units = "secs"))
cpu <- proc.time() - cpu0
# The global strategy of lasR, which exec() uses when ncores is not given;
# unset unless set_parallel_strategy() was called.
options <- paste(
  if (is.null(lasR:::LASROPTIONS$strategy)) "unset" else lasR:::LASROPTIONS$strategy,
  if (is.null(lasR:::LASROPTIONS$ncores)) "unset" else lasR:::LASROPTIONS$ncores,
  sep = ":"
)
w <- warnings()
cat(sprintf("WARNINGS %d\n", length(w)))
if (length(w) > 0) print(head(w, 3))
cat(sprintf(
  "RESULT lasr version=%s strategy=%s n=%d wall_s=%.3f user_s=%.2f sys_s=%.2f npoints=%.0f options=%s\n",
  as.character(packageVersion("lasR", lib.loc = rlib)), strategy, n, wall,
  cpu[["user.self"]] + cpu[["user.child"]], cpu[["sys.self"]] + cpu[["sys.child"]],
  as.numeric(ans$npoints), options
))
