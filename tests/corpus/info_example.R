# info on Example.las: lasR prints the header and returns nothing.
#
# Covers: info (ST-2), a stage that reads no point (EN-16)
pipeline <- reader() + info()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
