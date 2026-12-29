"""Fixed performance ceilings for existing release workloads; never ratchet limits automatically."""
import hashlib
import json
import math
import statistics
import subprocess
import sys
from pathlib import Path

from tools import build, daemon_perf, timing
from tools.paths import ROOT, CHECKS

LIMITS = ROOT / "tools/perf_limits.json"
IDLE_TABS = 13
IDLE_SECONDS = 2
GUI_SUITES = ("catalog", "idle")
SUITES = ("daemon", "network", *GUI_SUITES)


def number(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def evaluate(report, policy):
    """Fail closed on changed workloads, missing metrics and invalid numeric observations."""
    errors, results = [], {}
    if report.get("workload_sha256") != policy["workload_sha256"]:
        errors.append("workload changed; review and remeasure the baseline")
    if report.get("unit") != policy["unit"]:
        errors.append("measurement units changed")
    if report.get("trials", 0) < policy["trials"]:
        errors.append("insufficient measured trials")
    values = report.get("medians", {}).get("current", {})
    samples = report.get("samples", {}).get("current", {})
    unexpected = values.keys() - policy["metrics"].keys() - set(policy["informational_metrics"])
    if unexpected:
        errors.append(f"metrics need a budget decision: {sorted(unexpected)}")
    for name, budget in policy["metrics"].items():
        maximum = budget["maximum"]
        if not number(maximum) or not number(budget["baseline"]):
            raise ValueError(f"Invalid performance budget: {name}")
        value, raw = values.get(name), samples.get(name, [])
        valid = (number(value) and len(raw) == report.get("trials") and all(number(item) for item in raw))
        passed = valid and value <= maximum
        results[name] = {"observed": value, "maximum": maximum, "passed": passed}
        if not passed:
            errors.append(f"{name}: {value!r} exceeds {maximum} or has missing/invalid samples")
    return {"passed": not errors, "metrics": results, "errors": errors}


def check(limits=LIMITS):
    policy = json.loads(Path(limits).read_text())
    if policy.get("schema_version") != 1 or set(policy["suites"]) != set(SUITES):
        raise ValueError(f"Expected performance limit schema 1 with suites {SUITES}")
    results = {}
    destination = CHECKS / "perf-check.json"
    suites = list(SUITES)
    if build.headless():
        for name in GUI_SUITES:
            suites.remove(name)
            print(json.dumps({"suite": name, "skipped": "headless build"}), flush=True)
    for name in suites:
        budget = policy["suites"][name]
        if type(budget["trials"]) is not int or budget["trials"] < 3 or not budget["metrics"]:
            raise ValueError(f"Invalid trial count or empty performance budget: {name}")
        try:
            with timing.span(f"performance ceiling: {name}", "benchmark"):
                if name in GUI_SUITES:
                    report = measure_gui(name, budget["trials"])
                else:
                    report = daemon_perf.measure("check", budget["trials"], network=name == "network")
            results[name] = evaluate(report, budget)
        except (RuntimeError, OSError, ValueError, subprocess.SubprocessError) as error:
            results[name] = {"passed": False, "errors": [str(error)]}
        # Preserve partial results if a later benchmark is interrupted or fails.
        destination.write_text(json.dumps({"limits": policy, "suites": results,
                                          "passed": len(results) == len(suites) and
                                          all(item["passed"] for item in results.values())}, indent=2) + "\n")
        print(json.dumps({"suite": name, **results[name]}), flush=True)
    print(f"Saved {destination.relative_to(ROOT)}")
    return int(not all(item["passed"] for item in results.values()))


def measure_gui(name, trials, *options):
    defaults = (str(IDLE_TABS), str(IDLE_SECONDS)) if name == "idle" else ()
    options = options or defaults
    build.build_targets("worminal", "worminald", "build/latency_echo")
    script = ROOT / f"tests/{name}_perf.py"
    digest = hashlib.sha256(script.read_bytes() + (ROOT / "tests/latency_echo.c").read_bytes())
    command = [sys.executable, script, str(trials), *options]
    digest.update(" ".join(options).encode())
    rows = json.loads(subprocess.check_output(command, cwd=ROOT))
    if len(rows) != trials or any(row.keys() != rows[0].keys() for row in rows):
        raise RuntimeError(f"Incomplete {name} measurements")
    samples = {key: [row[key] for row in rows] for key in rows[0]}
    cpu_unit = "ms/s" if name == "idle" else "ms"
    report = {"workload_sha256": digest.hexdigest(), "unit": f"metric suffix ({cpu_unit}, paints, KiB)",
              "trials": trials, "samples": {"current": samples},
              "medians": {"current": {key: statistics.median(values) for key, values in samples.items()}}}
    suffix = "" if options == defaults else "-pty" if name == "catalog" else "-" + "-".join(options)
    (CHECKS / f"{name}{suffix}-perf.json").write_text(json.dumps(report, indent=2) + "\n")
    return report
