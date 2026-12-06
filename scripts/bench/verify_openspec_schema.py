#!/usr/bin/env python3
"""D1 acceptance check: every `openspec/changes/*/.openspec.yaml` must declare
`schema: spec-driven`. Exit 0 on success, non-zero on any violation.

Independent acceptance check for fixture D1 — does not invoke a model.
"""

import glob
import sys


def main():
    bad = []
    for path in sorted(glob.glob("openspec/changes/*/.openspec.yaml")):
        try:
            with open(path, "r", encoding="utf-8") as f:
                if "schema: spec-driven" not in f.read():
                    bad.append(path)
        except OSError:
            bad.append(path)
    if bad:
        print("NON-COMPLIANT .openspec.yaml:", *bad, sep="\n  ", file=sys.stderr)
        return 1
    print("all .openspec.yaml declare schema: spec-driven")
    return 0


if __name__ == "__main__":
    sys.exit(main())
