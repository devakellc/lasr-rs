# Conditions with text after a number, on the synthetic format 6 dataset: two
# conditions joined by "&", a unit, a range written as in mathematics.
#
# Covers: conditions (FX-1)
# Golden: yes
# Shows: lasR reads the number and ignores the rest: "Z > 205 & Z < 210" and
# "Z > 205m" keep the points of "Z > 205", and "Z < 210 < 215" those of
# "Z < 210" (V151)
# Deviations: V151: lasr-rs refuses the first three conditions, and gives the
# last [/0/summary, /1/summary, /2/summary]
s <- function(f) summarise(filter = f)
pipeline <- reader() + s("Z > 205 & Z < 210") + s("Z > 205m") +
  s("Z < 210 < 215") + s("Z > 205")
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
