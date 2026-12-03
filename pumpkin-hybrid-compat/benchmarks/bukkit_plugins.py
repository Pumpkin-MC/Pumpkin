"""Bukkit, Spigot and Paper plugins with a real Fabric 26.3 client: Paper 26.3 build 205 vs
Pumpkin, which runs the plugins compiled whole.

bukkit_plugins.py paper|pumpkin|compare <trial> <.local> <scenario>; env PLUGINS (a folder of
plugin JARs), PAPER (Paper's server folder, with `libraries`, `versions` and `cache`), PAPER_JAR
(Paper's launcher JAR),
HOST_BIN, COMPAT_BIN; EXTRA_MODS (a folder of Fabric mods Pumpkin runs beside the plugins) and
TAG (a suffix of the run's folder, `pumpkin<TAG>-<scenario>`, which `compare` reads). The trial
holds client.sh and fet-probe.jar
(tests/fixtures/fet-client-probe). A scenario is a list of boots; each boot runs its steps with
the player connected:
- ("as", line): the player sends the command; the result is the chat lines it got. ("as~", line)
  writes each number in them as `#`, for a time left that depends on the clock.
- ("say", text): the player sends it to the chat; the result is the chat lines it got.
- ("console", line): the console runs it.
- ("pos",): the player's position and rotation, read with `data get`; ("posxz",) only x and z
  as blocks, for a player who may still fall.
- ("joined",): the chat lines the player got from joining until the first step.
- ("sleep", seconds).
After the last boot the result also has the text of the files the plugins wrote.

With VANILLA=<version> (Pumpkin only) the client is the trial's vanilla.sh, a vanilla client of
that version (an instance of 1.21.1 mods admits only 1.21.1 clients). It types each line into its
chat through XTEST on its Xvfb display, and the result is the chat text without styles, which a
vanilla client does not log; TEXT=1 makes `compare` drop the Paper probe's styles too.
"""
from pathlib import Path
import json, math, os, re, shutil, sys, time
from idle import ANSI, send, wait_for
from tin_networks import launch, launch_client, response, free_port

PLAYER = "PumpkinBench"
VANILLA = os.environ.get("VANILLA")
# The Paper probe's style marks, as `[red]`, `[dark_aqua,bold]` or `[#00FF00]`, and the legacy
# `§` codes a vanilla client logs.
STYLE = re.compile(r"\[(?:[a-z_]+|#[0-9A-F]{6})(?:,[a-z_]+)*\]|§x(?:§[0-9a-f]){6}|§[0-9a-fk-or]")


def type_line(display, line):
    """Opens the chat of the client on `display`, types `line` and sends it."""
    from Xlib import XK, X, display as xdisplay
    from Xlib.ext import xtest

    screen = xdisplay.Display(display)
    root = screen.screen().root
    # No window manager: keys go to the window under the pointer.
    xtest.fake_input(screen, X.MotionNotify, x=320, y=240, root=root)
    shift = screen.keysym_to_keycode(XK.XK_Shift_L)

    def key(keysym):
        code = screen.keysym_to_keycode(keysym)
        shifted = screen.keycode_to_keysym(code, 0) != keysym
        if shifted:
            xtest.fake_input(screen, X.KeyPress, shift)
        xtest.fake_input(screen, X.KeyPress, code)
        xtest.fake_input(screen, X.KeyRelease, code)
        if shifted:
            xtest.fake_input(screen, X.KeyRelease, shift)
        screen.sync()
        time.sleep(0.03)

    key(XK.XK_t)
    time.sleep(0.8)
    for char in line:
        # Printable ASCII keysyms are their character codes.
        key(ord(char))
    key(XK.XK_Return)
    screen.close()
