#!/usr/bin/env python3
"""Real server/component startup and explicit grant check on disposable empty worlds."""
import os
import pathlib
import pty
import re
import select
import shutil
import struct
import subprocess
import sys
import tempfile
import termios
import fcntl
import time

server, plugin = [pathlib.Path(p).resolve(strict=True) for p in sys.argv[1:]]

def run(grant):
    with tempfile.TemporaryDirectory(prefix="pumpkin-saved-world-ci-") as temp:
        root = pathlib.Path(temp)
        (root / "plugins").mkdir()
        shutil.copyfile(plugin, root / "plugins/saved_world_probe.wasm")
        config = "[telemetry]\nenabled = false\n[plugins]\nask_permission_confirmation = false\nallow_unsigned = true\n"
        if grant:
            config += '[plugins.overrides.saved-world-probe]\nallowed_permissions = ["world.saved.read"]\n'
        (root / "pumpkin.toml").write_text(config)
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 240, 0, 0))
        proc = subprocess.Popen([str(server)], cwd=root, stdin=slave, stdout=slave, stderr=slave,
                                env={**os.environ, "TERM": "xterm", "NO_COLOR": "1"})
        os.close(slave)
        buf = b""
        def expect(fragment, seconds=120):
            nonlocal buf
            deadline = time.monotonic() + seconds
            while fragment not in buf:
                if time.monotonic() > deadline or proc.poll() is not None:
                    raise RuntimeError(f"Missing {fragment!r}, exit={proc.poll()}")
                if select.select([master], [], [], 0.25)[0]:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError as exc:
                        raise RuntimeError("Server terminal closed") from exc
                    if not chunk:
                        raise RuntimeError("Server terminal EOF")
                    sys.stdout.buffer.write(chunk)
                    sys.stdout.flush()
                    buf += chunk
            # Bound memory between assertions, preserving subsequent output.
            buf = buf.split(fragment, 1)[1]
        try:
            expect(b"Loaded saved-world-probe")
            expect(b"Server is now running")
            time.sleep(1)
            os.write(master, b"savedworldprobe\r")
            if grant:
                expect(b"minecraft:overworld: 0 regions")
                expect(b"minecraft:the_end: missing slot check: not tested")
            else:
                expect(b"DENIED: explicit per-plugin world.saved.read grant required")
            os.write(master, b"stop\r")
            deadline = time.monotonic() + 30
            while proc.poll() is None and time.monotonic() < deadline:
                if select.select([master], [], [], 0.25)[0]:
                    try:
                        data = os.read(master, 65536)
                    except OSError:
                        break
                    sys.stdout.buffer.write(data)
                    sys.stdout.flush()
            if proc.wait(timeout=5) != 0:
                raise RuntimeError("Server did not stop cleanly")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            os.close(master)

run(False)
run(True)
print("Saved world permission smoke test passed (empty world; no saved chunk decode tested).")
