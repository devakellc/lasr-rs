# The lasR side of tools/bench/engine.py: one process for each round and case.
#
#   Rscript engine.R RLIB time NCORES CASE BUFFER CHUNK FILE...
#   Rscript engine.R RLIB files NCORES CASE BUFFER CHUNK FILE...
#   Rscript engine.R RLIB nested NCORES CASE BUFFER CHUNK FILE...
#   Rscript engine.R RLIB check NCORES CASE BUFFER CHUNK FILE...
#
# RLIB is the private library that holds lasR. NCORES 1 runs sequential(), more
# concurrent_points(NCORES), with files concurrent_files(NCORES), which runs several
# chunks at once, and with nested nested(n, NCORES / n), n the lower of the files and
# NCORES, which does both; these are otherwise as time. CASE is `load`, reader() +
# nothing(read = TRUE), or `stream`, reader() + nothing(stream = TRUE), as in
# spikes/lasr/decode.R, or `raster:OUTPUT`, reader() + rasterize(1, "max"), for
# tools/bench/whole.py; BUFFER and CHUNK are in metres, 0 for none.
#
# time runs the pipeline once on lasR's small example, untimed, which starts what
# the first exec() of a process starts, then once on the files: the wall time of
# exec(), the CPU time of the process, its highest resident memory and what R and the
# library took before the first exec(). check gives
# the points: how many of each chunk with those of the buffer, and of all core
# points the sums of the coordinates, how many are of class 2 and how many each chunk has.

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
strategy <- if (ncores == 1) {
  sequential()
} else if (what == "files") {
  concurrent_files(ncores)
} else if (what == "nested") {
  outer <- min(ncores, length(files))
  nested(outer, ncores %/% outer)
} else {
  concurrent_points(ncores)
}
go <- function(p, on, ...) {
  options <- list(p, on = on, ncores = strategy, ...)
  do.call(exec, options)
}

if (what == "check") {
  all <- function(data) nrow(data)
  sums <- function(data) {
    list(core = nrow(data), x = sum(data$X), y = sum(data$Y), z = sum(data$Z),
         ground = sum(data$Classification == 2))
  }
  p <- reader() + callback(all, expose = "x") +
    callback(sums, expose = "xyzc", drop_buffer = TRUE)
  r <- go(p, files, buffer = buffer, chunk = chunk)
  every <- sum(unlist(r[[1]]))
  r <- r[[2]]
  if (!is.null(names(r))) r <- list(r)
  total <- function(name) sum(vapply(r, function(one) as.numeric(one[[name]]), 0))
  each <- vapply(r, function(one) as.numeric(one$core), 0)
  cat(sprintf("CHECK all=%.0f core=%.0f x=%.3f y=%.3f z=%.3f ground=%.0f chunks=%s\n",
              every, total("core"), total("x"), total("y"), total("z"),
              total("ground"), paste(sprintf("%.0f", each), collapse = ",")))
} else {
  pipeline <- function(output) {
    if (startsWith(case, "raster:")) return(reader() + rasterize(1, "max", ofile = output))
    reader() + switch(case,
      load = lasR:::nothing(read = TRUE),
      stream = lasR:::nothing(stream = TRUE)
    )
  }
  small <- system.file("extdata", "las14_pdrf6.laz", package = "lasR",
                       lib.loc = rlib)
  resident <- function(name) {
    line <- grep(name, readLines("/proc/self/status"), value = TRUE)
    as.numeric(gsub("[^0-9]", "", line)) / 1024
  }
  before <- resident("^VmRSS")
  invisible(go(pipeline(tempfile(fileext = ".tif")), small))
  p <- pipeline(sub("^raster:", "", case))
  t <- system.time(go(p, files, buffer = buffer, chunk = chunk))
  cat(sprintf("RESULT wall_s=%.4f cpu_s=%.2f peak_mib=%.0f before_mib=%.0f\n", t[["elapsed"]],
              t[["user.self"]] + t[["sys.self"]], resident("^VmHWM"), before))
}
