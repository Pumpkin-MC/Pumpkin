#!/usr/bin/env python3
"""Run WIT contract fixtures with nextest and report native host/runtime coverage."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess


ROOT = Path(__file__).resolve().parents[2]
REPORT_PACKAGES = {
    "pumpkin-wasm-host",
    "pumpkin-plugin-runtime",
}


def run(*arguments: str) -> None:
    subprocess.run(["cargo", "llvm-cov", *arguments], cwd=ROOT, check=True)


def main() -> None:
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
            cwd=ROOT,
            text=True,
        )
    )
    output = Path(metadata["target_directory"]) / "plugin-api-coverage"
    if output.exists():
        shutil.rmtree(output)
    output.mkdir(parents=True, exist_ok=True)

    scope = [argument for name in sorted(REPORT_PACKAGES) for argument in ("--package", name)]
    # Rebuild the measured crates so cached code without instrumentation stays in the report.
    run(
        "nextest", "--locked", "--coverage-host-only", *scope,
        "--test", "plugin_api",
        "--json", "--summary-only", "--output-path", str(output / "summary.json"),
        "--no-fail-fast",
    )

    run("report", *scope, "--lcov", "--output-path", str(output / "lcov.info"))
    run("report", *scope, "--html", "--output-dir", str(output))

    report = json.loads((output / "summary.json").read_text())
    totals = report["data"][0]["totals"]
    rows = [
        "## Plugin API fixture coverage",
        "",
        "| Metric | Covered | Total | Coverage |",
        "| --- | ---: | ---: | ---: |",
    ]
    for metric in ("lines", "functions", "regions"):
        value = totals[metric]
        rows.append(f"| {metric.title()} | {value['covered']} | {value['count']} | {value['percent']:.2f}% |")
    rows.extend([
        "",
        "Packages: " + ", ".join(f"`{name}`" for name in sorted(REPORT_PACKAGES)) + ".",
        "",
        "** MEASURE OF EXECUTED CODE **",
        "** NOT REFLECTIVE OF API CASE COVERAGE **",
        "",
    ])
    summary = "\n".join(rows)
    (output / "summary.md").write_text(summary)
    print(summary)
    if step_summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(step_summary).open("a") as stream:
            stream.write(summary)


if __name__ == "__main__":
    main()
