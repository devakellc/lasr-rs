# Rasters of a triangulation by lasR on one thread, for ranges.py:
#   ranges.R square             the square of the first benchmark tile
#   ranges.R runs NAME...       every raster of every cloud, once for each name
#   ranges.R pits               pit_fill of the port's canopy models
suppressMessages(library(lasR))
a <- commandArgs(TRUE)
D <- "/runs/"
w <- list(ncores = sequential(), progress = FALSE)
run <- function(p, on) invisible(exec(p, on = on, with = w))
cloud <- function(f) switch(f, topo = "/data/lasr/Topography.las", mixed = "/data/lasr/MixedConifer.las", paste0(D, f, ".las"))
clouds <- c("dense", "topo", "mixed")
if (a[1] == "square") {
  run(reader_rectangles(502500, 4378500, 502700, 4378700) + write_las(cloud("dense")), "/data/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz")
} else if (a[1] == "pits") {
  for (f in clouds) {
    chm <- load_raster(paste0(D, "one_", f, "_chm_port.tif"))
    run(reader() + chm + pit_fill(chm, ofile = paste0(D, "one_", f, "_filled_port.tif")), cloud(f))
  }
} else {
  for (r in a[-1]) for (f in clouds) for (one in c("", "one_")) {
    o <- function(n) paste0(D, one, f, "_", n, "_", r, ".tif")
    tin <- triangulate(filter = keep_first())
    chm <- rasterize(0.5, tin, ofile = o("chm"))
    run(reader() + tin + chm + pit_fill(chm, ofile = o("filled")), cloud(paste0(one, f)))
    tin <- triangulate(filter = keep_ground())
    run(reader() + tin + rasterize(1, tin, ofile = o("dtm1")) + rasterize(0.5, tin, ofile = o("dtm05")), cloud(paste0(if (one != "") "ground_", f)))
  }
}