SCENARIOS = {
    # Pumpkin only: a WASM plugin of Pumpkin's API (tests/fixtures/wasm-coexistence-probe)
    # beside BetterWarps and Fabric mods. It greets the player, answers `/wasmping` and grants
    # BetterWarps' `bw.use`, which the bridge asks Pumpkin's registry for.
    "wasm": [
        [
            ("joined",),
            ("as", "wasmping"),
            ("as", "warp nowhere"),
            ("as", "setwarp here"),
        ],
    ],
    # Missing Colors 3.1.1, which depends on PuddingAPI and calls its classes: colour and
    # formatting codes in chat for operators, PuddingAPI's command.
    "colors": [
        [
            ("say", "&cHello &lthere"),
            ("console", f"op {PLAYER}"),
            ("sleep", 2),
            ("say", "&cHello &lthere"),
            ("say", "&#00ff00green &9blue"),
            ("as", "puddingapi"),
        ],
    ],
    # TPSpawn 1.3.0 (Paper API): Adventure messages, Paper's and Folia's schedulers, the world's
    # spawn, a cooldown and its bypass.
    "tpspawn": [
        [
            ("console", "setworldspawn 10 100 10"),
            ("console", f"gamemode spectator {PLAYER}"),
            ("sleep", 1),
            ("as", "spawn"),
            ("pos",),
            ("as", "spawn"),
            ("as", "spawn help"),
            ("as", "tpspawn"),
            ("console", f"op {PLAYER}"),
            ("sleep", 2),
            ("as", "tpspawn"),
            ("as", "tpspawn cooldown 30"),
            ("as", "tpspawn reload"),
            ("console", f"deop {PLAYER}"),
            ("sleep", 1),
            ("as~", "spawn"),
            ("as~", "spawn"),
        ],
        [
            ("console", f"tp {PLAYER} 30.5 120 30.5 0 0"),
            ("sleep", 2),
            ("as", "spawn"),
            ("pos",),
        ],
    ],
    # SimpleWarps 1.1: subcommands, operator-only actions from its config, sections created
    # and read back, `performCommand`.
    "simplewarps": [
        [
            ("as", "warp create home"),
            ("as", "simplewarps"),
            ("console", f"op {PLAYER}"),
            ("console", f"gamemode spectator {PLAYER}"),
            ("console", f"tp {PLAYER} 20.5 120 20.5 90 0"),
            ("sleep", 2),
            ("as", "warp create home"),
            ("console", f"tp {PLAYER} 40.5 130 40.5 0 0"),
            ("sleep", 2),
            ("as", "warp create spot"),
            ("as", "warp list"),
            ("as", "warp home"),
            ("pos",),
            ("as", "warp delete spot"),
            ("as", "warp list"),
            ("as", "warp nowhere"),
            ("as", "warp"),
            ("as", "simplewarps"),
            ("as", "simplewarps reload"),
        ],
        [
            ("console", f"tp {PLAYER} 10.5 140 10.5 0 0"),
            ("sleep", 2),
            ("as", "warp home"),
            ("pos",),
        ],
    ],
    # simplespawn 1.3 and JoinMessage 1.0: teleport on join, /spawn, a config saved with its
    # defaults, first-join and join messages.
    "spawn": [
        [
            ("joined",),
            ("posxz",),
            ("as", "simplespawn reload"),
            ("console", f"op {PLAYER}"),
            ("console", f"gamemode spectator {PLAYER}"),
            ("console", f"tp {PLAYER} 30.5 120 30.5 0 0"),
            ("sleep", 2),
            ("as", "spawn"),
            ("pos",),
            ("as", "simplespawn reload"),
            ("as", "simplespawn"),
        ],
        [
            ("joined",),
            ("pos",),
        ],
    ],
    # BetterWarps 3.1: commands with permissions and messages, warps.yml, teleports.
    "betterwarps": [
        [
            ("as", "setwarp home"),
            ("console", f"op {PLAYER}"),
            ("console", f"gamemode spectator {PLAYER}"),
            ("console", f"tp {PLAYER} 20.5 120 20.5 90 0"),
            ("sleep", 2),
            ("as", "setwarp"),
            ("as", "setwarp home"),
            ("console", f"tp {PLAYER} 40.5 130 40.5 0 0"),
            ("sleep", 2),
            ("as", "warp home"),
            ("pos",),
            ("as", "warp nowhere"),
            ("as", "setwarp spot"),
            ("as", "delwarp home"),
            ("as", "warp home"),
        ],
        [
            ("console", f"tp {PLAYER} 10.5 140 10.5 0 0"),
            ("sleep", 2),
            ("as", "warp spot"),
            ("pos",),
        ],
    ],
}

mode, root, runtime = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
scenario = sys.argv[4]
if mode == "compare":
    n = json.loads((root / f"paper-{scenario}" / "result.json").read_text())
    p = json.loads((root / f"pumpkin{os.environ.get('TAG', '')}-{scenario}" / "result.json").read_text())
    if os.environ.get("TEXT"):
        n = json.loads(STYLE.sub("", json.dumps(n, ensure_ascii=False)))
        p = json.loads(STYLE.sub("", json.dumps(p, ensure_ascii=False)))
    print(f"{sum(n[k] == p.get(k) for k in n)}/{len(n)} iguales")
    for key in n:
        if n[key] != p.get(key):
            print("DIFF", key, "|", n[key], "|", p.get(key))
    sys.exit()

folder = root / f"{mode}{os.environ.get('TAG', '') if mode == 'pumpkin' else ''}-{scenario}"
(folder / "plugins").mkdir(parents=True)
if mode == "pumpkin" and os.environ.get("EXTRA_MODS"):
    (folder / "mods").mkdir()
    for jar in sorted(Path(os.environ["EXTRA_MODS"]).glob("*.jar")):
        shutil.copy2(jar, folder / "mods")
for jar in sorted(Path(os.environ["PLUGINS"]).glob("*.jar")):
    shutil.copy2(jar, folder / "plugins")
# Pumpkin's own WASM plugins only run on Pumpkin.
if mode == "pumpkin":
    for wasm in sorted(Path(os.environ["PLUGINS"]).glob("*.wasm")):
        shutil.copy2(wasm, folder / "plugins")
