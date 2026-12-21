# write_las of the synthetic file crs/wkt_and_geotiff.las, whose WKT record
# (26917) and GeoTIFF keys (32617) disagree, as point format 6.
#
# Covers: the CRS of a written file of format 6 or more (IO-26, DM-38), pdrf
# of write_las (IO-25)
# Golden: yes
# Shows: lasR writes the WKT record and copies the GeoTIFF keys into a file
# of format 6, which LAS 1.4 forbids (V52)
# Deviations: V52: the GeoTIFF keys of the source (32617), which lasR copies
# beside the WKT record [wkt_and_geotiff_6.las#records,
# wkt_and_geotiff_6.las#header:number_of_vlrs,
# wkt_and_geotiff_6.las#header:offset_to_point_data]; V49: guid and
# file_source_id, which lasR sets to 0 [wkt_and_geotiff_6.las#header:guid,
# wkt_and_geotiff_6.las#header:file_source_id]; V15: PointSourceID above 32767,
# which lasR clamps [wkt_and_geotiff_6.las#attribute:PointSourceID,
# wkt_and_geotiff_6.las#points]
pipeline <- reader() + write_las(out("wkt_and_geotiff_6.las"), pdrf = 6)
on <- fixture("synthetic", "crs", "wkt_and_geotiff.las")
with <- list(ncores = sequential())
