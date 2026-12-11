#!/usr/bin/env python3
"""Performance gate: is the head of a pull request slower than its base?

The CI job (`.github/workflows/perf.yml`) builds `qoop` and `qoop-bench` for the base and for the head
into two directories and runs this. Each side runs the gated scenarios alternately, A B B A per round, so
machine drift lands on both sides. A metric fails when the head's median is worse than the base's median by
more than its threshold. On a breach the runs are repeated once and the decision uses all of them, so a
single noisy stretch of the runner does not fail a pull request.

    perf-gate.py run --base DIR --head DIR --rounds N --out DIR [--accept-reason TEXT]
    perf-gate.py aa --base DIR --head DIR --rounds N --experiments K --out DIR
    perf-gate.py floors FILE...
    perf-gate.py selftest

`aa` is the calibration: base and head are the same commit built twice, so every difference it prints is
noise. `GATES` below holds the thresholds, chosen from those numbers (see docs/benchmarks.md). A metric
missing on the head, or on the base, fails: a lost measurement must not pass as a pass.

Needs only the standard library.
"""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

ONLY = "quiet,noisy,memory"
QUIET = "input latency, local, quiet"
NOISY = "input latency, streaming ~1 MiB/s to itself"
MEM_80 = "one terminal's growth in a fresh daemon, 80x24 scrolled"
MEM_200 = "one terminal's growth in a fresh daemon, 200x50 scrolled"
RUN_TIMEOUT_SECONDS = 600


@dataclass(frozen=True)
class Gate:
    scenario: str
    stat: str
    # Worse than base by more than `rel` of base plus `abs_` (in the scenario's unit) fails.
    rel: float
    abs_: float

    @property
    def key(self) -> str:
        return f"{self.scenario} [{self.stat}]"


# Chosen from A/A runs on the CI runner. See docs/benchmarks.md for the numbers.
GATES = [
    Gate(NOISY, "p50", 0.5, 0.2),
    Gate(NOISY, "p90", 0.5, 0.3),
    Gate(MEM_80, "p50", 0.1, 128.0),
    Gate(MEM_200, "p50", 0.1, 128.0),
]

# Everything `aa` reports, so a metric can be added to GATES from measured noise.
CANDIDATES = [
    Gate(QUIET, "p50", 0.0, 0.0),
    Gate(QUIET, "p90", 0.0, 0.0),
    Gate(NOISY, "p50", 0.0, 0.0),
    Gate(NOISY, "p90", 0.0, 0.0),
    Gate(NOISY, "p95", 0.0, 0.0),
    Gate(NOISY, "lost", 0.0, 0.0),
    Gate(MEM_80, "p50", 0.0, 0.0),
    Gate(MEM_200, "p50", 0.0, 0.0),
]

Run = dict[str, dict]


def parse_rows(text: str) -> Run:
    """The JSONL rows of one bench run, by scenario name. Table lines and notes are skipped; a row
    that says it failed, or has no p50, is not a measurement and is dropped."""
    rows: Run = {}
    for line in text.splitlines():
        if not line.startswith("{"):
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(row, dict) or "name" not in row:
            continue
        if row.get("error") is not None or row.get("p50") is None:
            continue
        rows[row["name"]] = row
    return rows


def side_value(runs: list[Run], gate: Gate) -> float | None:
    """Median over a side's runs of one metric, None when no run measured it."""
    values = [r[gate.scenario][gate.stat] for r in runs if gate.scenario in r and gate.stat in r[gate.scenario]]
    return statistics.median(values) if values else None


@dataclass(frozen=True)
class Verdict:
    gate: Gate
    base: float | None
    head: float | None
    limit: float | None
    status: str  # ok, regressed, no-head, no-base

    @property
    def failed(self) -> bool:
        return self.status != "ok"


