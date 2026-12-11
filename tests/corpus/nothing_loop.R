# nothing(loop = TRUE): the points are loaded and visited one by one; then
# summarise counts them.
#
# Covers: nothing (8.1), loop
# Golden: yes
# Deviations: none
pipeline <- reader() + nothing(loop = TRUE) + summarise()
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
