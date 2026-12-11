# remove_attribute of the Withheld flag on a synthetic file of format 6 whose
# flags are all varied.
#
# Covers: removing one flag (ST-6, V17)
# Golden: yes
# Shows: every flag is removed with Withheld, so the file is written as LAS
# 1.2 of format 1 (V17, IO-25); return numbers above 7 were mapped to 6 or 7
# on read (V29); the 87 classes of 32 or more take the class of the point
# before (V39); scan angles become whole degrees, as format 1 stores them;
# PointSourceID above 32767 is clamped (V15)
# Deviations: V17: every flag removed, so the file is written as LAS 1.2 of
# format 1, while lasr-rs keeps format 6; V29: ReturnNumber and
# NumberOfReturns; V39: Classification of the 87 points whose class is 32 or
# more; V15: PointSourceID; OQ-16: guid and file_source_id of the written
# header, which lasR sets to 0
pipeline <- reader() + remove_attribute("Withheld") +
  write_las(out("pdrf6_no_withheld.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf6.las")
with <- list(ncores = sequential())
