# summarise on the synthetic EPT dataset, which has a root tile and a
# hierarchy file reached through -1.
#
# Covers: EPT hierarchy (IO-39), equivalence with the LAS twin (VF-4)
# Golden: yes
# Deviations: none
pipeline <- reader() + summarise()
on <- fixture("synthetic", "pdrf6", "ept", "ept.json")
with <- list(ncores = sequential())
