# A circle on the synthetic COPC file written to LAS with buffer 0.
#
# Covers: bounded COPC query and write_las (V2, IO-53)
# Golden: yes
# Shows: exactly the 384 points of the disc are written
# Deviations: V49: guid and file_source_id, which lasR sets to 0
# [copc_circle.las#header:guid, copc_circle.las#header:file_source_id]
pipeline <- reader_circles(500030, 4400016, 6) +
  write_las(out("copc_circle.las"))
on <- fixture("synthetic", "pdrf6", "dataset.copc.laz")
with <- list(ncores = sequential())
