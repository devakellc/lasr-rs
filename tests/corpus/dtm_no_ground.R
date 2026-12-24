# A triangulation of no point: every cell is no data.
#
# Covers: triangulate with fewer than three places (ST-11, ST-12)
# Golden: yes
# Deviations: none
tin <- triangulate(filter = "Classification == 9")
pipeline <- reader() + tin + rasterize(2, tin, ofile = out("no_ground.tif"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
