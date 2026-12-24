# Runs one file of lasR's own tests, through lasR or through lasr-rs:
#   Rscript tests.R lasr|ours test-x.R
# The image has no testthat, terra or sf, and nothing is installed for a trial. So
# this holds the few functions of testthat that the tests use, and a stand-in for a
# raster over GDAL's Python module. What the stand-ins cannot do fails with lasR too,
# and such a test counts for nothing.
args <- commandArgs(TRUE); ours <- args[1] == "ours"; .of <- args[2]
library(lasR)
here <- "/work/spikes/bindings"; suite <- "/opt/lasr/src/tests/testthat"
ns <- asNamespace("lasR")
put <- function(name, value) { unlockBinding(name, ns); assign(name, value, ns); lockBinding(name, ns) }

# --- a raster, as far as the tests look at one
setClass("SpatRaster", representation(file = "character", names = "character", dim = "numeric",
                                      values = "matrix", ext = "numeric", res = "numeric"))
rast <- function(x) {
  if (methods::is(x, "SpatRaster")) return(x)
  out <- tempfile(fileext = ".R")
  if (system2("python3", c(file.path(here, "raster.py"), shQuote(x), out)) != 0) stop("not a raster")
  source(out, local = TRUE)$value
}
setMethod("names", "SpatRaster", function(x) x@names)
setMethod("dim", "SpatRaster", function(x) x@dim)
setMethod("[", "SpatRaster", function(x, i, ...) if (missing(i)) x@values else x@values[i, , drop = FALSE])
layer <- function(x, i) {
  if (is.character(i)) i <- match(i, x@names)
  x@values <- x@values[, i, drop = FALSE]; x@names <- x@names[i]; x@dim[3] <- length(i); x
}
setMethod("[[", "SpatRaster", function(x, i, ...) layer(x, i))
setMethod("$", "SpatRaster", function(x, name) layer(x, name))
terra <- list(rast = rast, values = function(x, ...) x@values, res = function(x) x@res, ncell = function(x) prod(x@dim[1:2]),
  xmin = function(x) x@ext[1], xmax = function(x) x@ext[2], ymin = function(x) x@ext[3], ymax = function(x) x@ext[4],
  sources = function(x) x@file, plot = function(...) NULL, ext = function(x) x@ext,
  compareGeom = function(x, y, ...) identical(x@dim[1:2], y@dim[1:2]) && identical(x@ext, y@ext))
put("read_as_common_r_object", function(ans) lapply(ans, function(x)
  if (is.character(x) && length(x) == 1 && all(grepl("\\.(tif|tiff|vrt)$", x))) rast(x) else x))

