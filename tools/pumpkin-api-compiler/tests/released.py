"""Run with python3, a Git checkout including the pre-compiler v0.3 SDK, and wasm32-wasip3."""

import re
import shutil
import subprocess
import tempfile
from pathlib import Path

from scenario import ROOT, TARGET, copy_workspace, run_server

BASELINE = "afacc5ebe130416dd36ad896a11103d1c296b512"
FIXTURES = Path(__file__).with_name("released")


def build_guest(work, target, version, name, destination):
    # Only replace the example. Both SDKs generate bindings from their own WIT.
    example = work / "crates/pumpkin-plugin-api/tests/fixture/component.rs"
    fixture = (FIXTURES / f"v{version.replace('.', '_')}.rs").read_text()
    example.write_text(fixture.replace("releasedprobe", name))
    subprocess.run(
        ["cargo", "build", "--locked", "--target-dir", target, "-p", "pumpkin-plugin-api",
         "--target", TARGET, "--example", "component_fixture"],
        cwd=work, check=True,
    )
    guest = target / TARGET / "debug/examples/component_fixture.wasm"
    assert re.search(rf"pumpkin:plugin/metadata@{re.escape(version)}\.\d+".encode(), guest.read_bytes())
    shutil.copy(guest, destination)


def check(server, binary):
    names = ("releasedprobe", "currentprobe")
    text = run_server(server, binary, wait_for=[f"{name} task limit=" for name in names])
    assert "Plugins (2)" in text, text
    observations = {}
    for name in names:
        result = re.search(rf"{name} limit=(\d+) vanilla=(true|false) diameter=([\d.]+) chunk=-3,1 world=(\S+/\d+/\d+) rain=-?\d+", text)
        assert result and float(result[3]) > 0, text
        assert re.findall(rf"{name} task limit=(\d+)", text) == [result[1]], text
        observations[name] = result.groups()
    assert observations["releasedprobe"] == observations["currentprobe"], text


def run(work):
    old = work / "old"
    old.mkdir()
    # A rebase of the v0.3 branch took the baseline out of its history.
    if subprocess.run(["git", "cat-file", "-e", f"{BASELINE}^{{commit}}"], cwd=ROOT, stderr=subprocess.DEVNULL).returncode:
        subprocess.run(["git", "fetch", "--no-tags", "origin", BASELINE], cwd=ROOT, check=True)
    with tempfile.TemporaryFile() as archive:
        subprocess.run(
            ["git", "archive", BASELINE, "crates", "tools", "Cargo.toml",
             "Cargo.lock", "rust-toolchain.toml"],
            cwd=ROOT, stdout=archive, check=True,
        )
        archive.seek(0)
        subprocess.run(["tar", "-xf", "-"], cwd=old, stdin=archive, check=True)

    server = work / "run"
    plugins = server / "plugins"
    plugins.mkdir(parents=True)
    build_guest(old, work / "target", "0.3", "releasedprobe", plugins / "releasedprobe.wasm")
    current = work / "current"
    copy_workspace(current)
    build_guest(current, work / "current-target", "0.3", "currentprobe", plugins / "currentprobe.wasm")
    subprocess.run(["cargo", "build", "--locked", "-p", "pumpkin", "--target-dir",
                    ROOT / "target"], cwd=ROOT, check=True)
    check(server, ROOT / "target/debug/pumpkin")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        run(Path(directory))
