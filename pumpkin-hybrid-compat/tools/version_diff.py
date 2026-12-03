"""What differs between two Minecraft releases, from Mojang's own data generator.

An instance is the release its mods are built for. The engine is one (26.3); a release is
served as its differences from it. This tool measures them from official sources only, so a
new release is a run of it, not hand work:

  version_diff.py generate <release> <dir>       the release's server JAR (checked against
                                                 Mojang's SHA-1) and its `--reports --server`
                                                 output in <dir>/gen
  version_diff.py diff <base dir> <other dir> <catalog.json>
                                                 registries, blocks and their states, items,
                                                 commands, packets and the shape of each data
                                                 folder, from the base to the other release
  version_diff.py api <base dir> <other dir> <other's Mojang mappings> <api.json>
                                                 Minecraft's classes and members by Mojang's
                                                 names: the other release's obfuscated JAR is
                                                 read through its server mappings

Run the JVM under a memory cap. Python 3, standard library.
"""
import hashlib
import io
import json
import re
import struct
import zipfile
import os
import subprocess
import sys
import urllib.request
from collections import Counter
from pathlib import Path

MANIFEST = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json"
AGENT = {"User-Agent": "pumpkin-hybrid-version-diff"}


def fetch(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers=AGENT), timeout=120) as reply:
        return reply.read()


def generate(release, folder):
    folder.mkdir(parents=True, exist_ok=True)
    jar = folder / "server.jar"
    versions = json.loads(fetch(MANIFEST))["versions"]
    entry = next(version for version in versions if version["id"] == release)
    server = json.loads(fetch(entry["url"]))["downloads"]["server"]
    if not jar.is_file() or hashlib.sha1(jar.read_bytes()).hexdigest() != server["sha1"]:
        data = fetch(server["url"])
        if hashlib.sha1(data).hexdigest() != server["sha1"]:
            sys.exit(f"{release}: SHA-1 del servidor incorrecto")
        jar.write_bytes(data)
    # The generator writes logs and caches into its working folder.
    work = folder / "run"
    work.mkdir(exist_ok=True)
    java = os.environ.get("JAVA", "java")
    subprocess.run([java, "-Xmx2g", "-DbundlerMainClass=net.minecraft.data.Main", "-jar",
                    str(jar.resolve()), "--reports", "--server", "--output",
                    str((folder / "gen").resolve())], cwd=work, check=True)


def load(path):
    return json.loads(path.read_text()) if path.is_file() else None


def registries(base, other):
    a = load(base / "gen/reports/registries.json")
    b = load(other / "gen/reports/registries.json")
    out = {}
    for name in sorted(set(a) | set(b)):
        old = set(a.get(name, {}).get("entries", {}))
        new = set(b.get(name, {}).get("entries", {}))
        if old != new or name not in a or name not in b:
            out[name] = {
                "only_base": sorted(old - new) if name in a else None,
                "only_other": sorted(new - old) if name in b else None,
                "common": len(old & new),
            }
    return out


def blocks(base, other):
    a = load(base / "gen/reports/blocks.json")
    b = load(other / "gen/reports/blocks.json")
    changed = {}
    for name in sorted(set(a) & set(b)):
        old, new = a[name].get("properties", {}), b[name].get("properties", {})
        if old != new:
            changed[name] = {
                key: {"base": old.get(key), "other": new.get(key)}
                for key in sorted(set(old) | set(new))
                if old.get(key) != new.get(key)
            }
    states = lambda report: sum(len(block["states"]) for block in report.values())
    return {
        "only_base": sorted(set(a) - set(b)),
        "only_other": sorted(set(b) - set(a)),
        "properties_changed": changed,
        "states": {"base": states(a), "other": states(b)},
    }


def commands(base, other):
    a = load(base / "gen/reports/commands.json")["children"]
    b = load(other / "gen/reports/commands.json")["children"]
    return {"only_base": sorted(set(a) - set(b)), "only_other": sorted(set(b) - set(a))}


def packets(base, other):
    a = load(base / "gen/reports/packets.json")
    b = load(other / "gen/reports/packets.json")
    out = {}
    for phase in sorted(set(a) | set(b)):
        for side in ("clientbound", "serverbound"):
            old = set(a.get(phase, {}).get(side, {}))
            new = set(b.get(phase, {}).get(side, {}))
            if old != new:
                out[f"{phase}/{side}"] = {"only_base": sorted(old - new), "only_other": sorted(new - old)}
    return out


