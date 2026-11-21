"""Exercise a published Filament entity's simulation and persistence in native Pumpkin."""

import argparse
from pathlib import Path
import shutil
import time
from zipfile import ZIP_DEFLATED, ZipFile

from dimension_mods import WORKSPACE, checksum
from join_play_time import download_artifact
from tin_networks import free_port, launch, response, wait_for


ENTITY = "backrooms:basic_dunk"
SELECTOR = f"@e[type={ENTITY},tag=dunk_probe,limit=1]"
ATTRIBUTES = {"max_health": 10.0, "follow_range": 25.0, "movement_speed": 0.2, "attack_damage": 5.0}
RESOURCES = (
    "data/backrooms/filament/entity/basic_dunk.json",
    "data/backrooms/filament/model/basic_dunk.ajblueprint",
    "assets/backrooms/textures/item/entity/basic_dunk.png",
)


def artifact(lock, role, supplied, work):
    if supplied is None:
        return download_artifact(lock, role, work)
    _, _, digest, _ = next(
        line.split() for line in (WORKSPACE / lock).read_text().splitlines()
        if line.startswith(f"{role} ")
    )
    checksum(supplied, digest)
    return supplied


def exercise(launcher, host, folder):
    command = [launcher, "run-content-aot", folder, host, str(free_port())]
    saved_uuid = None
    for phase in ("cold", "warm"):
        log = folder / f"{phase}.log"
        if phase == "warm":
            command = ["/usr/bin/env", "PATH=", *command]
        with launch(command, folder, log) as server:
            wait_for(server, log, lambda text: "FABRIC_EXPERIMENT_READY" in text, 90)
            maps = Path(f"/proc/{server.pid}/maps").read_text()
            cache = "compilado" if phase == "cold" else "reutilizado"
            if ("libjvm" in maps or "libjli" in maps or "/module.so" not in maps
                    or not any(f"Módulo AOT {cache}" in line and "(SimpleJoinMessages)" in line
                               for line in log.read_text().splitlines())):
                raise RuntimeError(f"Expected a native Bukkit module without Java. Log: {log}")

            def cmd(line, pattern):
                return response(server, log, line, pattern)

            cmd("forceload add 8 8", r"Marked|already marked|No chunks")
            until = time.monotonic() + 25
            while cmd("execute if loaded 8 201 8", r"Test (passed|failed)")[1] != "passed":
                if time.monotonic() >= until:
                    raise RuntimeError(f"Chunk never became active. Log: {log}")
                time.sleep(.25)
            if phase == "cold":
                cmd("setblock 8 200 8 minecraft:stone", r"Changed|already")
                cmd(
                    f'summon {ENTITY} 8.5 201 8.5 '
                    '{NoAI:1b,PersistenceRequired:1b,Tags:["dunk_probe"]}',
                    r"Summoned",
                )
            cmd("execute if entity " + SELECTOR, r"Test passed\. Count: 1")
            cmd("execute unless entity @e[type=minecraft:block_display,tag=dunk_probe]", r"Test passed")
            for attribute, expected in ATTRIBUTES.items():
                actual = float(cmd(f"attribute {SELECTOR} minecraft:{attribute} base get",
                                   r"(?i)base value[^\r\n]* is ([\d.]+)")[1])
                if abs(actual - expected) > 1e-6:
                    raise RuntimeError(f"{attribute}: expected {expected}, got {actual}. Log: {log}")
            cmd(f"data get entity {SELECTOR} Health", r"entity data: 10(?:\.0)?f")
            cmd(f"data get entity {SELECTOR} NoAI", r"entity data: 1b")
            uuid = cmd(f"data get entity {SELECTOR} UUID", r"(\[I;[^\]]+\])")[1]
            if saved_uuid is not None and uuid != saved_uuid:
                raise RuntimeError(f"Expected the same UUID after restarting. Log: {log}")
            saved_uuid = uuid
            cmd("save-all flush", r"Saved")
            print(phase, uuid, ATTRIBUTES, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("launcher", "host", "work"):
        parser.add_argument(f"--{option}", type=lambda path: Path(path).resolve(), required=True)
    for option in ("aria-jar", "plugin-jar"):
        parser.add_argument(f"--{option}", type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    args.work.mkdir()
    source = artifact("worldgen-artifacts.lock", "aria-backrooms", args.aria_jar, args.work)
    plugin = artifact("content-artifacts.lock", "simple-join-messages", args.plugin_jar, args.work)

    native = args.work / "pumpkin"
    (native / "mods").mkdir(parents=True)
    (native / "plugins").mkdir()
    with ZipFile(source) as original, ZipFile(native / "mods" / "renamed.jar", "x", ZIP_DEFLATED) as probe:
        for path in RESOURCES:
            probe.writestr(path, original.read(path))
        probe.writestr("fabric.mod.json", '{"schemaVersion":1,"id":"entity_probe","version":"1.0"}')
    shutil.copy2(plugin, native / "plugins")
    exercise(args.launcher, args.host, native)


if __name__ == "__main__":
    main()
