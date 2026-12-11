#!/usr/bin/env python3
"""Removes local details from committed logs and documents, in place:

- ISO 8601 times with a UTC offset become the same instant in UTC
  (2026-12-11T17:42:40+04:00 becomes 2026-12-11T13:42:40+00:00);
- lines of `uptime` keep only their load average (the local time, the time
  up and the number of users go);
- the data directory becomes $LASR_RS_DATA and any other home directory
  $HOME.

    python3 spikes/scrub_logs.py FILE...

The scripts that write the logs now write UTC times, the load from
/proc/loadavg and $LASR_RS_DATA themselves; this cleans what they wrote
before. Applying it twice changes nothing. Standard library only.
"""

import datetime
import re
import sys

STAMP = re.compile(r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})([+-]\d{2}:\d{2})")
UPTIME = re.compile(r"^(\s*)\d{1,2}:\d{2}:\d{2} up .*?(load average: .*)$", re.M)
DATA = re.compile(r"/home/[^/\s]+/projects/lasr-rs-data")
HOME = re.compile(r"/home/[^/\s]+")


def utc(m):
    t = datetime.datetime.fromisoformat(m.group(1) + m.group(2))
    return t.astimezone(datetime.timezone.utc).isoformat()


def scrub(text):
    counts = {}
    for name, pattern, repl in (
        ("times", STAMP, utc),
        ("uptime", UPTIME, r"\1\2"),
        ("data paths", DATA, "$LASR_RS_DATA"),
        ("home paths", HOME, "$HOME"),
    ):
        text, n = pattern.subn(repl, text)
        counts[name] = n
    return text, counts


def main():
    for path in sys.argv[1:]:
        with open(path, encoding="utf-8") as f:
            text = f.read()
        new, counts = scrub(text)
        if new != text:
            with open(path, "w", encoding="utf-8") as f:
                f.write(new)
        print(path, ", ".join(f"{k} {v}" for k, v in counts.items()))


if __name__ == "__main__":
    main()