# Objects whose keys are names the file chooses (criteria, a recipe's pattern keys, variants)
# rather than fields of the format.
FREE_KEYS = ("criteria", "key", "variants", "textures")


def field(key, parent):
    """A format field, or `*` for a key the file names (`minecraft:...`, `#`, `has_stone`)."""
    if parent.rsplit(".", 1)[-1] in FREE_KEYS or ":" in key or not key.replace("_", "").isalpha() or not key.islower():
        return "*"
    return key


def shape(value, prefix, paths):
    """The key paths of a JSON value; list items share one `[]` path."""
    if isinstance(value, dict):
        for key, item in value.items():
            path = f"{prefix}.{field(key, prefix)}"
            paths.add(path)
            shape(item, path, paths)
    elif isinstance(value, list):
        for item in value:
            shape(item, prefix + "[]", paths)


def folder_of(path):
    # data/<namespace>/<folder>[/<registry> for worldgen and tags]/...
    parts = path.parts
    depth = 4 if parts[2] in ("worldgen", "tags") else 3
    return "/".join(parts[2:depth])


def data(base, other):
    def scan(root):
        files, shapes = {}, {}
        for path in sorted((root / "gen/data").rglob("*.json")):
            relative = path.relative_to(root / "gen")
            folder = folder_of(relative)
            files.setdefault(folder, set()).add(str(relative))
            paths = set()
            shape(json.loads(path.read_text()), "", paths)
            shapes.setdefault(folder, Counter()).update(paths)
        return files, shapes

    (files_a, shapes_a), (files_b, shapes_b) = scan(base), scan(other)
    out = {}
    for folder in sorted(set(files_a) | set(files_b)):
        a, b = files_a.get(folder, set()), files_b.get(folder, set())
        keys_a, keys_b = set(shapes_a.get(folder, ())), set(shapes_b.get(folder, ()))
        entry = {
            "files": {"base": len(a), "other": len(b), "common": len(a & b)},
            "keys_only_base": sorted(keys_a - keys_b),
            "keys_only_other": sorted(keys_b - keys_a),
        }
        if a != b or keys_a != keys_b:
            out[folder] = entry
    return out


def items(base, other):
    a = load(base / "gen/reports/registries.json")["minecraft:item"]["entries"]
    b = load(other / "gen/reports/registries.json")["minecraft:item"]["entries"]
    return {"only_base": sorted(set(a) - set(b)), "only_other": sorted(set(b) - set(a))}


def diff(base, other, catalog):
    result = {
        "base": str(base),
        "other": str(other),
        "registries": registries(base, other),
        "blocks": blocks(base, other),
        "items": items(base, other),
        "commands": commands(base, other),
        "packets": packets(base, other),
        "data": data(base, other),
    }
    catalog.write_text(json.dumps(result, indent=1, ensure_ascii=False))
    r, bl, it, d = result["registries"], result["blocks"], result["items"], result["data"]
    only_other = sum(entry["only_base"] is None for entry in r.values())
    only_base = sum(entry["only_other"] is None for entry in r.values())
    print(f"registros con entradas distintas: {len(r)}; solo en la base: {only_base}, solo en la otra: {only_other}")
    print(f"bloques: {len(bl['only_base'])} solo en la base, {len(bl['only_other'])} solo en la otra, "
          f"{len(bl['properties_changed'])} con propiedades distintas; estados {bl['states']}")
    print(f"ítems: {len(it['only_base'])} solo en la base, {len(it['only_other'])} solo en la otra")
    print(f"comandos: {len(result['commands']['only_base'])} solo en la base, "
          f"{len(result['commands']['only_other'])} solo en la otra")
    print(f"paquetes: {len(result['packets'])} grupos distintos")
    print("carpetas de datos con formato o archivos distintos:")
    for folder, entry in d.items():
        print(f"  {folder}: archivos {entry['files']}, claves solo base {len(entry['keys_only_base'])}, "
              f"solo otra {len(entry['keys_only_other'])}")


def server_classes(folder):
    """The classes of the server JAR inside the release's bundler JAR."""
    bundler = zipfile.ZipFile(folder / "server.jar")
    inner = next(name for name in bundler.namelist()
                 if name.startswith("META-INF/versions/") and name.endswith(".jar"))
    jar = zipfile.ZipFile(io.BytesIO(bundler.read(inner)))
    for name in jar.namelist():
        if name.endswith(".class") and not name.startswith("META-INF/"):
            yield jar.read(name)


