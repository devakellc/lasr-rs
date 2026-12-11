# write_las of the 25 synthetic files of every LAS version and point format,
# each file alone, one LAZ file each.
#
# Covers: LAZ of every format (IO-31), formats 4, 5, 9, 10 written without
# wave packets (DM-4)
# Golden: yes
# Deviations: V29: ReturnNumber and NumberOfReturns above 7 of the files of
# formats 6 to 10; V15: PointSourceID above 32767 in every file; OQ-16: guid
# and file_source_id of the written header, which lasR sets to 0
pipeline <- reader() + write_las(out("*.laz"))
on <- fixture("synthetic", "formats",
  c(paste0("las1.0_pdrf", 0:1, ".las"), paste0("las1.1_pdrf", 0:1, ".las"),
         paste0("las1.2_pdrf", 0:3, ".las"), paste0("las1.3_pdrf", 0:5, ".las"),
         paste0("las1.4_pdrf", 0:10, ".las")))
with <- list(ncores = sequential(), independent_files = TRUE)