def compare(base_runs: list[Run], head_runs: list[Run], gates: list[Gate]) -> list[Verdict]:
    out = []
    for gate in gates:
        base = side_value(base_runs, gate)
        head = side_value(head_runs, gate)
        limit = None if base is None else base * (1 + gate.rel) + gate.abs_
        if head is None:
            status = "no-head"
        elif base is None:
            status = "no-base"
        else:
            status = "regressed" if head > limit else "ok"
        out.append(Verdict(gate, base, head, limit, status))
    return out


def fmt(value: float | None) -> str:
    return "none" if value is None else f"{value:.3f}"


def table(verdicts: list[Verdict]) -> str:
    lines = [f"{'metric':<70} {'base':>10} {'head':>10} {'limit':>10}  verdict"]
    for v in verdicts:
        lines.append(f"{v.gate.key:<70} {fmt(v.base):>10} {fmt(v.head):>10} {fmt(v.limit):>10}  {v.status}")
    return "\n".join(lines)


def run_once(side: Path, out: Path, name: str) -> Run:
    env = {**os.environ, "QOOP_BIN": str(side / "qoop")}
    proc = subprocess.run(
        [str(side / "qoop-bench"), "--only", ONLY],
        env=env,
        capture_output=True,
        text=True,
        timeout=RUN_TIMEOUT_SECONDS,
        check=False,
    )
    (out / f"{name}.out").write_text(proc.stdout)
    (out / f"{name}.err").write_text(proc.stderr)
    return parse_rows(proc.stdout)


def measure(base: Path, head: Path, rounds: int, out: Path, stage: str) -> tuple[list[Run], list[Run]]:
    """`rounds` times A B B A, so a drifting machine lands on both sides alike."""
    out.mkdir(parents=True, exist_ok=True)
    base_runs: list[Run] = []
    head_runs: list[Run] = []
    for r in range(rounds):
        for i, (label, side) in enumerate([("base", base), ("head", head), ("head", head), ("base", base)]):
            run = run_once(side, out, f"{stage}-r{r}-{i}-{label}")
            (base_runs if label == "base" else head_runs).append(run)
    return base_runs, head_runs


def write_summary(text: str) -> None:
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write(f"```\n{text}\n```\n")


def cmd_run(args: argparse.Namespace) -> int:
    out = Path(args.out)
    base_runs, head_runs = measure(Path(args.base), Path(args.head), args.rounds, out, "s1")
    verdicts = compare(base_runs, head_runs, GATES)
    if any(v.failed for v in verdicts):
        print("a metric is over its limit, measuring once more and deciding on all runs\n")
        more_base, more_head = measure(Path(args.base), Path(args.head), args.rounds, out, "s2")
        base_runs += more_base
        head_runs += more_head
        verdicts = compare(base_runs, head_runs, GATES)
    text = table(verdicts)
    print(text)
    write_summary(text)
    if not any(v.failed for v in verdicts):
        return 0
    if any(v.status in ("no-head", "no-base") for v in verdicts):
        print("\na gated metric was not measured on one side; a renamed scenario needs the label")
    if args.accept_reason:
        notice = f"NOT FAILING: {args.accept_reason}"
        print(f"\n{notice}")
        write_summary(notice)
        return 0
    return 1


def rel_diff(base: float, head: float) -> float:
    return (head - base) / base if base else 0.0


def cmd_aa(args: argparse.Namespace) -> int:
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    lines = []
    for k in range(args.experiments):
        base_runs, head_runs = measure(Path(args.base), Path(args.head), args.rounds, out, f"e{k}")
        metrics = {}
        for gate in CANDIDATES:
            b, h = side_value(base_runs, gate), side_value(head_runs, gate)
            metrics[gate.key] = None if b is None or h is None else {"base": b, "head": h}
        lines.append(json.dumps({"experiment": k, "metrics": metrics}))
        print(lines[-1], flush=True)
    (out / "aa.jsonl").write_text("\n".join(lines) + "\n")
    return 0


