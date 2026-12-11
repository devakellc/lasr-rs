# summarise on the bcts tiles where the two middle tiles only serve as a
# buffer.
#
# Covers: noprocess (EN-5, EN-7, DM-17)
# Golden: yes
pipeline <- reader() + summarise(metrics = "count")
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = sequential(), buffer = 10,
             noprocess = c(FALSE, TRUE, TRUE, FALSE))