def members_of(data):
    """A class file's name and its fields and methods as `name descriptor`."""
    count = struct.unpack(">H", data[8:10])[0]
    pool, index, at = [None] * count, 1, 10
    sizes = {7: 2, 8: 2, 16: 2, 19: 2, 20: 2, 15: 3, 3: 4, 4: 4, 9: 4, 10: 4, 11: 4, 12: 4, 17: 4, 18: 4, 5: 8, 6: 8}
    while index < count:
        tag = data[at]
        if tag == 1:
            length = struct.unpack(">H", data[at + 1:at + 3])[0]
            pool[index] = data[at + 3:at + 3 + length].decode("utf-8", "replace")
            at += 3 + length
        else:
            if tag == 7:
                pool[index] = ("class", struct.unpack(">H", data[at + 1:at + 3])[0])
            at += 1 + sizes[tag]
            index += 1 if tag in (5, 6) else 0
        index += 1
    u16 = lambda offset: struct.unpack(">H", data[offset:offset + 2])[0]
    this = pool[pool[u16(at + 2)][1]]
    at += 6  # access flags, this class, super class
    at += 2 + 2 * u16(at)  # interfaces
    found = []
    for _ in ("fields", "methods"):
        count = u16(at)
        at += 2
        for _ in range(count):
            found.append(f"{pool[u16(at + 2)]} {pool[u16(at + 4)]}")
            attributes = u16(at + 6)
            at += 8
            for _ in range(attributes):
                at += 6 + struct.unpack(">I", data[at + 2:at + 6])[0]
    return this, found


def mojang_names(mappings):
    """Obfuscated class to Mojang's, and (obfuscated class, member) to Mojang's member."""
    classes, members, current = {}, {}, None
    for line in mappings.read_text().splitlines():
        if line.startswith("#"):
            continue
        if not line.startswith(" "):
            named, obf = re.match(r"(\S+) -> (\S+):", line).groups()
            current = obf.replace(".", "/")
            classes[current] = named.replace(".", "/")
        else:
            named, obf = line.strip().rsplit(" -> ", 1)
            name = named.split("(")[0].split()[-1]
            members.setdefault((current, obf), set()).add(name)
    return classes, members


def api(base, other, mappings, out):
    def table(folder, rename):
        result = {}
        for data in server_classes(folder):
            this, found = members_of(data)
            name, members = rename(this, found)
            if name.startswith("net/minecraft/") or name.startswith("com/mojang/"):
                result[name] = members
        return result

    base_api = table(base, lambda this, found: (this, {member.split()[0] for member in found}))
    classes, member_names = mojang_names(mappings)

    def rename(this, found):
        names = set()
        for member in found:
            obf = member.split()[0]
            names.update(member_names.get((this, obf), {obf}))
        return classes.get(this, this), names

    other_api = table(other, rename)
    only_base = sorted(set(base_api) - set(other_api))
    only_other = sorted(set(other_api) - set(base_api))
    changed = {}
    for name in sorted(set(base_api) & set(other_api)):
        gone, new = sorted(other_api[name] - base_api[name]), sorted(base_api[name] - other_api[name])
        if gone or new:
            changed[name] = {"only_other": gone, "only_base": new}
    common = len(set(base_api) & set(other_api))
    # A class moved to another package keeps its simple name: the candidate with most members
    # in common, when it shares at least half of the old one's.
    by_simple = {}
    for name in only_base:
        by_simple.setdefault(name.rsplit("/", 1)[-1], []).append(name)
    moved = {}
    for name in only_other:
        candidates = by_simple.get(name.rsplit("/", 1)[-1], [])
        scored = [(len(other_api[name] & base_api[candidate]), candidate) for candidate in candidates]
        if scored and (best := max(scored))[0] * 2 >= len(other_api[name]):
            moved[name] = best[1]
    out.write_text(json.dumps({"only_base": only_base, "only_other": only_other, "moved": moved,
                               "members_changed": changed}, indent=1))
    print(f"clases movidas de paquete (mismo nombre): {len(moved)}")
    print(f"clases: {len(base_api)} en la base, {len(other_api)} en la otra, {common} comunes "
          f"({len(changed)} con miembros distintos); {len(only_other)} solo en la otra, {len(only_base)} solo en la base")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["generate", release, folder]:
            generate(release, Path(folder))
        case ["diff", base, other, catalog]:
            diff(Path(base), Path(other), Path(catalog))
        case ["api", base, other, mappings, out]:
            api(Path(base), Path(other), Path(mappings), Path(out))
        case _:
            sys.exit(__doc__)
