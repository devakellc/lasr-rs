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


def run(path):
    """The status, the result and what was told on standard error."""
    try:
        ran = subprocess.run([LASR, "run", path, "--no-progress"], capture_output=True, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        ran = subprocess.CompletedProcess([], 124, "", "lasr did not end within 120 s")
    names = [s["algoname"] for s in json.load(open(path)).get("pipeline", [])]
    if LOG:
        with open(LOG, "a") as log:
            log.write(json.dumps([os.environ.get("TEST", "").replace('"', "'"), names, ran.returncode, ran.stderr]) + "\n")
    return ran.returncode, json.loads(ran.stdout) if ran.returncode == 0 and ran.stdout else [], ran.stderr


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
