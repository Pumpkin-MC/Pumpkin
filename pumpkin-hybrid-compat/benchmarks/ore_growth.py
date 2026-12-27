"""Ore Growth with Core Lib and Config Lib: Fabric 26.3 vs Pumpkin, from the saved chunks.

ore_growth.py fabric|pumpkin|compare <trial> <.local>; env MODS (fabric-api, Ore Growth, Core Lib,
Config Lib), HOST_BIN, COMPAT_BIN. One start, with random ticks off except where a step turns
them on:
- the state a crystal takes on each base after a shape update (tool, tier, whether the base
  needs a tool), read from the saved chunk, since the commands only know vanilla properties;
- a crystal whose base is replaced, which breaks;
- the one item `setblock … destroy` drops from a crystal at a stage with a single sure drop;
- first, crystals that random ticks grow on an iron ore platform in another chunk: their number
  is random, so what is compared is that some grow, some complete, and every one faces its ore
  with that ore's properties.
The config file is compared too.
"""
from pathlib import Path
import json, os, re, shutil, sys, time
from dimension_mods import instance, server_ready
from idle import ANSI, send, wait_for
from tin_networks import fabric_command, launch, response, free_port
from region_blocks import chunk_states

BASES = ["iron_ore", "deepslate_iron_ore", "coal_ore", "copper_ore", "gold_ore", "diamond_ore",
         "emerald_ore", "lapis_ore", "redstone_ore", "nether_gold_ore", "nether_quartz_ore",
         "ancient_debris", "stone"]
# (base, crystal stage) with exactly one drop at that stage.
DROPS = [("coal_ore", 4, "complete_ore_growth"), ("diamond_ore", 4, "complete_ore_growth"),
         ("copper_ore", 4, "complete_ore_growth"), ("nether_gold_ore", 2, "ore_growth")]
CONFIG = "config/oregrowth-common.toml"

mode, root, runtime = sys.argv[1], *map(Path, sys.argv[2:])
if mode == "compare":
    f = json.loads((root / "fabric" / "result.json").read_text())
    p = json.loads((root / "pumpkin" / "result.json").read_text())
    print(f"{sum(f[k] == p.get(k) for k in f)}/{len(f)} iguales")
    for key in f:
        if f[key] != p.get(key):
            print("DIFF", key, "|", f[key], "|", p.get(key))
    sys.exit()
mods = sorted(Path(os.environ["MODS"]).glob("*.jar"))
folder = root / mode
port = free_port()
if mode == "fabric":
    instance(runtime / "filament-entity.8GniT5/fabric-1yy1pvzc/server", folder, mods)
    properties = folder / "server.properties"
    text = re.sub(r"(?m)^server-port=.*$", f"server-port={port}", properties.read_text())
    properties.write_text(re.sub(r"(?m)^max-tick-time=.*$", "max-tick-time=-1", text))
    command = fabric_command(runtime / "java25/bin/java")
else:
    (folder / "mods").mkdir(parents=True); (folder / "plugins").mkdir()
    for jar in mods: shutil.copy2(jar, folder / "mods")
    (folder / "pumpkin.toml").write_text('seed = "20261119"\n')
    command = [os.environ["COMPAT_BIN"], "run-content-aot", folder, os.environ["HOST_BIN"], str(port)]

