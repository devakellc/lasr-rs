# A DTM and normalised heights whole, and in chunks of 100 m with several buffers.
suppressMessages(library(lasR)); D <- "/runs/f5_"; T <- "/data/lasr/Topography.las"
w <- function(...) list(ncores=sequential(), progress=FALSE, ...)
invisible(exec(dtm(1, ofile=paste0(D,"w.tif")), on=T, with=w()))
for (b in c(20,40,80,160)) invisible(exec(dtm(1, ofile=paste0(D,b,".tif")), on=T, with=w(chunk=100, buffer=b)))
invisible(exec(normalize()+write_las(paste0(D,"w.las")), on=T, with=w()))
for (b in c(20,80)) invisible(exec(normalize()+write_las(paste0(D,b,".las")), on=T, with=w(chunk=100, buffer=b)))
