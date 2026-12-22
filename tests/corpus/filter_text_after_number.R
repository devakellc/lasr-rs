# Conditions of which lasR reads a part, on the synthetic format 6 dataset:
# two conditions joined by "&", in both orders of the operators, a unit, ranges
# written as in mathematics, and an operator written the wrong way round.
#
# Covers: conditions (FX-1, D124)
# Golden: yes
# Shows: lasR reads the number and ignores the rest: "Z > 205 & Z < 210" and
# "Z > 205m" keep the points of "Z > 205", and "Z < 210 < 215" those of
# "Z < 210"; what stands before the operator is the name of an attribute that
# is not there, 0 everywhere: "Z < 210 & Z >= -5" and "205 < Z <= 210" keep
# every point, and "Z => 205" none (V151)
# Deviations: V151: lasr-rs refuses the first six conditions, and gives the
# last [/0/summary, /1/summary, /2/summary, /3/summary, /4/summary,
# /5/summary]
s <- function(f) summarise(filter = f)
pipeline <- reader() + s("Z > 205 & Z < 210") + s("Z > 205m") +
  s("Z < 210 < 215") + s("Z < 210 & Z >= -5") + s("205 < Z <= 210") +
  s("Z => 205") + s("Z > 205")
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
