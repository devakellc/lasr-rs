# One summarise per operator of the conditions, on Topography.las: !=, >=,
# <= and < at a value that 19 points hold, %in%, %out%, %between% at its
# bounds and with swapped bounds, %outside%, two conditions, aliases.
#
# Covers: conditions (FX-1, FX-2, DM-5), on stages other than the reader
# (EN-29); 19 points have Z = 805.82 exactly, so <= and < differ
# Golden: yes
# Deviations: none
s <- function(f) summarise(zwbin = 10, iwbin = 1000, filter = f)
pipeline <- reader() +
  s("Classification != 2") + s("Z >= 810") + s("Z <= 805.82") + s("Z < 805.82") +
  s("Intensity %in% 100 200 300") + s("c %out% 1 2") +
  s("Z %between% 800 810") + s("Z %between% 810 800") +
  s("Z %outside% 800 810") + s(c("Z > 800", "i > 500")) +
  s("return == 2") + s("ReturnNumber > 1")
on <- large("lasr", "Topography.las")
with <- list(ncores = sequential())
