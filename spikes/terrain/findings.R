# Runs what V297, V298, V300 and OQ-254, OQ-256 and OQ-257 say of lasR, and that filter_grid deletes what its filter leaves out.
suppressMessages(library(lasR))
D <- "/runs/f2_"; T <- "/data/lasr/Topography.las"
w <- list(ncores=sequential(), progress=FALSE)
x <- function(p, on, ...) { r <- try(exec(p, on=on, with=c(w, list(...))), silent=TRUE); if (inherits(r,"try-error")) cat("  ERROR", substr(gsub("\n"," ",r),1,250), "\n"); invisible(r) }
for (n in c("al","half","rect")) { r <- load_raster(paste0(D,n,".tif")); x(add_extrabytes("double","V","v") + r + transform_with(r, "=", store_in_attribute="V", bilinear=FALSE) + write_las(paste0(D,n,".las")), T) }
x(classify_with_ptd(filter=keep_first()) + write_las(paste0(D,"ptd.las")), T)
x(write_las(paste0(D,"topo.las")), T)
m <- load_matrix(diag(4)); x(m + transform_with(m) + write_las(paste0(D,"matrix.las")), T)
x(filter_with_grid(5, "min", filter=keep_ground()) + write_las(paste0(D,"grid.las")), T)
for (n in c("sor","csf","ptd")) for (b in c(0,100)) {
  s <- switch(n, sor=classify_with_sor(), csf=classify_with_csf(), ptd=classify_with_ptd())
  x(s + write_las(paste0(D,n,"_chunks",b,".las")), T, chunk=b)
}
