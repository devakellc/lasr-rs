# head n given to summarise, which is not a reader. lasR's builder of
# summarise does not check it, while that of write_las refuses it.
#
# Covers: head n outside the reader (FX-16, D24)
# Golden: yes
# Shows: lasR ignores it: the 73,403 points are counted (V61)
# Deviations: V61: lasr-rs refuses head n outside the reader at plan time
# (FX-16), where lasR ignores it [/0/summary]
pipeline <- reader() + summarise(filter = "head 10")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