result = {}
log = folder / "cold.log"
with launch(command, folder, log) as server:
    if mode == "fabric":
        server_ready(server, log)
    else:
        wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    cmd = lambda line, pattern=r"[^\r\n]+": ANSI.sub("", response(server, log, line, pattern, 60).group(0)).strip()
    send(server, "gamerule random_tick_speed 0")
    cmd("forceload add 0 0", r"(Marked|Added|already)[^\r\n]*")
    for _ in range(120):
        if cmd("execute if loaded 0 64 0", r"Test (passed|failed)").endswith("passed"):
            break
        time.sleep(0.5)
    # The four chunks the platform is in: Pumpkin loads no neighbours, as vanilla does.
    cmd("forceload add 48 48 79 79", r"(Marked|Added|already)[^\r\n]*")
    for chunk in ("0 64 0", "48 64 48", "64 64 48", "48 64 64", "64 64 64"):
        for _ in range(120):
            if cmd(f"execute if loaded {chunk}", r"Test (passed|failed)").endswith("passed"):
                break
            time.sleep(0.5)
    # Random ticks first, on an iron ore platform in the air of another chunk; they reach every
    # loaded chunk, so the other steps come after.
    cmd("fill 60 90 60 75 115 75 minecraft:air", r"([Ss]uccessfully filled|No blocks were filled)[^\r\n]*")
    cmd("fill 66 104 66 72 104 68 minecraft:iron_ore", r"([Ss]uccessfully filled|No blocks were filled)[^\r\n]*")
    send(server, "gamerule random_tick_speed 4096")
    time.sleep(20)
    send(server, "gamerule random_tick_speed 0")
    time.sleep(1)
    # A floor and an air box, so only what the steps place is there.
    cmd("fill 0 90 0 15 115 15 minecraft:air", r"([Ss]uccessfully filled|No blocks were filled)[^\r\n]*")
    cmd("fill 0 98 0 15 98 15 minecraft:stone", r"([Ss]uccessfully filled|No blocks were filled)[^\r\n]*")
    # Shape updates: each crystal under its base, then a block below it.
    for i, base in enumerate(BASES):
        x = i
        send(server, f"setblock {x} 101 1 minecraft:{base}")
        send(server, f"setblock {x} 100 1 oregrowth:ore_growth[facing=up]")
        time.sleep(0.2)
        send(server, f"setblock {x} 99 1 minecraft:stone")
    # A crystal whose base becomes stone.
    send(server, "setblock 0 101 4 minecraft:iron_ore")
    send(server, "setblock 0 100 4 oregrowth:complete_ore_growth[facing=up,stage=4]")
    time.sleep(0.5)
    send(server, "setblock 0 101 4 minecraft:stone")
    # Drops: one sure item each, on the floor.
    for i, (base, stage, block) in enumerate(DROPS):
        x = 2 * i
        send(server, f"setblock {x} 101 8 minecraft:{base}")
        send(server, f"setblock {x} 100 8 oregrowth:{block}[facing=up,stage={stage}]")
        send(server, f"setblock {x} 99 8 minecraft:stone")
        time.sleep(0.5)
        send(server, f"setblock {x} 100 8 minecraft:air destroy")
        time.sleep(1.5)
        result[f"drop_{base}"] = cmd(
            f"data get entity @e[type=item,x={x},y=100,z=8,sort=nearest,limit=1] Item",
            r"(has the following entity data|No entity was found|Found no elements)[^\r\n]*")
        send(server, "kill @e[type=item]")
        time.sleep(0.5)
    response(server, log, "save-all flush", r"Saved the game|Completed save", 120)
    time.sleep(3)
    send(server, "stop")
    server.wait(timeout=600)

world = folder / "world"
states = chunk_states(world, 0, 0)
for i, base in enumerate(BASES):
    result[f"shape_{base}"] = states.get((i, 100, 1))
result["survival"] = states.get((0, 100, 4))
# Every crystal grown on the platform faces an iron ore and has iron ore's properties.
platform = chunk_states(world, 4, 4)
# The air box around the platform: the worlds' own cave ores, which differ, grow crystals too.
grown = {pos: state for pos, state in platform.items() if "ore_growth" in state and pos[1] >= 90}
facing = {"up": (0, 1, 0), "down": (0, -1, 0), "north": (0, 0, -1), "south": (0, 0, 1),
          "west": (-1, 0, 0), "east": (1, 0, 0)}
consistent = 0
for (x, y, z), state in grown.items():
    props = dict(p.split("=") for p in state.split("[")[1].rstrip("]").split(","))
    dx, dy, dz = facing[props["facing"]]
    base = platform.get((x + dx, y + dy, z + dz), "")
    if base.startswith("minecraft:iron_ore") and props["harvest_tool"] == "pickaxe" \
            and props["tool_tier"] == "stone" and props["requires_tool_for_drops"] == "true":
        consistent += 1
result["grown_any"] = len(grown) > 0
result["grown_consistent"] = consistent == len(grown)
result["grown_complete"] = any(state.startswith("oregrowth:complete_ore_growth") for state in grown.values())
result["config"] = (folder / CONFIG).read_text()
print(mode, "grown", len(grown), "consistent", consistent, flush=True)
for key, value in result.items():
    print(mode, key, str(value)[:200], flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
