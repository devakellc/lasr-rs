# set_crs with a WKT string, then write_las of format 6 and summarise.
#
# Covers: set_crs by WKT (DM-37, DM-38), CRS of a LAS 1.4 file
# Golden: yes
# Deviations: V25: the WKT record lasR copies with a NUL added, and the offset
# to the point data [las14_26917.las#records,
# las14_26917.las#header:offset_to_point_data]
wkt <- paste0(
  'PROJCS["NAD83 / UTM zone 17N",GEOGCS["NAD83",',
  'DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,',
  '298.257222101,AUTHORITY["EPSG","7019"]],AUTHORITY["EPSG","6269"]],',
  'PRIMEM["Greenwich",0,AUTHORITY["EPSG","8901"]],',
  'UNIT["degree",0.0174532925199433,AUTHORITY["EPSG","9122"]],',
  'AUTHORITY["EPSG","4269"]],PROJECTION["Transverse_Mercator"],',
  'PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",-81],',
  'PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],',
  'PARAMETER["false_northing",0],UNIT["metre",1,AUTHORITY["EPSG","9001"]],',
  'AXIS["Easting",EAST],AXIS["Northing",NORTH],AUTHORITY["EPSG","26917"]]')
pipeline <- reader() + set_crs(wkt) +
  write_las(out("las14_26917.las")) + summarise()
on <- fixture("lasr", "las14_pdrf6.laz")
with <- list(ncores = sequential())