port = free_port()
if mode == "paper":
    paper = Path(os.environ["PAPER"])
    for entry in ("libraries", "versions", "cache"):
        (folder / entry).symlink_to(paper / entry)
    (folder / "eula.txt").write_text("eula=true\n")
    command = [str(runtime / "java25/bin/java"), "-Xmx2G", "-Dterminal.ansi=false", "-jar",
               os.environ["PAPER_JAR"], "--nogui"]
else:
    # Creative, as Paper's `gamemode`: a player teleported up does not die falling.
    (folder / "pumpkin.toml").write_text('seed = "20261119"\ndefault_gamemode = "Creative"\n'
                                         + os.environ.get("PUMPKIN_TOML", ""))
    command = [os.environ["COMPAT_BIN"], "run-content-aot", folder, os.environ["HOST_BIN"], str(port)]
(folder / "server.properties").write_text(
    f"server-port={port}\nonline-mode=false\ndifficulty=peaceful\nspawn-protection=0\n"
    "level-seed=20261119\nmax-tick-time=-1\npause-when-empty-seconds=-1\nwhite-list=false\ngamemode=creative\n"
    "enforce-whitelist=false\n")

result = {}
for boot, steps in enumerate(SCENARIOS[scenario]):
    log = folder / f"boot{boot}.log"
    with launch(command, folder, log) as server:
        if mode == "paper":
            wait_for(server, log, lambda r: "Done (" in r and "For help, type" in r, 300)
        else:
            wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
        client_dir = folder / f"client{boot}"
        if VANILLA:
            os.environ["VERSION"] = VANILLA
        with launch_client(root / ("vanilla.sh" if VANILLA else "client.sh"), port, PLAYER,
                           client_dir, False) as (client, output):
            if VANILLA:
                # A plugin may replace the join message: ask the server.
                deadline = time.time() + 300
                while PLAYER not in response(server, log, "list", r"online:(.*)", 30).group(1):
                    if time.time() > deadline:
                        raise RuntimeError(f"{PLAYER} no entró. Log: {log}")
                    time.sleep(2)
                time.sleep(8)
                chat = r"\[CHAT\] (.*)"
            else:
                wait_for(client, output, lambda t: "FET_READY" in t, 300)
                time.sleep(6)
                chat = r"FET_CHAT (.*)"
            joined = re.findall(chat, output.read_bytes().decode(errors="replace"))
            for at, step in enumerate(steps):
                key = f"{boot}.{at:02} {' '.join(map(str, step))}"
                if step[0] in ("as", "as~", "say"):
                    offset = output.stat().st_size
                    kind = "chat" if step[0] == "say" else "command"
                    if VANILLA:
                        line = step[1] if kind == "chat" else "/" + step[1]
                        type_line(":" + (client_dir / "display.txt").read_text().strip(), line)
                    else:
                        (client_dir / "game/fet.action").write_text(f"{kind} {step[1]}")
                        wait_for(client, output, lambda t: "FET_SENT" in t, 60, offset)
                    time.sleep(2.5)
                    text = output.read_bytes()[offset:].decode(errors="replace")
                    result[key] = re.findall(chat, text)
                    if step[0] == "as~":
                        result[key] = [re.sub(r"\d+", "#", line) for line in result[key]]
                elif step[0] == "console":
                    send(server, step[1])
                elif step[0] == "joined":
                    result[key] = joined
                elif step[0] == "posxz":
                    found = response(server, log, f"data get entity {PLAYER} Pos",
                                     r"entity data: \[([^\]]*)\]", 30)
                    values = ANSI.sub("", found.group(1)).split(",")
                    result[key] = [math.floor(float(values[i].strip().rstrip("d"))) for i in (0, 2)]
                elif step[0] == "sleep":
                    time.sleep(step[1])
                elif step[0] == "pos":
                    found = response(server, log, f"data get entity {PLAYER} Pos",
                                     r"entity data: \[([^\]]*)\]", 30)
                    turn = response(server, log, f"data get entity {PLAYER} Rotation",
                                    r"entity data: \[([^\]]*)\]", 30)
                    result[key] = [round(float(value.strip().rstrip("df")), 2) for value in
                                   ANSI.sub("", found.group(1) + "," + turn.group(1)).split(",")]
        time.sleep(2)
        send(server, "stop")
        server.wait(timeout=300)

result["files"] = {
    str(path.relative_to(folder)): path.read_text(errors="replace")
    for path in sorted((folder / "plugins").rglob("*"))
    if path.is_file() and path.suffix in (".yml", ".yaml", ".json", ".txt")
    and len(path.relative_to(folder / "plugins").parts) > 1
    and path.relative_to(folder / "plugins").parts[0] not in ("bStats", "spark", ".paper-remapped")
}
print(mode, json.dumps(result, indent=1), flush=True)
(folder / "result.json").write_text(json.dumps(result, indent=1))
