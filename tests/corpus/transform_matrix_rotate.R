# transform_with() a matrix that turns by 30 degrees around Z and moves.
#
# Covers: load_matrix, transform_with a matrix, turned offsets (ST-14)
# Golden: yes
# Deviations: V297: coordinates that lasR cuts off are rounded, at most one
# step apart [rotated.las#attribute:X, rotated.las#attribute:Y,
# rotated.las#attribute:Z, rotated.las#points, rotated.las#header:bounds]
a <- pi / 6
m <- diag(4)
m[1:2, 1:2] <- c(cos(a), sin(a), -sin(a), cos(a))
m[1:3, 4] <- c(500000, 4000000, -100)
matrix <- load_matrix(m)
pipeline <- reader() + matrix + transform_with(matrix) +
  write_las(out("rotated.las"))
on <- fixture("synthetic", "pdrf6", "dataset.las")
with <- list(ncores = sequential())
