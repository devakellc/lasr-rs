# summarise with metrics on the bcts tiles cut into 250 m chunks.
#
# Covers: by-grid chunks (DM-18, DM-21, V1), chunk order of the metrics
# Golden: yes
# Shows: 2,834,452 points for 2,834,350: points on the edges of the chunks are
# counted twice (V1)
pipeline <- reader() + summarise(metrics = c("count", "z_max"))
on <- large("lasr", "bcts", paste0("bcts_", 1:4, ".laz"))
with <- list(ncores = concurrent_points(2), chunk = 250)
