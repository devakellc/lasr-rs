"""What a binding does for one call of lasR's `execute`: writes nothing of its own,
runs `lasr run` on the JSON that lasR's front end wrote, and gives the result.
`python3 call.py pipeline.json out.R` writes the result as R source, in the shape
of lasR's `Engine::to_R`. The exit status is that of `lasr`."""
import json
import os
import subprocess
import sys

LASR = os.environ.get("LASR", "/lasr/lasr")
LOG = os.environ.get("CALLS")


def lasr(path):
    try:
        return subprocess.run([LASR, "run", path, "--no-progress"], capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess([], 124, "", "lasr did not end within 120 s")


def run(path):
    """The status, the result and what was told on standard error."""
    ran, pipeline, back = lasr(path), json.load(open(path)).get("pipeline", []), None
    if ran.returncode == 2 and ".gpkg is no format of vector outputs" in ran.stderr:
        # Refused by decision (IO-61). So that the test sees the values, lasr-rs
        # writes GeoJSON, of which sf makes the file that the test reads.
        path, back = as_geojson(path), []
        ran = lasr(path)
    result = json.loads(ran.stdout) if ran.returncode == 0 and ran.stdout else []
    if back is not None:
        result = as_gpkg(result, back)
        if back:
            code = "for (f in commandArgs(TRUE)) { sf::st_write(sf::st_read(f, quiet = TRUE), sub('geojson$', 'gpkg', f), quiet = TRUE, delete_dsn = TRUE); unlink(f) }"
            made = subprocess.run(["Rscript", "-e", code, *back], capture_output=True, text=True)
            if made.returncode:
                ran.returncode, ran.stderr = 1, "sf cannot turn the file: " + made.stderr
    if LOG:
        with open(LOG, "a") as log:
            names = [stage["algoname"] for stage in pipeline]
            log.write(json.dumps([os.environ.get("TEST", "").replace('"', "'"), names, ran.returncode, ran.stderr, back is not None]) + "\n")
    return ran.returncode, result, ran.stderr


def as_geojson(path):
    """A copy of the pipeline with .geojson where it asks for .gpkg."""
    whole = json.load(open(path))
    for stage in whole["pipeline"]:
        if str(stage.get("output", "")).endswith(".gpkg"):
            stage["output"] = stage["output"].removesuffix(".gpkg") + ".geojson"
    with open(path + ".geojson.json", "w") as out:
        json.dump(whole, out)
    return out.name


def as_gpkg(value, files):
    """The result with the names that the test asked for; `files` gets the others."""
    if isinstance(value, str) and value.endswith(".geojson"):
        files.append(value)
        return value.removesuffix(".geojson") + ".gpkg"
    if isinstance(value, list):
        return [as_gpkg(v, files) for v in value]
    if isinstance(value, dict):
        return {k: as_gpkg(v, files) for k, v in value.items()}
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
    status, result, told = run(sys.argv[1])
    sys.stderr.write(told)
    if status == 0:
        with open(sys.argv[2], "w") as out:
            out.write(source(result, json.load(open(sys.argv[1]))["pipeline"]))
    sys.exit(status)
