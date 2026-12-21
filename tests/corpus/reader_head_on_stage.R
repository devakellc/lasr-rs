# head n given to summarise, which is not a reader. lasR's builder of
# summarise does not check it, while that of write_las refuses it.
#
# Covers: head n outside the reader (FX-16, OQ-26)
# Golden: yes
# Shows: lasR ignores it: the 73,403 points are counted
# Deviations: OQ-26: lasr-rs refuses head n outside the reader, which lasR
# ignores (proposed, FX-16) [/0/summary]
pipeline <- reader() + summarise(filter = "head 10")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
