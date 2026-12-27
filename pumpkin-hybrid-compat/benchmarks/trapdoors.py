"""Macaw's Trapdoors (Forge): the vanilla trapdoor blocks and items its Forge DeferredRegisters
add, from the console, on a Forge 26.3-66.1.9 server vs Pumpkin.

trapdoors.py forge|pumpkin|compare <trial> <.local>; env MODS (Macaw's Trapdoors), FORGE,
HOST_BIN, COMPAT_BIN, PUMPKIN_LOADER=forge; compare with REF=forge SIDE=pumpkin-forge. For some
trapdoors the console places the block with its states, tests them and its tags, breaks it and
reads what drops, spawns its loot table and summons its item.
"""
from pathlib import Path
import json, os, re, shutil, sys, time
from idle import ANSI, send, wait_for
from tin_networks import launch, response, free_port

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
TRAPDOORS = ("oak_barn_trapdoor", "acacia_bark_trapdoor", "spruce_barred_trapdoor", "jungle_ranch_trapdoor")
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
    for x, name in enumerate(TRAPDOORS):
        x *= 2
        block = f"mcwtrpdoors:{name}"
        result[f"{name} place"] = cmd(f"setblock {x} 100 0 {block}[facing=east,half=top,open=true]",
                                      r"(Changed the block|Could not set|Unknown|Invalid|Incorrect)[^\r\n]*")
        result[f"{name} state"] = cmd(f"execute if block {x} 100 0 {block}[facing=east,half=top,open=true,powered=false]",
                                      r"Test (passed|failed)[^\r\n]*")
        result[f"{name} trapdoors"] = cmd(f"execute if block {x} 100 0 #minecraft:trapdoors", r"Test (passed|failed)[^\r\n]*")
        result[f"{name} axe"] = cmd(f"execute if block {x} 100 0 #minecraft:mineable/axe", r"Test (passed|failed)[^\r\n]*")
        send(server, "kill @e[type=item]")
        time.sleep(1)
        cmd(f"setblock {x} 100 0 minecraft:air destroy", r"(Changed the block|Could not set)[^\r\n]*")
        time.sleep(2)
        result[f"{name} drop"] = item(x, 0)
        send(server, "kill @e[type=item]")
        time.sleep(1)
        result[f"{name} loot"] = cmd(f"loot spawn {x} 101 6 loot mcwtrpdoors:blocks/{name}",
                                     r"(Dropped|No loot|Unknown|Invalid)[^\r\n]*")
        result[f"{name} summon"] = cmd(
            f'summon minecraft:item {x} 101 10 {{Item:{{id:"{block}",count:1}},NoGravity:1b}}',
            r"(Summoned|Unable|Invalid|Unknown|Expected)[^\r\n]*")
    send(server, "forceload remove all")
    time.sleep(2)
    send(server, "stop")
    server.wait(timeout=600)
print(mode, json.dumps(result, indent=1), flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
