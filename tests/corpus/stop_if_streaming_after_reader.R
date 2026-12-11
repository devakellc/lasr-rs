# stop_if_outside after the reader in a pipeline that streams (summarise
# without metrics): the stopped chunks are still read and streamed through
# the stages that follow stop_if.
#
# Covers: stop_if in streaming mode (EN-47, V18)
# Golden: yes
# Shows: 1,355,607 points, those of bcts_1 and bcts_2: stopped chunks are
# still read and streamed; the stages after stop_if are not set up for a
# stopped chunk, so they keep the box of the last chunk that was not stopped,
# or the coverage box given at parse time before any; bcts_1 counts whole in
# that coverage box, bcts_3 and bcts_4 fall outside the box of bcts_2 and
# count as buffer (V18)
# Deviations: V18: npoints and every field of the summary, 1,355,607 points in
# lasR, 823,945 in lasr-rs; V30: crs.wkt of the summary, which lasR makes with
# GDAL from the EPSG code
pipeline <- reader() + stop_if_outside(885100, 629450, 885150, 629500) +
  summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential())
