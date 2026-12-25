# transform_with() that gives each point the number of the tree whose crown is
# over it, as the help of lasR shows.
#
# Covers: transform_with the crowns (ST-32, D387)
# Golden: yes
# Deviations: V386: the heights of cells, cut to 1/1000 [tops.geojson#z]; V447:
# points as near to one tree as to another [labels.laz#attribute:tree_id]
chm <- rasterize(1, "max", ofile = "")
tops <- local_maximum_raster(chm, 5, ofile = out("tops.geojson"))
tree <- region_growing(chm, tops, max_cr = 10, ofile = out("crowns.tif"))
pipeline <- reader() + chm + tops + tree +
  add_extrabytes("int", "tree_id", "Tree segmentation ID") +
  transform_with(tree, operator = "=", store_in_attribute = "tree_id",
    bilinear = FALSE) +
  write_las(out("labels.laz"))
on <- large("lasr", "MixedConifer.las")
with <- list(ncores = sequential())
