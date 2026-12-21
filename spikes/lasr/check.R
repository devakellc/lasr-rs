# P0-4, lasR side: checks that the timed pipelines decode the points, and the
# values used to check the Rust decoders.
#
#   Rscript check.R RLIB FILE

args <- commandArgs(trailingOnly = TRUE)
stopifnot(length(args) == 2)
rlib <- args[1]
file <- args[2]
library(lasR, lib.loc = rlib)

# 1. Verbose runs: the reader reports how it decoded and how many points.
read <- reader() + lasR:::nothing(read = TRUE)
for (strategy in list(sequential(), concurrent_points(4))) {
  t <- system.time(exec(read, on = file, ncores = strategy, verbose = TRUE))
  cat(sprintf("CHECK read elapsed_s=%.3f\n", t[["elapsed"]]))
}

# 2. Without reading: the header only.
none <- reader() + lasR:::nothing(read = FALSE)
t <- system.time(exec(none, on = file, ncores = sequential()))
cat(sprintf("CHECK no-read elapsed_s=%.3f\n", t[["elapsed"]]))

# 3. The summary: number of points and points per class.
s <- exec(reader() + summarise(), on = file, ncores = sequential())
cat(sprintf("CHECK summarise npoints=%d\n", s$npoints))
cls <- s$npoints_per_class
cat("CHECK summarise classes=",
    paste(names(cls), cls, sep = ":", collapse = ","), "\n", sep = "")

# 4. Sums of the coordinates, from the points lasR hands to R. R sums with
#    an extended precision accumulator.
sums <- function(data) {
  list(n = nrow(data), x = sum(data$X), y = sum(data$Y), z = sum(data$Z),
       class2 = sum(data$Classification == 2))
}
cb <- reader() + callback(sums, expose = "xyzc")
r <- exec(cb, on = file, ncores = concurrent_points(4))
cat(sprintf("CHECK callback n=%d sum_x=%.4f sum_y=%.4f sum_z=%.4f class2=%d\n",
            r$n, r$x, r$y, r$z, r$class2))
