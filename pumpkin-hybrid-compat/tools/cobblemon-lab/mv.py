"""Join a vanilla instance with the multiversion WASM plugin from real clients.

usage: mv.py <trial dir> <version>...   env: COMPAT_BIN HOST_BIN WASM (empty = no plugin)
For each client version: join, receive a chat line, see a block placed next to it, leave.
"""
import json, os, re, shutil, subprocess, sys, time
from pathlib import Path
sys.path.insert(0, "@BASE@/Pumpkin-Hybrid/pumpkin-hybrid-compat/benchmarks")
from idle import send, wait_for
from tin_networks import launch, launch_client, free_port

trial, versions = Path(sys.argv[1]), sys.argv[2:]
here = Path(__file__).resolve().parent
folder = trial / "pumpkin"
shutil.rmtree(folder, ignore_errors=True)
(folder / "mods").mkdir(parents=True)
(folder / "plugins").mkdir()
for jar in sorted(Path(os.environ["MODS"]).glob("*.jar")) if os.environ.get("MODS") else []:
    shutil.copy2(jar, folder / "mods")
if os.environ.get("WASM"):
    shutil.copy2(os.environ["WASM"], folder / "plugins")
(folder / "pumpkin.toml").write_text('seed = "20261119"\n' + os.environ.get("PUMPKIN_TOML", ""))
port = free_port()
log = folder / "server.log"
results = {}
with launch([os.environ["COMPAT_BIN"], "run-content-aot", str(folder), os.environ["HOST_BIN"], str(port)], folder, log) as server:
    wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    for n, version in enumerate(versions):
        name = f"mv{n}"
        start = log.stat().st_size
        cdir = trial / f"client-{version}"
        shutil.rmtree(cdir, ignore_errors=True)
        os.environ["VERSION"] = version
        with launch_client(str(here / "client.sh"), port, name, cdir, False) as (client, clog):
            r = {"joined": False, "chat": False, "block": None, "kicked": None}
            try:
                wait_for(server, log, lambda t: f"{name} joined" in t or ("registry sync" in t) or ("disconnect" in t.lower() and name in t), int(os.environ.get("JOIN_WAIT", "300")), start)
            except Exception as error:
                r["error"] = str(error)
            text = log.read_bytes()[start:].decode(errors="replace")
            r["joined"] = f"{name} joined" in text
            if r["joined"]:
                time.sleep(15)
                send(server, f"say MVCHAT-{version}")
                send(server, f"execute at {name} run setblock ~1 ~ ~ minecraft:gold_block")
                send(server, f"execute at {name} if block ~1 ~ ~ minecraft:gold_block run say MVBLOCK-{version}")
                for command in filter(None, os.environ.get("CMDS", "").split(";")):
                    send(server, command)
                time.sleep(10)
                ctext = clog.read_text(errors="replace")
                r["extra"] = [l.strip()[-80:] for l in ctext.splitlines() if os.environ.get("EXPECT") and os.environ["EXPECT"] in l][:3]
                r["chat"] = f"MVCHAT-{version}" in ctext
                r["block"] = f"MVBLOCK-{version}" in ctext
            ctext = clog.read_text(errors="replace")
            m = re.search(r"(Disconnected|disconnect|Connection lost|Kicked)[^\n]*", ctext)
            r["kicked"] = m.group(0)[:300] if m else None
            stext = log.read_bytes()[start:].decode(errors="replace")
            r["refused"] = next((l.strip()[:300] for l in (stext + ctext).splitlines() if re.search(r"registry sync|[Kk]ick|Disconnect|disconnect", l)), None)
            r["client_errors"] = [l[:200] for l in ctext.splitlines() if "ERROR" in l][:5]
            results[version] = r
            print(version, json.dumps(r), flush=True)
(trial / ("result%s.json" % os.environ.get("SUFFIX", ""))).write_text(json.dumps(results, indent=1))
