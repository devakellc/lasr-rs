# One summarise per operator of the conditions on the synthetic format 6
# dataset, which is in the repository: every operator at a value that points
# hold, swapped bounds, absolute values, aliases, a scaled attribute, a flag,
# an attribute that is not there, and values that are infinite.
#
# Covers: conditions (FX-1 to FX-4, DM-5, DM-6), as filter_operators does on a
# file of the data directory
# Golden: yes
# Shows: an attribute that is not there reads as 0: "Amplitude < 1" keeps
# every point
# Deviations: none
s <- function(f) summarise(zwbin = 1, iwbin = 100, filter = f)
pipeline <- reader() +
  s("Z == 205") + s("Z != 205") + s("Z > 205") + s("Z >= 205") +
  s("Z < 205") + s("Z <= 205") + s("Classification %in% 1 5 9") +
  s("class %out% 1 5 9") + s("Z %between% 205 210") + s("Z %between% 210 205") +
  s("Z %outside% 205 210") + s("Z %outside% 210 205") + s("|ScanAngle| < 6") +
  s("|a| %between% 3 12") + s("ScanAngle<-6") + s(c("i > 500", "r == 1")) +
  s("n >= 2") + s("Overlap == 1") + s("ScannerChannel != 0") +
  s("gps_time > 300000000.01") + s("ud %in% 1 2 3 4 5 6 7 8 9 10 11 12") +
  s("Amplitude < 1") + s("Z < Inf") + s("x > 500030")
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
