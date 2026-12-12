# write_las of the synthetic dataset of format 6 with version 2 (LAS 1.2) and
# no pdrf: an explicit request for formats 0 to 5. Every value of the dataset
# fits format 1.
#
# Covers: version without pdrf (IO-25)
# Expect: error, "pdrf > 5 is not compatible with version < 4"
# Shows: lasR chooses format 6 from the attributes, then refuses the pair when
# it opens the file, after the run has started (V48)
# Deviations: V48: lasR fails, lasr-rs writes LAS 1.2 of format 1, drops
# ScannerChannel and Overlap with a warning, and writes the CRS, a WKT whose
# root code is 26917, as GeoTIFF keys (IO-25) [result.json, dataset_v12.las]
pipeline <- reader() + write_las(out("dataset_v12.las"), version = 2)
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
