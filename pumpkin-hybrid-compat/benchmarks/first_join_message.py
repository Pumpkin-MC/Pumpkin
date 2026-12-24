"""First Join Message with Collective and a real Fabric 26.3 client: Fabric vs Pumpkin.

first_join_message.py fabric|pumpkin|compare <trial> <.local>; env MODS (fabric-api, Collective,
First Join Message), HOST_BIN, COMPAT_BIN. The trial holds client.sh, a Fabric client with the
same mods. Three starts of one instance:
- cold: `/collective` and its config command, a player's first join and rejoin, `set` of the
  broadcast and an invalid colour, and a second player's first join;
- warm, after the file was edited by hand (a new message, an invalid colour, a missing key): a
  third player's first join and the first player's rejoin;
- off, with the mod's `Enable` entry false: a fourth player's first join.
After each start it keeps Collective's two config files and its toggle cache.
"""
from pathlib import Path
import json, os, re, shutil, sys, time
from dimension_mods import instance, server_ready
from idle import ANSI, send, wait_for
from tin_networks import fabric_command, launch, launch_client, response, free_port

PLAYERS = ["PumpkinBench", "PumpkinBench2", "PumpkinBench3", "PumpkinBench4"]
FILES = ["config/serilum/collective.json", "config/serilum/firstjoinmessage.json",
         "data/serilum/cache/config/mod_toggles.json"]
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


def edit(change):
    """Changes the mod's config file as a person would, keeping its layout."""
    path = folder / FILES[1]
    config = json.loads(path.read_text())
    change(config)
    path.write_text(json.dumps(config, indent="\t", ensure_ascii=False))


def run(phase, result, steps):
    log = folder / f"{phase}.log"
    argv = ["/usr/bin/env", "PATH=", *command] if phase != "cold" and mode == "pumpkin" else command
    marks = iter(range(1000))
    joins = iter(range(1000))
    with launch(argv, folder, log) as server:
        if mode == "fabric":
            server_ready(server, log)
        else:
            wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)

        def cmd(line):
            """The console's answer: the lines the server logs until a marker command's."""
            start = log.stat().st_size
            send(server, line)
            index = next(marks)
            marker = f"quiz:mark{index} has"
            response(server, log, f"data get storage quiz:mark{index}", marker, 120)
            rows = []
            for row in ANSI.sub("", log.read_bytes()[start:].decode(errors="replace")).splitlines():
                row = re.sub(r"^\[[^\]]*\] \[[^\]]*\]: (System chat: )?|^\S+\s+INFO\s+", "", row).rstrip()
                # The update check answers whenever GitHub does, also within a listing.
                if row.strip() and marker not in row and "Saving chunks" not in row and "A new version of Pumpkin" not in row:
                    rows.append(row)
            return rows

        def join(name):
            """What the player reads in chat in the first seconds of a join."""
            client_dir = folder / f"client-{phase}-{next(joins)}-{name}"
            start = log.stat().st_size
            with launch_client(root / "client.sh", port, name, client_dir, False) as (client, output):
                wait_for(server, log, lambda t: f"{name} joined the game" in t, 300, start)
                time.sleep(8)
                # Pumpkin also sends the joining player its own join message, which vanilla
                # broadcasts before the player is in the list: the engine's, not the mod's.
                chat = [line.split("[CHAT] ", 1)[1].strip() for line in
                        output.read_text(errors="replace").splitlines() if "[CHAT] " in line
                        and not re.search(r" (joined|left) the game$", line)]
                tags = cmd(f"data get entity {name} Tags")
            # The server sees the player leave before the next join.
            for _ in range(60):
                if f"{name} left the game" in log.read_bytes()[start:].decode(errors="replace"):
                    break
                time.sleep(0.5)
            return {"chat": chat, "tags": tags}

        for key, step in steps:
            result[f"{phase}_{key}"] = step(cmd, join)
            print(mode, phase, key, result[f"{phase}_{key}"], flush=True)
        send(server, "stop")
        server.wait(timeout=600)
    for name in FILES:
        path = folder / name
        result[f"{phase}_file_{name}"] = path.read_text() if path.exists() else None


SET = "collective config firstjoinmessage set "
COLD = [
    ("help", lambda cmd, join: cmd("collective")),
    ("show", lambda cmd, join: cmd("collective config firstjoinmessage")),
    ("first_join", lambda cmd, join: join(PLAYERS[0])),
    ("rejoin", lambda cmd, join: join(PLAYERS[0])),
    ("set_broadcast", lambda cmd, join: cmd(SET + "serverBroadcastMessage Welcome %s, %s!")),
    ("set_colour", lambda cmd, join: cmd(SET + "serverBroadcastMessageTextFormattingColourIndex 14")),
    ("set_invalid", lambda cmd, join: cmd(SET + "firstJoinMessageTextFormattingColourIndex 99")),
    ("get", lambda cmd, join: cmd("collective config firstjoinmessage get serverBroadcastMessage")),
    ("second_player", lambda cmd, join: join(PLAYERS[1])),
]
WARM = [
    ("third_player", lambda cmd, join: join(PLAYERS[2])),
    ("first_rejoin", lambda cmd, join: join(PLAYERS[0])),
    ("show", lambda cmd, join: cmd("collective config firstjoinmessage")),
]
OFF = [
    ("fourth_player", lambda cmd, join: join(PLAYERS[3])),
    ("mods", lambda cmd, join: cmd("collective config")),
    ("show", lambda cmd, join: cmd("collective config firstjoinmessage")),
]


def edited(config):
    config["firstJoinMessage"]["value"] = "Hello %s, from the file."
    config["firstJoinMessageTextFormattingColourIndex"]["value"] = "abc"
    del config["serverBroadcastMessage"]


result = {}
run("cold", result, COLD)
edit(edited)
run("warm", result, WARM)
edit(lambda config: config["Enable First Join Message"].update(value=False))
run("off", result, OFF)
(folder / "result.json").write_text(json.dumps(result, indent=1))
