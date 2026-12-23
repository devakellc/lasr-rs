# One summarise() object used twice, before and after delete_points: lasR
# writes both stages with one uid, and runs both.
#
# Covers: two stages with one uid (EN-2, D111), one element per stage (EN-9)
# Golden: yes
# Shows: 30 points, then the 12 left
# Deviations: none
counts <- summarise()
pipeline <- reader() + counts + delete_points("Z < 976") + counts
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