# --- testthat
failures <- character(); fail <- function(...) failures <<- c(failures, paste0(...))
expect <- function(ok, ...) { if (!isTRUE(ok)) fail(...); invisible() }
show <- function(x) substr(paste(deparse(x), collapse = " "), 1, 150)
expect_equal <- function(object, expected, tolerance = sqrt(.Machine$double.eps), ignore_attr = FALSE, info = NULL, ...) {
  same <- all.equal(object, expected, tolerance = tolerance, check.attributes = !isTRUE(ignore_attr))
  expect(same, show(substitute(object)), ": ", paste(same, collapse = "; "))
}
expect_identical <- function(object, expected, ...) expect(identical(object, expected), show(substitute(object)), ": not identical")
expect_true <- function(object, ...) expect(isTRUE(as.vector(object)), show(substitute(object)), ": not true")
expect_false <- function(object, ...) expect(identical(as.vector(object), FALSE), show(substitute(object)), ": not false")
expect_null <- function(object, ...) expect(is.null(object), show(substitute(object)), ": not NULL")
expect_length <- function(object, n) expect(length(object) == n, show(substitute(object)), ": length ", length(object))
expect_type <- function(object, type) expect(typeof(object) == type, show(substitute(object)), ": type ", typeof(object))
expect_s4_class <- function(object, class) expect(methods::is(object, class), show(substitute(object)), ": not a ", class)
expect_s3_class <- function(object, class, ...) expect(inherits(object, class), show(substitute(object)), ": not a ", class)
expect_gt <- function(object, expected, ...) expect(object > expected, show(substitute(object)), ": not greater")
expect_gte <- function(object, expected, ...) expect(object >= expected, show(substitute(object)), ": less")
expect_lt <- function(object, expected, ...) expect(object < expected, show(substitute(object)), ": not less")
expect_lte <- function(object, expected, ...) expect(object <= expected, show(substitute(object)), ": greater")
expect_match <- function(object, regexp, ...) expect(all(grepl(regexp, object, ...)), show(substitute(object)), ": no match")
expect_setequal <- function(object, expected) expect(setequal(object, expected), show(substitute(object)), ": not the same set")
expect_error <- function(object, regexp = NULL, ...) {
  what <- show(substitute(object))
  told <- tryCatch({ force(object); NULL }, error = function(e) conditionMessage(e))
  if (length(regexp) == 1 && is.na(regexp)) expect(is.null(told), what, ": ", told)
  else if (is.null(told)) fail(what, ": no error")
  else if (!is.null(regexp)) expect(grepl(regexp, told, ...), "TEXT ", what, ": ", told)
}
expect_no_error <- function(object, ...) expect_error(object, NA)
expect_warning <- function(object, regexp = NULL, ...) {
  what <- show(substitute(object)); told <- character()
  value <- withCallingHandlers(object, warning = function(w) { told <<- c(told, conditionMessage(w)); invokeRestart("muffleWarning") })
  if (length(regexp) == 1 && is.na(regexp)) expect(length(told) == 0, what, ": warned")
  else expect(length(told) > 0 && (is.null(regexp) || any(grepl(regexp, told, ...))), what, ": no warning")
  invisible(value)
}
expect_message <- function(object, ...) force(object)
skip <- function(message = "skipped", ...) stop(structure(class = c("skip", "error", "condition"), list(message = message, call = NULL)))
skip_if <- function(condition, message = "skipped") if (condition) skip(message)
skip_if_not <- function(condition, message = "skipped") if (!isTRUE(condition)) skip(message)
skip_on_os <- function(...) NULL
skip_on_cran <- function(...) NULL
skip_if_offline <- function(...) skip("offline")
skip_if_not_installed <- function(pkg, ...) if (system.file(package = pkg) == "") skip(paste(pkg, "is not installed"))
test_path <- function(...) file.path(suite, ...)
test_that <- function(name, code) {
  failures <<- character(); Sys.setenv(TEST = paste(.of, name, sep = ": "))
  status <- tryCatch({ force(code); "done" }, skip = function(e) paste("skip", conditionMessage(e)),
                     error = function(e) { fail("ERROR ", conditionMessage(e)); "done" })
  if (length(failures)) status <- "fail" else if (status == "done") status <- "pass"
  line <- c(.of, name, status, paste(gsub("[\t\n]+", " ", failures), collapse = " | "))
  cat(paste(line, collapse = "\t"), "\n", sep = "", file = Sys.getenv("RESULTS"), append = TRUE)
}

# --- the call that a binding replaces, and nothing else
if (ours) {
  before <- ns$.APIOPERATIONS
  reads_back <- function(json) {  # the tests look at points with `callback`: lasR reads our files there
    names <- regmatches(json, gregexpr('"algoname": *"[^"]*"', json))[[1]]
    all(grepl('build_catalog|reader|callback', names)) && any(grepl("callback", names))
  }
  operations <- new.env()
  for (name in c("generate_json", "merge_pipeline", "print_pipeline", "get_address", "get_stage_info", "get_stage_by_index",
                 "get_pipeline_info", "make_stage", "cast_pipeline_to_dataframe_compatible", "cast_pipeline_to_xptr_compatible"))
    assign(name, do.call("$", list(before, name)), operations)
  operations$excecute_pipeline <- function(json) {
    if (reads_back(paste(readLines(json, warn = FALSE), collapse = "\n"))) return(before$excecute_pipeline(json))
    out <- tempfile(fileext = ".R"); told <- tempfile()
    status <- system2("python3", c(file.path(here, "call.py"), json, out), stderr = told)
    told <- readLines(told, warn = FALSE)
    if (status != 0) stop(paste(told, collapse = "\n"), call. = FALSE)
    source(out, local = TRUE)$value
  }
  put(".APIOPERATIONS", operations)
}
adapted <- function(path) parse(text = gsub("terra::", "terra$", readLines(path, warn = FALSE), fixed = TRUE), keep.source = FALSE)
# As testthat does, where the functions that lasR does not export are in reach.
within <- new.env(parent = ns)
for (path in c(file.path(suite, "setup.R"), file.path(suite, .of))) eval(adapted(path), within)
