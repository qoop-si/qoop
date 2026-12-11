#!/usr/bin/env python3
"""A size budget on the text qoop ships into every person's agent.

Everything under `skills/` and `hooks/` is installed into the person's own agent directories
(`qoop skills install`, `qoop hooks install`, or copied by hand for amp and goose). Its size
is context every agent pays for, so it may grow only on purpose.

`scripts/agent-text-budget.json` maps each shipped file to its byte budget. This fails when a
file grows past its budget, when a shipped file has no entry, or when an entry names a file
that is gone. A file under its budget passes and prints a hint to lower the budget.

Usage: check-agent-text-budget.py [ROOT]   (ROOT defaults to the current directory)
"""

import json
import pathlib
import sys

ROOTS = ("skills", "hooks")
# A dev test that sits beside a hook and is never installed.
NOT_SHIPPED = (".test.js", ".DS_Store")
BUDGET = "scripts/agent-text-budget.json"

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
budget = json.loads((root / BUDGET).read_text())
sizes = {
    p.relative_to(root).as_posix(): p.stat().st_size
    for r in ROOTS
    for p in sorted((root / r).rglob("*"))
    if p.is_file() and not p.name.endswith(NOT_SHIPPED)
}

fail = []
hints = []
for path, size in sizes.items():
    if path not in budget:
        fail.append(
            f"{path}: new shipped file with no budget ({size} bytes). "
            f'Add "{path}": {size} to {BUDGET} in the same PR.'
        )
    elif size > budget[path]:
        fail.append(
            f"{path}: grew from {budget[path]} to {size} bytes (+{size - budget[path]}). "
            f'Shrink it, or raise the budget on purpose: set "{path}": {size} in {BUDGET} '
            "in the same PR."
        )
    elif size < budget[path]:
        hints.append(
            f"{path}: {size} bytes, budget {budget[path]}. "
            f"Lower the budget to {size} in {BUDGET}."
        )
for path in budget:
    if path not in sizes:
        fail.append(f"{path}: in {BUDGET} but no longer shipped. Remove the entry.")

for h in hints:
    print("HINT " + h)
if fail:
    for x in fail:
        print("FAIL " + x)
    sys.exit(1)
print(f"OK  {len(sizes)} shipped files, {sum(sizes.values())} bytes, all within budget")
