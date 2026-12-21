#!/usr/bin/env python3
"""Run one lasR JSON pipeline and write the result JSON lasR returns.

The driver of the reference image (plan 2.4). It calls ``pylasr.execute``,
lasR's Python module built at the reference commit, which returns
``Engine::to_json`` (spec VF-2); R's ``exec()`` returns R objects instead.
The result is written as lasR returned it: an array with one element per
stage that returns something, in pipeline order (spec EN-9).

Exit status: 0 on success, 1 when lasR reports an error, whose message goes
to standard error and, with ``--error``, to a file.
"""

import argparse
import json
import sys


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("pipeline", help="JSON file written by lasR")
    parser.add_argument(
        "-o", "--output", help="where to write the result JSON (default: stdout)"
    )
    parser.add_argument("--error", help="where to write lasR's error message")
    args = parser.parse_args()

    import pylasr  # the module of the image, on PYTHONPATH

    try:
        result = pylasr.execute(args.pipeline)
    except Exception as e:  # pylasr raises ValueError("Execution failed: ...")
        message = str(e)
        print(message, file=sys.stderr)
        if args.error:
            with open(args.error, "w", encoding="utf-8") as f:
                f.write(message + "\n")
        return 1

    text = json.dumps(result["data"], indent=2, ensure_ascii=False) + "\n"
    if args.output:
        with open(args.output, "w", encoding="utf-8") as f:
            f.write(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
