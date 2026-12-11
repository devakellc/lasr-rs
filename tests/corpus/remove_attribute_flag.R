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
# Deviations: V17, V47: every flag removed, so lasR writes LAS 1.2 of format
# 1, while lasr-rs keeps format 6 and its flags [pdrf6_no_withheld.las#header,
# pdrf6_no_withheld.las#points, pdrf6_no_withheld.las#attribute:Synthetic,
# pdrf6_no_withheld.las#attribute:Keypoint,
# pdrf6_no_withheld.las#attribute:Overlap,
# pdrf6_no_withheld.las#attribute:ScannerChannel,
# pdrf6_no_withheld.las#attribute:ScanDirectionFlag,
# pdrf6_no_withheld.las#attribute:EdgeOfFlightline,
# pdrf6_no_withheld.las#attribute:ScanAngle]; V29: ReturnNumber and
# NumberOfReturns above 7 [pdrf6_no_withheld.las#attribute:ReturnNumber,
# pdrf6_no_withheld.las#attribute:NumberOfReturns,
# pdrf6_no_withheld.las#points]; V39: Classification of the 87 points whose
# class is 32 or more [pdrf6_no_withheld.las#attribute:Classification,
# pdrf6_no_withheld.las#points]; V15: PointSourceID above 32767
# [pdrf6_no_withheld.las#attribute:PointSourceID,
# pdrf6_no_withheld.las#points]; OQ-16: guid and file_source_id, which lasR
# sets to 0 [pdrf6_no_withheld.las#header:guid,
# pdrf6_no_withheld.las#header:file_source_id]
pipeline <- reader() + remove_attribute("Withheld") +
  write_las(out("pdrf6_no_withheld.las"))
on <- fixture("synthetic", "formats", "las1.4_pdrf6.las")
with <- list(ncores = sequential())
