"""What a binding does for one call of lasR's `execute`: writes nothing of its own,
runs lasrust on the JSON that lasR's front end wrote, and gives the result.
`python3 call.py pipeline.json out.R` writes the result as R source, in the shape
of lasR's `Engine::to_R`. The exit status is that of `lasrust`.

$LASRUST is the program, or the shared library of the C interface (P6c-2). R calls that
one itself, by shim.c, and gives this program what came of it:
`call.py pipeline.json out.R ran` with a directory of the files `status`, `result`, `error`
and `told`. With exit status 100 it asks for one more run, of the pipeline that the file
`again` names."""
import contextlib
import json
import os
import shutil
import subprocess
import sys
import tempfile

LASRUST = os.environ.get("LASRUST", "/lasrust/lasrust")
LOG = os.environ.get("CALLS")


def lasrust(path):
    if LASRUST.endswith(".so"):
        return through_c(path)
    try:
        return subprocess.run([LASRUST, "run", path, "--no-progress"], capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess([], 124, "", "lasrust did not end within 120 s")


def through_c(path):
    """The same by the C interface: what the program would print, and its exit status."""
    import shim
    lines = []
    ran = shim.run_pipeline(path, show=lambda event: event["kind"] == "progress" or lines.append(shim.told(event)))
    return printed(ran.kind, ran.result, ran.error, lines)


def printed(kind, result, error, lines):
    # The error that ended a run is an event too, but none of what never began.
    if error and f"error: {error}" not in lines:
        lines = [*lines, f"error: {error}"]
    status = {0: 0, 1: 1, 2: 2, 3: 1, 4: 130}[kind]
    return subprocess.CompletedProcess([], status, result or "", "".join(line + "\n" for line in lines))


def run(path):
    """The status, the result and what was told on standard error."""
    ran = lasrust(path)
    if not wants_gpkg(ran):
        return finish(path, ran)
    with tempfile.TemporaryDirectory() as beside:
        return finish(path, lasrust(as_geojson(path, beside)[0]), beside)


def wants_gpkg(ran):
    """Refused by decision (IO-61). So that the test sees the values, lasrust writes
    GeoJSON, of which sf makes the file that the test reads."""
    return ran.returncode == 2 and ".gpkg is no format of vector outputs" in ran.stderr


def finish(path, ran, beside=None):
    result = read(ran)
    if beside:
        made = {}
        result = as_gpkg(result, as_geojson(path, beside)[1], made)
        code = "f <- commandArgs(TRUE); for (i in seq(1, length(f), 2)) sf::st_write(sf::st_read(f[i], quiet = TRUE), f[i + 1], quiet = TRUE, delete_dsn = TRUE)"
        if made:
            for file in made.values():
                os.makedirs(os.path.dirname(file) or ".", exist_ok=True)
            sf = subprocess.run(["Rscript", "-e", code, *(n for pair in made.items() for n in pair)], capture_output=True, text=True)
            if sf.returncode:
                ran.returncode, ran.stderr = 1, "sf cannot turn the file: " + sf.stderr
    if LOG:
        with open(LOG, "a") as log:
            names = [stage["algoname"] for stage in json.load(open(path)).get("pipeline", [])]
            log.write(json.dumps([os.environ.get("TEST", "").replace('"', "'"), names, ran.returncode, ran.stderr, bool(beside)]) + "\n")
    return ran.returncode, result, ran.stderr


def of_r(path, directory):
    """What shim.c gave to R."""
    def file(name):
        with contextlib.suppress(FileNotFoundError), open(os.path.join(directory, name), encoding="utf-8") as text:
            return text.read()
        return ""
    ran = printed(int(file("status")), file("result"), file("error"), file("told").splitlines())
    if again := file("again"):
        beside = os.path.dirname(again)
        try:
            return finish(path, ran, beside)
        finally:
            shutil.rmtree(beside)
    if wants_gpkg(ran):
        with open(os.path.join(directory, "again"), "w") as out:
            out.write(as_geojson(path, tempfile.mkdtemp())[0])
        sys.exit(100)
    return finish(path, ran)


def read(ran):
    return json.loads(ran.stdout) if ran.returncode == 0 and ran.stdout else []


def as_geojson(path, beside):
    """A copy of the pipeline in the directory `beside`, where it writes GeoJSON for each
    .gpkg, and which directory of it stands for which of the test. Nothing of the test's
    own is touched, a .geojson of the same name neither."""
    whole, places = json.load(open(path)), {}
    for stage in whole["pipeline"]:
        if str(stage.get("output", "")).endswith(".gpkg"):
            directory, name = os.path.split(stage["output"])
            place = places.setdefault(directory, os.path.join(beside, str(len(places))))
            stage["output"] = os.path.join(place, name.removesuffix(".gpkg") + ".geojson")
    with open(os.path.join(beside, "pipeline.json"), "w") as out:
        json.dump(whole, out)
    return out.name, {place: directory for directory, place in places.items()}


def as_gpkg(value, places, made):
    """The result with the names that the test asked for; `made` gets the file of each."""
    if isinstance(value, str) and os.path.dirname(value) in places:
        name = os.path.basename(value).removesuffix(".geojson") + ".gpkg"
        made[value] = os.path.join(places[os.path.dirname(value)], name)
        return made[value]
    if isinstance(value, list):
        return [as_gpkg(v, places, made) for v in value]
    if isinstance(value, dict):
        return {k: as_gpkg(v, places, made) for k, v in value.items()}
    return value


def r(value):
    if value is None:
        return "NA_real_"
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "c(" + ", ".join(map(r, value)) + ")"
    return repr(value)


def named(pairs):
    pairs = list(pairs)
    return f"stats::setNames(c({', '.join(r(float(v)) for _, v in pairs)}), c({', '.join(r(k) for k, _ in pairs)}))"


def histogram(bins, width):
    """Every bin between the first and the last, named by its lower edge, as in `to_R`."""
    counts = {b["bin"]: b["count"] for b in bins} or {0: 0}
    return named((f"{k * width:.6f}", counts.get(k, 0)) for k in range(min(counts), max(counts) + 1))


def summary(s, stage):
    fields = {k: r(float(s[k])) for k in ("npoints", "nsingle", "nwithheld", "nsynthetic")}
    fields["npoints_per_return"] = named((str(k), v) for k, v in s["npoints_per_return"])
    fields["npoints_per_class"] = named((str(k), v) for k, v in s["npoints_per_class"])
    fields["z_histogram"] = histogram(s["z_histogram"], stage.get("zwbin", 2))
    fields["i_histogram"] = histogram(s["i_histogram"], stage.get("iwbin", 50))
    fields["crs"], fields["epsg"] = r(s["crs"]["wkt"]), f"{s['crs']['epsg']}L"
    fields.update((k, r(float(s[k]))) for k in ("area", "density", "pulse_density"))
    if "metrics" in s:
        columns = ", ".join(f"{r(k)} = as.numeric({r(v)})" for k, v in s["metrics"].items())
        fields["metrics"] = f"data.frame({columns}, check.names = FALSE)"
    return "list(" + ", ".join(f"{k} = {v}" for k, v in fields.items()) + ")"


def source(result, stages):
    """R gives a list named by stage; the JSON has no name for a matrix."""
    summaries = iter([s for s in stages if s["algoname"] == "summarise"])
    parts = []
    for element in result:
        if isinstance(element, list):
            rows = [v for row in element for v in row]
            parts.append(f"load_matrix = matrix({r(rows)}, 4, 4, byrow = TRUE)")
            continue
        ((name, value),) = element.items()
        parts.append(f"{name} = " + (summary(value, next(summaries)) if name == "summary" else r(value)))
    return "list(" + ",\n".join(parts) + ")\n"


if __name__ == "__main__":
    status, result, told = of_r(sys.argv[1], sys.argv[3]) if len(sys.argv) > 3 else run(sys.argv[1])
    sys.stderr.write(told)
    if status == 0:
        with open(sys.argv[2], "w") as out:
            out.write(source(result, json.load(open(sys.argv[1]))["pipeline"]))
    sys.exit(status)
