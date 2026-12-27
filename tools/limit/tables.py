#!/usr/bin/env python3
"""Make the tables of the comparison of P1-5c (OQ-38) from its runs.

    python3 tools/limit/tables.py named FILE... [--rules 'H-4w*,E,64']
    python3 tools/limit/tables.py drawn FILE... [--rules 'H-4w*,E,64']

FILE holds what the ignored tests of crates/lasrust-io/src/scheduler/compare.rs
print, lines of fields between tabs:

    CASES='600 tiles' RULES='E;H-4w*' RUNS=3 cargo test --release -p lasrust-io \\
        --lib scheduler::compare::measured -- --ignored --nocapture > FILE

`simulated` and `measured` take the workloads by name, for the table `named`:
the median time in seconds, the lowest and the highest when they differ, the
reads that failed, the attempts cut or lost and those answered 503 (the most
of any run), and the number of runs. The 20 phases, and the seeds of each
random link, are given by their worst run, reads that failed first.

`searched` draws them (`FROM=1000000 SEEDS=6000`), for the table `drawn`: the
workloads in which a rule failed more reads than the best rule of the file
did, those it did not end within the time given, quantiles of its time over
that of the fastest rule that failed no more reads than the best, over the
workloads of neither kind; and the same two counts for each letter of the
names, which `drawn` in compare.rs explains. The best rule is the best of the
rules in the file, so files with other rules give other counts.

Needs Python 3 only.
"""

import argparse
import collections
import re
import statistics

Run = collections.namedtuple("Run", "ended done failed seconds refused cut mean peak")


def read(paths, rules):
    """The runs of each workload and rule, in the order of the files."""
    runs = collections.OrderedDict()
    for path in paths:
        with open(path, encoding="utf-8") as lines:
            for line in lines:
                field = line.rstrip("\n").split("\t")
                if field[0] not in ("SIM", "REAL", "DRAWN"):
                    continue
                name, rule, ended, done, failed, seconds, refused, cut, mean, peak = field[1:11]
                if rules and rule not in rules:
                    continue
                run = Run(
                    ended == "ended",
                    int(done),
                    int(failed),
                    float(seconds),
                    int(refused),
                    int(cut),
                    float(mean),
                    int(peak),
                )
                runs.setdefault(name, {}).setdefault(rule, []).append(run)
    return runs


def rules_of(runs, rules):
    seen = list(dict.fromkeys(rule for by_rule in runs.values() for rule in by_rule))
    return [rule for rule in rules if rule in seen] if rules else seen


def row(cells):
    # A `*` in the name of a rule is no emphasis.
    return "| " + " | ".join(cell.replace("*", "\\*") for cell in cells) + " |"


def seconds(value):
    return f"{value:.1f}" if value < 100 else f"{value:,.0f}"


def cell(runs):
    if not runs:
        return "–"
    times = sorted(run.seconds for run in runs)
    text = seconds(statistics.median_low(times))
    if not all(run.ended for run in runs):
        text = "> " + text
    if seconds(times[0]) != seconds(times[-1]):
        text += f" ({seconds(times[0])} to {seconds(times[-1])})"
    for field, what in (("failed", "failed"), ("cut", "cut"), ("refused", "× 503")):
        most = max(getattr(run, field) for run in runs)
        if most:
            text += f", {most:,} {what}"
    return text + (f" [{len(runs)}]" if len(runs) > 1 else "")


def named(runs, rules):
    """Workloads by name, seeds and phases folded into their worst run."""
    folded = collections.OrderedDict()
    for name, by_rule in runs.items():
        short = re.sub(r" at phase [\d.]+ s", " at the worst phase", name)
        short = re.sub(r" at random \(\d\)", " at random, worst seed", short)
        for rule, some in by_rule.items():
            if short == name:
                folded.setdefault(short, {}).setdefault(rule, []).extend(some)
            else:
                worst = folded.setdefault(short, {}).setdefault(rule, [])
                worst.extend(some)
                worst.sort(key=lambda run: (run.ended, -run.failed, -run.seconds))
                del worst[1:]
    print(row(["Workload", *rules]))
    print("|" + "---|" * (len(rules) + 1))
    for name, by_rule in folded.items():
        print(row([re.sub(r"^\[\d\] ", "", name), *(cell(by_rule.get(rule)) for rule in rules)]))


def drawn(runs, rules):
    lost, stopped = collections.Counter(), collections.Counter()
    letters = collections.defaultdict(lambda: [0, collections.Counter(), collections.Counter()])
    ratios = collections.defaultdict(list)
    for name, by_rule in runs.items():
        only = {rule: some[0] for rule, some in by_rule.items()}
        ended = [run for run in only.values() if run.ended]
        fewest = min((run.failed for run in ended), default=0)
        fastest = min((run.seconds for run in ended if run.failed == fewest), default=1.0)
        marks = re.search(r"\[(.*)\]", name)
        marks = (marks.group(1) if marks else "") or "none"
        groups = [letters[mark] for mark in (["none"] if marks == "none" else marks)]
        for group in groups:
            group[0] += 1
        for rule, run in only.items():
            if not run.ended:
                stopped[rule] += 1
                for group in groups:
                    group[2][rule] += 1
            elif run.failed > fewest:
                lost[rule] += 1
                for group in groups:
                    group[1][rule] += 1
            else:
                ratios[rule].append(run.seconds / max(fastest, 1.0))
    print(f"{len(runs):,} workloads.\n")
    head = ["Rule", "Lost more", "Not ended", "Median", "90 %", "99 %", "Worst"]
    print(row([*head, "Failed reads", "Cut", "503", "In flight"]))
    print("|" + "---|" * (len(head) + 4))
    for rule in rules:
        every = [by_rule[rule][0] for by_rule in runs.values() if rule in by_rule]
        some = sorted(ratios[rule])
        quantiles = [some[int(part * len(some))] for part in (0.5, 0.9, 0.99)]
        print(
            row(
                [
                    rule,
                    f"{lost[rule]:,}",
                    f"{stopped[rule]:,}",
                    f"{quantiles[0]:.2f}",
                    *(f"{value:.1f}" for value in [*quantiles[1:], some[-1]]),
                    *(f"{sum(getattr(run, key) for run in every):,}" for key in ("failed", "cut", "refused")),
                    f"{statistics.fmean(run.mean for run in every):.1f}",
                ]
            )
        )
    print("\nLost more + not ended, by letter:\n")
    print(row(["Letter", "Workloads", *rules]))
    print("|" + "---|" * (len(rules) + 2))
    for mark in sorted(letters):
        count, more, longer = letters[mark]
        print(row([mark, f"{count:,}", *(f"{more[rule]} + {longer[rule]}" for rule in rules)]))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("table", choices=("named", "drawn"))
    parser.add_argument("files", nargs="+")
    parser.add_argument("--rules", help="the rules, in this order, between commas")
    options = parser.parse_args()
    asked = options.rules.split(",") if options.rules else []
    runs = read(options.files, asked)
    {"named": named, "drawn": drawn}[options.table](runs, rules_of(runs, asked))


if __name__ == "__main__":
    main()