def quantile(sorted_values: list[float], q: float) -> float:
    return sorted_values[min(len(sorted_values) - 1, int(q * len(sorted_values)))]


def cmd_floors(args: argparse.Namespace) -> int:
    """Pool the `aa.jsonl` files of several runs: per metric, how far the head ever landed above base."""
    pooled: dict[str, list[tuple[float, float]]] = {}
    for name in args.files:
        for line in Path(name).read_text().splitlines():
            for key, m in json.loads(line)["metrics"].items():
                if m is not None:
                    pooled.setdefault(key, []).append((m["base"], m["head"]))
    experiments = max((len(v) for v in pooled.values()), default=0)
    print(f"{experiments} A/A experiments pooled. Differences are head minus base; only the worse side matters.\n")
    print(f"{'metric':<70} {'n':>4} {'base med':>10} {'abs p95':>9} {'abs max':>9} {'rel p95':>8} {'rel max':>8}")
    for key, pairs in pooled.items():
        absd = sorted(h - b for b, h in pairs)
        reld = sorted(rel_diff(b, h) for b, h in pairs)
        base_med = statistics.median(b for b, _ in pairs)
        print(
            f"{key:<70} {len(pairs):>4} {base_med:>10.3f} {quantile(absd, 0.95):>9.3f} {absd[-1]:>9.3f}"
            f" {quantile(reld, 0.95):>8.3f} {reld[-1]:>8.3f}"
        )
    return 0


def selftest() -> int:
    gate = Gate("m", "p50", 0.1, 1.0)

    def runs(*values: float) -> list[Run]:
        return [{"m": {"name": "m", "p50": v}} for v in values]

    def status(base: list[Run], head: list[Run]) -> str:
        return compare(base, head, [gate])[0].status

    assert status(runs(10, 10), runs(10, 10)) == "ok"
    assert status(runs(10, 10), runs(11.9, 11.9)) == "ok", "inside rel + abs"
    assert status(runs(10, 10), runs(12.1, 12.1)) == "regressed", "outside rel + abs"
    assert status(runs(10, 10), runs(5, 5)) == "ok", "faster is fine"
    assert status(runs(10, 10, 10), runs(12.5, 10, 10)) == "ok", "one outlier run among three is not the median"
    assert status(runs(10), []) == "no-head"
    assert status([], runs(10)) == "no-base"

    text = "\n".join(
        [
            "scenario   unit   p50",
            "{not json",
            '{"name":"m","p50":3.5,"p90":4.0,"error":null}',
            '{"name":"bad","p50":null,"error":"could not measure"}',
            '{"name":"worse","p50":1.0,"error":"boom"}',
            "note: something",
        ]
    )
    assert list(parse_rows(text)) == ["m"], "only error-free rows with a p50 count"

    with tempfile.TemporaryDirectory() as d:
        fake = Path(d) / "qoop-bench"
        fake.write_text('#!/bin/sh\nprintf \'{"name":"m","p50":1.5,"error":null}\\n\'\n')
        fake.chmod(0o755)
        got = run_once(Path(d), Path(d), "x")
        assert got["m"]["p50"] == 1.5, "a real subprocess run is parsed"
    print("selftest ok")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    for name in ("run", "aa"):
        p = sub.add_parser(name)
        p.add_argument("--base", required=True)
        p.add_argument("--head", required=True)
        p.add_argument("--rounds", type=int, default=2)
        p.add_argument("--out", required=True)
        if name == "run":
            p.add_argument("--accept-reason", default="")
        else:
            p.add_argument("--experiments", type=int, default=10)
    sub.add_parser("floors").add_argument("files", nargs="+")
    sub.add_parser("selftest")
    args = parser.parse_args()
    return {"run": cmd_run, "aa": cmd_aa, "floors": cmd_floors, "selftest": lambda _: selftest()}[args.cmd](args)


if __name__ == "__main__":
    sys.exit(main())
