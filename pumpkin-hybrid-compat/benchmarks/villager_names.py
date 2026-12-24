"""Villager Names (Serilum, NeoForge) with the pinned Collective: a NeoForge 26.3.0.113 server vs Pumpkin.

villager_names.py neoforge|forge|pumpkin|compare <trial> <.local>; env MODS (Collective and Villager
Names), NEOFORGE (an installed NeoForge server), HOST_BIN, COMPAT_BIN. The console summons a
villager, a wandering trader and a pig, and a villager with a name of its own; then runs
`/villagernames`. Names are random: the result keeps whether each mob got one from Collective's
name lists, not the name. Also the config files the mods write.
"""
from pathlib import Path
import hashlib, json, os, re, shutil, sys, time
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
with launch(command, folder, log) as server:
    if mode in ("neoforge", "forge"):
        wait_for(server, log, lambda r: "Done (" in r and "For help, type" in r, 300)
    else:
        wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    cmd = lambda line, pattern: ANSI.sub("", response(server, log, line, pattern, 60).group(0)).strip()
    time.sleep(5)
    names_file = folder / "config/serilum/collective/entity_names.json"
    lists = json.loads(names_file.read_text()) if names_file.exists() else {}
    known = set(lists.get("female_names", [])) | set(lists.get("male_names", []))
    # The whole area: vanilla keeps the neighbours of a forced chunk loaded, Pumpkin does not.
    send(server, "forceload add -3 -3 9 3")
    time.sleep(5)
    cmd("fill -3 99 -3 9 99 3 minecraft:glass", r"[Ff]illed[^\r\n]*")
    mobs = {"villager": "villager", "trader": "wandering_trader", "pig": "pig", "named": "villager"}
    for x, (tag, kind) in enumerate(mobs.items()):
        extra = ',CustomName:"Pumpkin Bench"' if tag == "named" else ""
        cmd(f'summon minecraft:{kind} {2 * x} 100 0 {{NoAI:1b,Tags:["vn_{tag}"]{extra}}}',
            r"(Summoned|Unable|cannot)[^\r\n]*")
    time.sleep(3)

    def name_of(tag):
        line = cmd(f"data get entity @e[tag=vn_{tag},limit=1] CustomName", r"(has the following|Found no|No entity)[^\r\n]*")
        found = re.search(r'entity data: "(.*)"$', line) or re.search(r"entity data: (.*)$", line)
        if not found:
            return "unnamed" if "Found no" in line else line
        name = found[1]
        return "listed" if name in known else name

    result["names"] = {tag: name_of(tag) for tag in mobs}
    result["usage"] = cmd("villagernames", r"(Villager Names Commands Usage|Unknown command)[^\r\n]*")
    result["unname"] = cmd("villagernames unname", r"[^\r\n:]*(have been removed|Unknown command)[^\r\n]*")
    result["after unname"] = {tag: name_of(tag) for tag in ("villager", "named")}
    result["name"] = cmd("villagernames name", r"[^\r\n:]*(have been named|Unknown command)[^\r\n]*")
    result["after name"] = {tag: name_of(tag) for tag in ("villager", "trader")}
    send(server, "forceload remove all")
    time.sleep(2)
    send(server, "stop")
    server.wait(timeout=600)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()[:16] if path.exists() else None


result["lists"] = {key: len(value) for key, value in lists.items()}
result["files"] = {
    str(path.relative_to(folder)): digest(path)
    for path in sorted((folder / "config").rglob("*"))
    if path.is_file() and ("collective" in str(path) or "villagernames" in str(path))
}
print(mode, json.dumps(result, indent=1), flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
