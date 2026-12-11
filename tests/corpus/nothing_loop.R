# nothing(loop = TRUE): the points are loaded and visited one by one.
#
# Covers: nothing (8.1), loop
# Golden: yes
pipeline <- reader() + nothing(loop = TRUE)
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
