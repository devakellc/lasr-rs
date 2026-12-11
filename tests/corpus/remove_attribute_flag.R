# remove_attribute of the Withheld flag on a synthetic file of format 6 whose
# flags are all varied.
#
# Covers: removing one flag (ST-6, V17)
# Golden: yes
# Shows: every flag goes and the file is written as LAS 1.2, format 1: return
# numbers above 7, classes above 31 and scan angles are truncated (V17, IO-25)
pipeline <- reader() + remove_attribute("Withheld") +
  write_las(out("pdrf6_no_withheld.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf6.las")
with <- list(ncores = sequential())
