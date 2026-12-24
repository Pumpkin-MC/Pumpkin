"""FallingTree (NeoForge) with a real Fabric 26.3 client: a NeoForge 26.3.0.113 server vs Pumpkin.

fallingtree.py neoforge|pumpkin|compare <trial> <.local>; env MODS (FallingTree's JAR), NEOFORGE
(an installed NeoForge server), HOST_BIN, COMPAT_BIN. The trial holds client.sh and fet-probe.jar
(tests/fixtures/fet-client-probe). The console builds an oak of six logs under persistent leaves
and gives a survival player a diamond axe; the player mines the lowest log, then stands where the
logs fell. The result is each log's block, the leaves, the logs the player picked up, the axe's
damage and FallingTree's config file.
"""
from pathlib import Path
import json, os, re, shutil, sys, time
from idle import ANSI, send, wait_for
from tin_networks import launch, launch_client, response, free_port

PLAYER = "PumpkinBench"
mode, root, runtime = sys.argv[1], *map(Path, sys.argv[2:])
if mode == "compare":
    n = json.loads((root / "neoforge" / "result.json").read_text())
    p = json.loads((root / "pumpkin" / "result.json").read_text())
    print(f"{sum(n[k] == p.get(k) for k in n)}/{len(n)} iguales")
    for key in n:
        if n[key] != p.get(key):
            print("DIFF", key, "|", n[key], "|", p.get(key))
    sys.exit()
mods = sorted(Path(os.environ["MODS"]).glob("*.jar"))
folder = root / mode
port = free_port()
(folder / "mods").mkdir(parents=True)
for jar in mods:
    shutil.copy2(jar, folder / "mods")
if mode == "neoforge":
    server_dir = Path(os.environ["NEOFORGE"])
    (folder / "libraries").symlink_to(server_dir / "libraries")
    (folder / "eula.txt").write_text("eula=true\n")
    (folder / "server.properties").write_text(
        f"server-port={port}\nonline-mode=false\ndifficulty=peaceful\nspawn-protection=0\n"
        "level-seed=20261119\nmax-tick-time=-1\nwhite-list=false\nenforce-whitelist=false\n")
    args = next(server_dir.glob("libraries/net/neoforged/neoforge/*/unix_args.txt"))
    command = [str(runtime / "java25/bin/java"), "-Xmx2G", f"@{args.relative_to(server_dir)}", "nogui"]
else:
    (folder / "plugins").mkdir()
    (folder / "pumpkin.toml").write_text('seed = "20261119"\n\n[mods]\nloader = "neoforge"\n')
    command = [os.environ["COMPAT_BIN"], "run-content-aot", folder, os.environ["HOST_BIN"], str(port)]

result = {}
log = folder / "cold.log"
with launch(command, folder, log) as server:
    if mode == "neoforge":
        wait_for(server, log, lambda r: "Done (" in r and "For help, type" in r, 300)
    else:
        wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    cmd = lambda line, pattern: ANSI.sub("", response(server, log, line, pattern, 60).group(0)).strip()
    client_dir = folder / "client"
    with launch_client(root / "client.sh", port, PLAYER, client_dir, False) as (client, output):
        wait_for(client, output, lambda t: "FET_READY" in t, 300)
        time.sleep(3)

        def act(request, pattern, timeout=60):
            offset = output.stat().st_size
            (client_dir / "game/fet.action").write_text(request)
            try:
                wait_for(client, output, lambda t: re.search(pattern, t), timeout, offset)
            except RuntimeError:
                return None
            found = re.search(pattern, output.read_bytes()[offset:].decode(errors="replace"))
            return found and found[0]

        def block(x, y, z, kind):
            return cmd(f"execute if block {x} {y} {z} minecraft:{kind}", r"Test (passed|failed)[^\r\n]*")

        def settled(read, done, timeout=90):
            """`read()` once `done`, or as it is after `timeout`: a server behind its ticks is late, not wrong."""
            end = time.monotonic() + timeout
            while not done(value := read()) and time.monotonic() < end:
                time.sleep(3)
            return value

        send(server, f"gamemode survival {PLAYER}")
        send(server, "forceload add 0 0")
        time.sleep(10)
        cmd("fill -3 99 -3 7 99 7 minecraft:glass", r"[Ff]illed[^\r\n]*")
        cmd("fill -1 104 -1 5 106 5 minecraft:oak_leaves[persistent=true]", r"[Ff]illed[^\r\n]*")
        cmd("fill 2 100 2 2 105 2 minecraft:oak_log", r"[Ff]illed[^\r\n]*")
        send(server, "kill @e[type=item]")
        send(server, f"clear {PLAYER}")
        send(server, f"item replace entity {PLAYER} hotbar.0 with minecraft:diamond_axe")
        # Facing south and down, at the lowest log in front.
        send(server, f"tp {PLAYER} 2.5 100 0.5 0 40")
        # Pumpkin falls behind while it settles the new blocks; mining then would be too fast.
        time.sleep(15)
        result["mine"] = act("mine 2 100 2", r"FET_MINED \S+")
        time.sleep(12)
        result["logs"] = settled(lambda: [block(2, y, 2, "air") for y in range(100, 106)],
                                 lambda found: all(at and "passed" in at for at in found))
        result["lowest"] = block(2, 100, 2, "oak_log")
        result["leaves"] = [block(x, 105, 2, "oak_leaves") for x in (1, 3)]
        send(server, f"tp {PLAYER} 2.5 100 2.5")
        time.sleep(4)
        result["picked"] = settled(lambda: cmd(f"clear {PLAYER} minecraft:oak_log 0", r"(Found|No items)[^\r\n]*"),
                                   lambda found: found and "Found 6" in found)
        result["axe"] = cmd(f"data get entity {PLAYER} Inventory[{{Slot:0b}}]", r"(has the following|Found no)[^\r\n]*")
        send(server, "forceload remove all")
    time.sleep(3)
    send(server, "stop")
    server.wait(timeout=600)
config = folder / "config/fallingtree.json"
result["config"] = config.read_text() if config.exists() else None
print(mode, json.dumps(result, indent=1), flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
