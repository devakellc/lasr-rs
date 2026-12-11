# P0-6: lasR reads the rectangle of the remote EPT benchmark and counts its
# points with summarise(), as lasR's own EPT benchmark does
# (benchmarks/ept/ept_parallel_acquisition.R on lasR's branch
# benchmark-ept-acqusition).
#
#   CPL_VSIL_SHOW_NETWORK_STATS=YES \
#       Rscript lasr/ept.R RLIB URL XMIN YMIN XMAX YMAX [STRATEGY [N]]
#
# RLIB is the private library that holds the lasR to run. STRATEGY is
# "default" (exec() without ncores), "sequential", "concurrent_files" or
# "concurrent_points", with N threads; "warmup" runs the warm-up alone.
# Prints one RESULT line. With CPL_VSIL_SHOW_NETWORK_STATS=YES, GDAL prints
# the requests and bytes of the whole process as JSON when it exits.
args <- commandArgs(trailingOnly = TRUE)
rlib <- args[1]
url <- args[2]
r <- as.numeric(args[3:6])
strategy <- if (length(args) >= 7) args[7] else "default"
n <- if (length(args) >= 8) as.integer(args[8]) else 1L

suppressMessages(library(lasR, lib.loc = rlib))

ncores <- switch(strategy,
  default = NULL,
  warmup = NULL,
  sequential = sequential(),
  concurrent_files = concurrent_files(n),
  concurrent_points = concurrent_points(n),
  stop("unknown strategy ", strategy)
)
run <- function(pipeline) {
  if (is.null(ncores)) exec(pipeline, on = url, progress = FALSE)
  else exec(pipeline, on = url, ncores = ncores, progress = FALSE)
}

# Warm-up, as in lasR's benchmark: the root tile only. It loads what the
# first exec() of a process loads; GDAL then also holds ept.json and the
# root hierarchy file in its cache.
w <- run(reader(depth = 0) + summarise())
cat(sprintf("WARMUP npoints=%.0f\n", as.numeric(w$npoints)))
if (strategy == "warmup") quit(save = "no")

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
