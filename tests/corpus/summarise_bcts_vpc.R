# summarise on bcts.vpc, the virtual point cloud of the four bcts tiles.
#
# Covers: VPC source (IO-43 to IO-47, P1-9: same counts as the files)
# Golden: yes
# Shows: the CRS is the one of the VPC (its proj:wkt2, a WKT 1 COMPD_CS) with
# epsg 0, not EPSG 3005 as read from the files
# Deviations: none
pipeline <- reader() + summarise()
on <- large("lasr", "bcts", "bcts.vpc")
with <- list(ncores = concurrent_points(2))
