# head n on ept-test-multi: lasR's EPT reader does not implement it.
#
# Covers: head n on an EPT source (FX-16, D24)
# Golden: yes
# Shows: lasR ignores it: 73,396 points, as summarise_ept (V61)
# Deviations: V61: lasr-rs keeps 100 points, the first of the tiles in the
# order of FX-16, where lasR ignores head n [/0/summary]
pipeline <- reader(filter = "head 100") + summarise()
on <- fixture("lasr", "ept-test-multi", "ept.json")
with <- list(ncores = sequential())
