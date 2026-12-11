# nothing(read = TRUE): the points are loaded and nothing is done.
#
# Covers: nothing (8.1), loaded mode
# Golden: yes
pipeline <- reader() + nothing(read = TRUE)
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
