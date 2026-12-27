"""Elevator Mod (VsnGamer, NeoForge): its DeferredRegisters of blocks, items and a block entity
type, from the console, on a NeoForge 26.3.0.113 server vs Pumpkin.

elevator.py neoforge|pumpkin|compare <trial> <.local>; env MODS (Elevator Mod), NEOFORGE,
HOST_BIN, COMPAT_BIN. For some colours the console places the elevator with its states, reads
and sets its block entity's camouflage, tests its tags, breaks it and reads what drops, spawns
its loot table and summons its item.
"""
from pathlib import Path
import json, os, re, shutil, sys, time
from idle import ANSI, send, wait_for
from tin_networks import launch, response, free_port

COLOURS = ("white", "red", "light_blue", "black")

mode, root, runtime = sys.argv[1], *map(Path, sys.argv[2:])
# `compare` reads the reference and Pumpkin's runs: env REF (neoforge or forge) and SIDE
# (pumpkin, or pumpkin-forge for a Forge instance).
if mode == "compare":
    n = json.loads((root / os.environ.get("REF", "neoforge") / "result.json").read_text())
    p = json.loads((root / os.environ.get("SIDE", "pumpkin") / "result.json").read_text())
    print(f"{sum(n[k] == p.get(k) for k in n)}/{len(n)} iguales")
    for key in n:
        if n[key] != p.get(key):
            print("DIFF", key, "|", n[key], "|", p.get(key))
    sys.exit()
mods = sorted(Path(os.environ["MODS"]).glob("*.jar"))
# Pumpkin's instance declares env PUMPKIN_LOADER (neoforge, or forge in `pumpkin-forge`).
loader = os.environ.get("PUMPKIN_LOADER", "neoforge")
folder = root / (mode if mode != "pumpkin" or loader == "neoforge" else f"pumpkin-{loader}")
port = free_port()
(folder / "mods").mkdir(parents=True)
for jar in mods:
    shutil.copy2(jar, folder / "mods")
if mode in ("neoforge", "forge"):
    server_dir = Path(os.environ["NEOFORGE" if mode == "neoforge" else "FORGE"])
    (folder / "libraries").symlink_to(server_dir / "libraries")
    # Forge's arguments start its shim JAR from the server's folder.
    for jar in server_dir.glob("*-shim.jar"):
        (folder / jar.name).symlink_to(jar)
    (folder / "eula.txt").write_text("eula=true\n")
    (folder / "server.properties").write_text(
        f"server-port={port}\nonline-mode=false\ndifficulty=peaceful\nspawn-protection=0\n"
        "level-seed=20261119\nmax-tick-time=-1\npause-when-empty-seconds=-1\nwhite-list=false\nenforce-whitelist=false\n")
    args = next(server_dir.glob("libraries/net/neoforged/neoforge/*/unix_args.txt" if mode == "neoforge"
                                else "libraries/net/minecraftforge/forge/*/unix_args.txt"))
    command = [str(runtime / "java25/bin/java"), "-Xmx2G", f"@{args.relative_to(server_dir)}", "nogui"]
else:
    (folder / "plugins").mkdir()
    (folder / "pumpkin.toml").write_text(f'seed = "20261119"\n\n[mods]\nloader = "{loader}"\n')
    command = [os.environ["COMPAT_BIN"], "run-content-aot", folder, os.environ["HOST_BIN"], str(port)]

result = {}
log = folder / "cold.log"
with launch(command, folder, log) as server:
    if mode in ("neoforge", "forge"):
        wait_for(server, log, lambda r: "Done (" in r and "For help, type" in r, 300)
    else:
        wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    cmd = lambda line, pattern: ANSI.sub("", response(server, log, line, pattern, 60).group(0)).strip()
    time.sleep(5)
    # Pumpkin loads the chunks named and not their neighbours, as vanilla does.
    send(server, "forceload add -16 -16 31 15")
    time.sleep(5)
    cmd("fill -3 99 -3 12 99 12 minecraft:stone", r"[Ff]illed[^\r\n]*")
    item = lambda x, z: cmd(f"data get entity @e[type=item,x={x},y=100,z={z},distance=..2,limit=1] Item",
                            r"(has the following|Found no|No entity)[^\r\n]*")
    block = r"(has the following|is not a block entity|Unknown|Invalid)[^\r\n]*"
    for x, colour in enumerate(COLOURS):
        x *= 3
        name = f"elevatorid:elevator_{colour}"
        result[f"{colour} place"] = cmd(f"setblock {x} 100 0 {name}[facing=east,directional=true]",
                                        r"(Changed the block|Could not set|Unknown|Invalid|Incorrect)[^\r\n]*")
        result[f"{colour} state"] = cmd(f"execute if block {x} 100 0 {name}[facing=east,directional=true,show_arrow=true]",
                                        r"Test (passed|failed)[^\r\n]*")
        result[f"{colour} tag"] = cmd(f"execute if block {x} 100 0 #elevatorid:elevators", r"Test (passed|failed)[^\r\n]*")
        result[f"{colour} entity"] = cmd(f"data get block {x} 100 0", block)
        result[f"{colour} camo"] = cmd(f'data merge block {x} 100 0 {{held_id:{{Name:"minecraft:oak_planks"}}}}',
                                       r"(Modified|Nothing changed|is not a block entity|Unknown|Invalid)[^\r\n]*")
        result[f"{colour} held"] = cmd(f"data get block {x} 100 0 held_id", block)
        # A state with properties, none of whose keys share a bucket of Java's `HashMap` (whose
        # order within a bucket Pumpkin's printer does not keep).
        cmd(f'data merge block {x} 100 0 {{held_id:{{Name:"minecraft:repeater",Properties:{{facing:"east",delay:"3"}}}}}}',
            r"(Modified|Nothing changed|is not a block entity|Unknown|Invalid)[^\r\n]*")
        result[f"{colour} held repeater"] = cmd(f"data get block {x} 100 0 held_id", block)
        send(server, "kill @e[type=item]")
        time.sleep(1)
        cmd(f"setblock {x} 100 0 minecraft:air destroy", r"(Changed the block|Could not set)[^\r\n]*")
        time.sleep(2)
        result[f"{colour} drop"] = item(x, 0)
        send(server, "kill @e[type=item]")
        time.sleep(1)
        result[f"{colour} loot"] = cmd(f"loot spawn {x} 101 6 loot elevatorid:blocks/elevator_{colour}",
                                       r"(Dropped|No loot|Unknown|Invalid)[^\r\n]*")
        result[f"{colour} summon"] = cmd(
            f'summon minecraft:item {x} 101 10 {{Item:{{id:"{name}",count:1}},NoGravity:1b}}',
            r"(Summoned|Unable|Invalid|Unknown|Expected)[^\r\n]*")
    send(server, "forceload remove all")
    time.sleep(2)
    send(server, "stop")
    server.wait(timeout=600)
print(mode, json.dumps(result, indent=1), flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
