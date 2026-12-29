"""Helpers for the plugin compatibility scenarios: a private workspace and a server run."""

import shutil
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
TARGET = "wasm32-wasip3"


def run_server(server, binary, *, wait_for=()):
    (server / "pumpkin.toml").write_text(
        '[networking.java]\naddress="127.0.0.1:0"\n[networking.bedrock]\nenabled=false\n'
        '[telemetry]\nenabled=false\n'
    )
    markers = ("Server is now running", *wait_for)
    log = server / "run.log"
    with log.open("w") as output, subprocess.Popen(
        [binary], cwd=server, stdin=subprocess.PIPE,
        stdout=output, stderr=subprocess.STDOUT,
    ) as child:
        try:
            for _ in range(240):
                text = log.read_text()
                if child.poll() is not None or all(marker in text for marker in markers):
                    break
                time.sleep(0.5)
            child.communicate(b"plugins\nstop\n", timeout=60)
        finally:
            if child.poll() is None:
                child.kill()
    text = log.read_text()
    assert child.returncode == 0 and all(marker in text for marker in markers), text
    return text


def copy_workspace(work):
    for name in ("tools", "crates", "assets"):
        shutil.copytree(ROOT / name, work / name)
    for name in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml"):
        shutil.copy(ROOT / name, work)
