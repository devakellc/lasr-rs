# -keep_every_nth 7 on the bcts tiles with a buffer: LASlib counts along the
# stream it reads, buffer files included.
#
# Covers: FX-8, by-file chunks that read several files
# Golden: yes
pipeline <- reader(filter = "-keep_every_nth 7") + summarise()
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), buffer = 10)
