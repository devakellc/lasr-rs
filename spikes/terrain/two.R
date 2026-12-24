# Each terrain stage of lasR on three clouds: two.R RUN THREADS writes the results of one run.
suppressMessages(library(lasR))
a <- commandArgs(TRUE); run <- a[1]; nt <- as.integer(a[2])
D <- "/runs/"
if (!file.exists(paste0(D,"dense.las")))
  invisible(exec(reader_rectangles(502500, 4378500, 502700, 4378700) + write_las(paste0(D,"dense.las")), on="/data/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502378.laz"))
w <- list(ncores = concurrent_points(nt), progress=FALSE)
for (f in c("topo","mixed","dense")) {
  on <- switch(f, topo="/data/lasr/Topography.las", mixed="/data/lasr/MixedConifer.las", dense=paste0(D,"dense.las"))
  o <- function(n,e) paste0(D,f,"_",n,"_",run,"_",nt,".",e)
  go <- function(n, p) { t <- system.time(r <- try(exec(p, on=on, with=w), silent=TRUE)); if (inherits(r,"try-error")) cat(f,n,"ERROR",substr(r,1,200),"\n") else cat(f,n,run,nt,round(t[3],2),"s\n") }
  go("dtm", dtm(1, ofile=o("dtm","tif")))
  go("dtm05", {t<-triangulate(filter=keep_ground()); t+rasterize(0.5,t,ofile=o("dtm05","tif"))})
  go("norm", normalize() + write_las(o("norm","las")))
  go("tinchm", {t<-triangulate(filter=keep_first()); t+rasterize(0.5,t,ofile=o("tinchm","tif"))})
  go("pit", {c<-rasterize(0.5,"max"); c+pit_fill(c, ofile=o("pit","tif"))})
  go("pittin", {t<-triangulate(filter=keep_first()); c<-rasterize(0.5,t); t+c+pit_fill(c, ofile=o("pittin","tif"))})
  go("sf", spikefree(0.5, ofile=o("sf","tif")))
  go("csf", classify_with_csf() + write_las(o("csf","las")))
  go("ptd", classify_with_ptd() + write_las(o("ptd","las")))
  go("sor", classify_with_sor() + write_las(o("sor","las")))
}
