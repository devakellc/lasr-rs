# Heights above two ground points.
#
# Covers: transform_with a triangulation of fewer than three places or of one
# line (ST-11, ST-13)
# Golden: yes
# Deviations: V336: lasR deletes every point, lasr-rs gives each the height
# above the nearest ground point: the summary counts 240 [/0/summary]
tin <- triangulate(filter = c("X < 1002", "Y < 2001"))
pipeline <- reader() + tin + transform_with(tin) + summarise()
on <- fixture("synthetic", "edges", "window.las")
with <- list(ncores = sequential())
