# transform_with() a matrix that moves the points, on Example.las.
#
# Covers: load_matrix, transform_with a matrix (ST-14)
# Golden: yes
# Deviations: V297: coordinates that lasR cuts off are rounded, at most one
# step apart [translated.las#attribute:X, translated.las#attribute:Y,
# translated.las#attribute:Z, translated.las#points,
# translated.las#header:bounds]
m <- diag(4)
m[1:3, 4] <- c(100.125, -50.5, 3.25)
matrix <- load_matrix(m)
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("translated.las"))
on <- fixture("lasr", "Example.las")
with <- list(ncores = sequential())
