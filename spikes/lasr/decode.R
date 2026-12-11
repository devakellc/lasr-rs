# P0-4, lasR side: wall time of exec() for three pipelines on one file, timed
# inside R so that the start of R is not counted.
#
#   Rscript decode.R RLIB FILE NCORES REPS [WARMUP [PIPELINES]]
#
# RLIB is the private library holding lasR built at the reference commit.
# NCORES 1 runs sequential(), more runs concurrent_points(NCORES). Each
# pipeline runs WARMUP times untimed (default 1), then REPS rounds run each
# pipeline once. PIPELINES is a comma-separated subset of:
#
# - read:      reader() + nothing(read = TRUE): loads every point in memory
# - stream:    reader() + nothing(stream = TRUE): reads every point, one at a
#              time, and keeps none
# - summarise: reader() + summarise(), which streams

args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) >= 4)
rlib <- args[1]
path <- args[2]
ncores <- as.integer(args[3])
reps <- as.integer(args[4])
warmup <- if (length(args) >= 5) as.integer(args[5]) else 1L

library(lasR, lib.loc = rlib)
strategy <- if (ncores == 1) sequential() else concurrent_points(ncores)

pipelines <- list(
  read = reader() + lasR:::nothing(read = TRUE),
  stream = reader() + lasR:::nothing(stream = TRUE),
  summarise = reader() + summarise()
)
if (length(args) >= 6) pipelines <- pipelines[strsplit(args[6], ",")[[1]]]

# The number of points of a LAS 1.4 header, a 64-bit integer at byte 247.
con <- file(path, "rb")
seek(con, 247)
words <- readBin(con, "integer", n = 2, size = 4, endian = "little")
close(con)
npoints <- (words[1] %% 2^32) + words[2] * 2^32

# Time on a CPU and time waiting for one of the main thread of R, from the
# scheduler statistics. With one thread it runs the whole pipeline; with
# more, lasR's decoding threads end with each run and are not counted.
sched <- function() {
  as.numeric(strsplit(readLines("/proc/self/schedstat"), " ")[[1]][1:2]) / 1e9
}

# Wall time; CPU time of the process, all threads included; wait of the main
# thread.
run <- function(p) {
  s0 <- sched()
  t <- system.time(exec(p, on = path, ncores = strategy))
  s1 <- sched()
  c(wall = t[["elapsed"]], cpu = t[["user.self"]] + t[["sys.self"]],
    wait = s1[2] - s0[2])
}

for (w in seq_len(warmup)) for (p in pipelines) run(p)
times <- lapply(pipelines, function(p) NULL)
for (r in seq_len(reps)) {
  for (name in names(pipelines)) {
    times[[name]] <- rbind(times[[name]], run(pipelines[[name]]))
  }
}

for (name in names(pipelines)) {
  t <- times[[name]][, "wall"]
  cpu <- median(times[[name]][, "cpu"])
  cat(sprintf(paste(
    "RESULT lasr-%s threads=%d median_s=%.4f best_s=%.4f median_mpts=%.2f",
    "best_mpts=%.2f cpu_s=%.4f cpu_mpts=%.2f wait_s=%.4f runs=[%s]\n"),
    name, ncores, median(t), min(t), npoints / median(t) / 1e6,
    npoints / min(t) / 1e6, cpu, npoints / cpu / 1e6,
    median(times[[name]][, "wait"]), paste(sprintf("%.4f", t), collapse = " ")
  ))
}
