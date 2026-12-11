# The synthetic file crs/none.las through summarise, write_las and
# rasterize: the CRS each one reports or writes.
#
# Covers: CRS read (DM-35, DM-36, V22), written to LAS (IO-26, V25) and to
# GeoTIFF (IO-56)
# Golden: yes
# Deviations: OQ-16: guid and file_source_id, which lasR sets to 0
# [none.las#header:guid, none.las#header:file_source_id]
pipeline <- reader() + summarise() + write_las(out("none.las")) +
  rasterize(10, "max", ofile = out("none.tif"))
on <- fixture("synthetic", "crs", "none.las")
with <- list(ncores = sequential())
