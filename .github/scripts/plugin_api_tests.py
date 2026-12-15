#!/usr/bin/env python3
"""Build component fixtures and run their tests with nextest."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def target_directory(env: dict[str, str]) -> Path:
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=ROOT, env=env, text=True,
    ))
    return Path(metadata["target_directory"])


def source_state() -> dict[str, list[int]]:
    paths = [ROOT / name for name in (
        "Cargo.toml", "Cargo.lock", "crates/pumpkin-plugin-api/Cargo.toml",
        "crates/pumpkin-plugin-api/tests/fixture/Cargo.toml",
        "crates/pumpkin-wasm-host/src/runtime.rs",
        "crates/pumpkin-wasm-host/src/fixture_preparation.rs",
        "crates/pumpkin-wasm-host/tests/plugin_api/support/engine.rs",
        "crates/pumpkin-wasm-host/tests/plugin_api/support/environment.rs",
    )]
    for name in ("crates/pumpkin-plugin-api/src", "crates/pumpkin-plugin-api/tests/fixture/src",
                 "crates/pumpkin-plugin-wit/v0.2"):
        directory = ROOT / name
        paths.extend([directory, *directory.rglob("*")])
    result = {}
    for path in paths:
        stat = path.stat()
        result[str(path)] = [stat.st_size, stat.st_mtime_ns]
    return result


def run_suite(arguments: list[str], env: dict[str, str] | None = None,
              prepare_only: bool = False) -> None:
    env = dict(os.environ if env is None else env)
    base = target_directory(env) / "plugin-api-fixtures"
    base.mkdir(parents=True, exist_ok=True)
    artifacts = Path(tempfile.mkdtemp(prefix="run-", dir=base))
    keep = False
    try:
        sources = source_state()
        # Keep preparation out of the test coverage report.
        with tempfile.TemporaryDirectory(prefix="plugin-api-preparation-") as profiles:
            preparation_env = dict(env)
            if "LLVM_PROFILE_FILE" in preparation_env:
                preparation_env["LLVM_PROFILE_FILE"] = str(Path(profiles) / "%p-%m.profraw")
            subprocess.run(
                ["cargo", "run", "--locked", "-p", "pumpkin-wasm-host", "--features", "fixtures",
                 "--bin", "plugin-api-fixtures", "--", str(artifacts), str(base / "build")],
                cwd=ROOT, env=preparation_env, check=True,
            )
        if source_state() != sources:
            raise RuntimeError("Plugin sources changed during preparation; run the suite again.")
        (artifacts / "sources.json").write_text(json.dumps(sources))
        if prepare_only:
            with tempfile.NamedTemporaryFile(mode="w", dir=base, delete=False) as pointer:
                json.dump(str(artifacts), pointer)
            os.replace(pointer.name, base / "prepared.json")
            keep = True
            print(f"Prepared fixtures: {artifacts}", flush=True)
            return
        env["PUMPKIN_PLUGIN_FIXTURES"] = str(artifacts)
        print("Running fixtures with nextest...", flush=True)
        subprocess.run(
            ["cargo", "nextest", "run", "--locked", "-p", "pumpkin-wasm-host",
             "--features", "fixtures", "--test", "plugin_api", *arguments],
            cwd=ROOT, env=env, check=True,
        )
    finally:
        if not keep:
            shutil.rmtree(artifacts)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare-only", action="store_true",
                        help="prepare artifacts for direct cargo nextest or cargo test runs")
    parser.add_argument("nextest_arguments", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    arguments = args.nextest_arguments
    if arguments[:1] == ["--"]:
        arguments = arguments[1:]
    run_suite(arguments, prepare_only=args.prepare_only)


if __name__ == "__main__":
    main()
