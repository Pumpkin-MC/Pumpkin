"""A 1.21.1 (protocol 767) client with Fabric API and Cobblemon, at protocol level: joins, syncs
registries, runs commands and reports what it is sent. bot.py PORT SECONDS [/command ...]
Actions beside commands: !throw [n] (uses the held item at the n-th Pokémon), !use (at nothing),
!battle [n], !move [n] (the n-th move of the last request), !out SLOT, !interact [n], !hit [n], !slot N."""
import math, json, socket, struct, subprocess, sys, time, uuid, zlib, collections, os
L = "@LOCAL@"
P = json.load(open(L + "/claude-versions/1.21.1/gen/reports/packets.json"))
ids = {(phase, side, name[10:]): v["protocol_id"] for phase, sides in P.items() for side, names in sides.items() for name, v in names.items()}
names = {(phase, side, i): n for (phase, side, n), i in ids.items()}
SYNC, DONE = "fabric:registry/sync/direct", "fabric:registry/sync/complete"

def varint(n):
    n &= 0xFFFFFFFF; out = b""
    while True:
        b = n & 0x7F; n >>= 7; out += bytes([b | (0x80 if n else 0)])
        if not n: return out
def string(t): t = t.encode(); return varint(len(t)) + t

class Buf:
    def __init__(self, data): self.d, self.p = data, 0
    def take(self, n):
        if self.p + n > len(self.d): raise EOFError(f"{n} bytes at {self.p} of {len(self.d)}")
        self.p += n; return self.d[self.p - n:self.p]
    def u8(self): return self.take(1)[0]
    def varint(self):
        n = s = 0
        while True:
            b = self.u8(); n |= (b & 0x7F) << s; s += 7
            if not b & 0x80: return n - (1 << 32) if n >> 31 & 1 and s >= 35 else n
    def string(self): return self.take(self.varint()).decode()
    def fmt(self, f): return struct.unpack(">" + f, self.take(struct.calcsize(">" + f)))
    def rest(self): return self.take(len(self.d) - self.p)
    def nbt(self, kind=None):
        """Skips a tag, nameless as on the wire, and gives its bytes."""
        start = self.p; kind = self.u8() if kind is None else kind; size = lambda: self.fmt("i")[0]
        if kind == 10:
            while (k := self.u8()): self.take(self.fmt("H")[0]); self.nbt(k)
        elif kind == 9:
            k = self.u8()
            for _ in range(size()): self.nbt(k)
        elif kind == 8: self.take(self.fmt("H")[0])
        elif kind in (7, 11, 12): self.take(size() * {7: 1, 11: 4, 12: 8}[kind])
        elif kind: self.take({1: 1, 2: 2, 3: 4, 4: 8, 5: 4, 6: 8}[kind])
        return self.d[start:self.p]

class Client:
    def __init__(self, port, name="Bot"):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=60); self.raw = b""; self.placed = []
        self.threshold, self.phase, self.name = None, "login", name
        self.registries, self.sync = {}, b""; self.seen = collections.Counter(); self.channels = collections.Counter()
        self.payloads, self.log, self.entities, self.where, self.uuids = [], [], {}, {}, {}
        self.window = 0; self.state = 0
        self.kinds = []; self.box = []; self.inside = {}; self.goal, self.hits, self.pos = None, 0, (1e9, 0, 1e9)
        self.mons, self.party, self.told, self.moves, self.battle, self.seq, self.yaw, self.pitch = [], [], set(), [], b"", 0, 0.0, 0.0
        self.out(0, varint(767) + string("127.0.0.1") + struct.pack(">H", port) + varint(2))
        self.out(0, string(name) + uuid.uuid3(uuid.NAMESPACE_OID, name).bytes)
    def out(self, pid, body):
        data = varint(pid) + body
        if self.threshold is not None:
            data = varint(len(data)) + zlib.compress(data) if len(data) >= self.threshold else b"\0" + data
        self.s.sendall(varint(len(data)) + data)
    def send(self, name, body=b""): self.out(ids[self.phase, "serverbound", name], body)
    def payload(self, channel, data=b""): self.send("custom_payload", string(channel) + data)
    def fill(self, n):
        while len(self.raw) < n:
            b = self.s.recv(1 << 16)
            if not b: raise EOFError("conexión cerrada")
            self.raw += b
    def packet(self):
        n = s = i = 0
        while True:
            self.fill(i + 1); b = self.raw[i]; i += 1; n |= (b & 0x7F) << s; s += 7
            if not b & 0x80: break
        self.fill(i + n); data, self.raw = self.raw[i:i + n], self.raw[i + n:]
        b = Buf(data)
        if self.threshold is not None:
            size = b.varint(); data = b.rest(); b = Buf(zlib.decompress(data) if size else data)
        pid = b.varint(); name = names.get((self.phase, "clientbound", pid), hex(pid))
        self.seen[self.phase, name] += 1; return name, b
    def handle(self, name, b):
        getattr(self, f"{self.phase}_{name}", lambda b: None)(b)
    # login
    def login_login_compression(self, b): self.threshold = b.varint()
    def login_game_profile(self, b): self.send("login_acknowledged"); self.phase = "configuration"
    def login_login_disconnect(self, b): raise SystemExit("expulsado: " + b.string())
    # configuration
    def configuration_custom_payload(self, b):
        channel = b.string(); data = b.rest(); self.channels[channel] += 1
        if channel == "minecraft:register":
            assert DONE in data.decode().split("\0"), data
            self.payload("minecraft:register", "\0".join([SYNC]).encode())
        elif channel == SYNC:
            if data: self.sync += data
            else: self.read_sync(); self.payload(DONE)
    def configuration_select_known_packs(self, b): 
        self.send("client_information", string("es_es") + b"\x08" + varint(0) + b"\x01\x7f" + varint(1) + b"\x00\x01")
        self.send("select_known_packs", b.d[b.p:])
    def configuration_keep_alive(self, b): self.send("keep_alive", b.rest())
    def configuration_ping(self, b): self.send("pong", b.rest())
    def configuration_registry_data(self, b):
        key = b.string(); self.dynamic = getattr(self, "dynamic", {}); self.dynamic[key] = b.varint()
    def configuration_disconnect(self, b): raise SystemExit("expulsado: %r" % b.rest())
    def configuration_finish_configuration(self, b): self.send("finish_configuration"); self.phase = "play"
    def read_sync(self):
        b = Buf(self.sync)
        for _ in range(b.varint()):
            ns = b.string() or "minecraft"
            for _ in range(b.varint()):
                reg = self.registries.setdefault(f"{ns}:{b.string()}", {}); last = 0
                for _ in range(b.varint()):
                    n = b.string() or "minecraft"
                    for _ in range(b.varint()):
                        i = last + b.varint() - 1
                        for _ in range(b.varint()): i += 1; reg[i] = f"{n}:{b.string()}"
                        last = i
        assert not any(b.rest()), "restos"  # Fabric's own server sends its whole buffer: zeros
        json.dump(self.registries, open(os.path.dirname(os.path.abspath(__file__)) + f"/dfu/registros-{sys.argv[1]}.json", "w"))
        for key, reg in self.registries.items():
            assert sorted(reg) == list(range(len(reg))), key
            print("registro", key, len(reg), "de los mods:", sum(not n.startswith(("minecraft:", "brigadier:")) for n in reg.values()))
    # play
    def play_keep_alive(self, b): self.send("keep_alive", b.rest())
    def play_ping(self, b): self.send("pong", b.rest())
    def play_disconnect(self, b): raise SystemExit("expulsado: %r" % b.rest())
    def play_login(self, b): self.log.append("dentro"); self.eid = b.fmt("i")[0]; print("LOGIN entidad", self.eid, flush=True)
    def play_player_position(self, b):
        self.pos = b.fmt("ddd"); b.fmt("ff"); b.u8(); self.send("accept_teleportation", varint(b.varint()))
    def play_chunk_batch_finished(self, b): self.send("chunk_batch_received", struct.pack(">f", 20.0))
    def play_system_chat(self, b): print("CHAT", b.rest(), flush=True)
    def play_custom_payload(self, b):
        channel = b.string(); data = b.rest(); self.channels[channel] += 1; self.payloads.append((channel, data))
        if channel == "minecraft:register": print("canales", data.decode().split("\0"), flush=True)
        getattr(self, channel.replace("cobblemon:", "mon_"), lambda b: None)(Buf(data))
        if any(w in channel for w in ("dialog", "pastur", "npc", "trade", "teach", "tm_")): print("MOD", channel[10:], len(data), flush=True)
        if channel.startswith("cobblemon:battle"): print("COMBATE", channel[10:], len(data), data[:90] if "message" in channel else "", flush=True)
    # Cobblemon
    def mon_spawn_pokemon_entity(self, b, of="cobblemon:pokemon"):
        reg = self.registries["minecraft:entity_type"]; kind = next(varint(i) for i, n in reg.items() if n == of)
        d = b.d; end = len(d) - 6 - 1 - 3 - 24
        while d[end - len(kind):end] != kind: end -= 1
        pos = struct.unpack(">ddd", d[end:end + 24]); at = end - len(kind) - 16
        ids = d[at - 1] << 7 | d[at - 2] & 0x7F if d[at - 2] & 0x80 else d[at - 1]
        species = next((w for w in d.split(b"cobblemon:")[1:]), b"?").split(b"\0")[0][:14]
        self.where[ids] = list(pos); self.entities[ids] = of; self.uuids[ids] = d[at:at + 16]
        self.mons.append([ids, list(pos)]); self.kinds.append("npc" if of.endswith("npc") else species.decode("latin1")); print("POKEMON", len(self.mons) - 1, ids, species, [round(v, 1) for v in pos], flush=True)
    def mon_server_confirmed_scan(self, b): print("REGISTRADO", b.d[b.p:], flush=True)
    def mon_spawn_npc_entity(self, b): self.mon_spawn_pokemon_entity(b, "cobblemon:npc")
    mon_spawn_npc = mon_spawn_npc_entity
    def mon_set_pc_pokemon(self, b): at = b.d.find(b"UUID\0\0\0\4"); self.box.append(b.d[at + 8:at + 24]); print("PC", self.box[-1].hex(), flush=True)
    def mon_open_pasture(self, b): b.take(16); self.pasture = b.take(16); print("PASTO abierto, límite", b.u8(), "dentro", b.u8(), flush=True)
    def mon_dialogue_opened(self, b):
        b.take(16); who = b.string() if b.u8() else ""; b.string(); lines = [b.nbt() for _ in range(b.varint())]
        if b.u8(): b.string()
        if b.u8(): b.take(26); [b.string() for _ in range(b.varint())]
        for _ in range(b.fmt("i")[0]): b.string()
        self.input = b.take(16); kind, _, _ = b.fmt("if?"); out = []
        if b.d[b.p:] and kind == 0:
            b.u8()
            for _ in range(b.fmt("i")[0]): text = b.nbt(); out.append((b.string(), bool(b.u8())))
        print("DIÁLOGO", who, lines, "entrada", kind, out, flush=True)
    def mon_set_party_pokemon(self, b):
        at = b.d.find(b"UUID\0\0\0\4"); one = b.d[at + 8:at + 24]; self.party += [one] * (one not in self.party); print("EQUIPO", b.d[at + 8:at + 24].hex(), len(b.d), flush=True)
    def mon_play_posable_animation(self, b): self.hits += 1
    def mon_battle_initialize(self, b):
        self.battle = b.take(16); me = self.name.encode(); at = b.d.find(bytes([0, len(me)]) + me) + 2 + len(me)
        self.foe = "p1a" if b.d[at:at + 3] == b"\x02p2" else "p2a"; print("contra", self.foe, flush=True)
    # The rival (RIVAL=1) takes any challenge and always uses its first move.
    def player(self): return next(i for i, n in reversed(self.entities.items()) if n == "minecraft:player")
    def mon_battle_challenge_notification(self, b):
        if os.environ.get("RIVAL"): self.payload("cobblemon:battle_challenge_response", struct.pack(">i", self.player()) + b.take(16) + self.party[-1] + b"\1")
    def mon_battle_make_choice(self, b):
        if os.environ.get("RIVAL") and self.moves: self.action("!move 0 foe")
    def mon_battle_queue_request(self, b):
        b.u8(); self.moves = []
        for _ in range(b.u8()):
            for _ in range(b.u8()):
                m = b.string(); b.string(); pp = b.u8(), b.u8(); b.varint(); off = b.u8(); self.moves.append(m); print("  MOV", m, pp, "no" if off else "", flush=True)
        # What the server wants next: a switch for each fainted one, nothing for the others.
        self.force = []
        if not self.moves:
            try: self.force = [b.u8() for _ in range(b.u8())]; print("  RELEVO", self.force, flush=True)
            except Exception: pass
    # The bobber's big ripple is the bite: the angler reels in.
    def mon_spawn_snowstorm_entity_particle(self, b):
        if b"fishing_bobber_big_ripple" in b.d and os.environ.get("ANGLER", "1"): print("PICA", flush=True); self.action("!use")
        elif b"fish" in b.d or b"bob_splash" in b.d: print("PARTICULA", b.d[-60:], flush=True)
    def mon_spawn_snowstorm_particle(self, b): self.mon_spawn_snowstorm_entity_particle(b)
    def mon(self, args):
        # A number of the list, or the last one of a species.
        n = args[0] if args else "0"
        ids, pos = self.mons[int(n) if n.lstrip("-").isdigit() else max(i for i, k in enumerate(self.kinds) if k == n)]
        return ids, pos
    def told_id(self, b): self.told.add(b.varint())
    play_update_attributes = play_rotate_head = told_id
    def play_set_entity_data(self, b):
        if b.d[-1:] == b"\xff" and (b.d[2:4] in (b"\x13\x10", b"\x14\x10") or b.d[1:3] in (b"\x13\x10", b"\x14\x10")) and len(b.d) != getattr(self, "shoulder", 0): self.shoulder = len(b.d); print("HOMBRO", len(b.d), b"pikachu" in b.d, b.d[:12], flush=True)
        self.told_id(b)
    def moved(self, b, deltas=True):
        i = b.varint(); self.told.add(i)
        for ids, pos in self.mons:
            if i == ids: pos[:] = [p + d / 4096 for p, d in zip(pos, b.fmt("hhh"))]; break
    play_move_entity_pos = play_move_entity_pos_rot = moved
    def play_set_health(self, b):
        health, = b.fmt("f"); food = b.varint(); now = (health, food, round(b.fmt("f")[0], 2))
        if now != getattr(self, "life", None): self.life = now; print("VIDA", *now, flush=True)
    def play_container_set_slot(self, b):
        w = b.u8(); self.state = b.varint(); slot, = b.fmt("h"); count = b.varint(); item = b.varint() if count else ""
        print("HUECO", w, slot, count, self.registries.get("minecraft:item", {}).get(item, item), flush=True)
    def slot(self, b):
        count = b.varint()
        if not count: return "-"
        item = b.varint(); added, removed = b.varint(), b.varint()
        for _ in range(added):
            c = b.varint(); c = self.registries.get("minecraft:data_component_type", {}).get(c, c)
            if c != "cobblemon:tm_move": raise EOFError("componente %s" % c)
            b.nbt()
        for _ in range(removed): b.varint()
        return f"{count}x{self.registries.get('minecraft:item', {}).get(item, item)}"
    def play_update_recipes(self, b):
        """Cada receta, hasta el último byte: un formato mal escrito no llega al final."""
        items = self.registries.get("minecraft:item", {}); kinds = self.registries.get("minecraft:recipe_serializer", {})
        def stack():
            count, item, new, gone = b.varint(), b.varint(), b.varint(), b.varint(); extra = ""
            for _ in range(new):
                c = b.varint()  # 1.21.1's numbers
                if c == 13: v = "modelo %d" % b.varint()
                elif c == 32: v = "estofado %s" % [(b.varint(), b.varint()) for _ in range(b.varint())]
                elif c == 20:
                    v = "comida %d %s %d %s" % (b.varint(), *b.fmt("fBf"))
                    if b.u8(): v += " deja " + stack()
                    if b.varint(): raise ValueError("comida con efectos")
                else: raise ValueError("componente %d en %s" % (c, items.get(item, item)))
                extra += " {%s}" % v
            for _ in range(gone): b.varint()
            if extra: print("CON COMPONENTES", last, items.get(item, item), extra, flush=True)
            return "%dx%s%s" % (count, items.get(item, item), extra)
        def ingredient(): return [stack() for _ in range(b.varint())]
        def pattern(): w, h = b.varint(), b.varint(); return [ingredient() for _ in range(w * h)]
        found = collections.Counter(); last = ""
        try:
            for _ in range(b.varint()):
                last = b.string(); kind = b.varint(); kind = kinds.get(kind, kind); k = str(kind).split(":")[-1]
                last += " " + str(kind); of = str(kind).startswith("cobblemon")
                if k.startswith("crafting_special") or k == "crafting_decorated_pot": b.varint(); r = ""
                elif k.startswith("smithing"): [ingredient() for _ in range(3)]; r = stack() if k == "smithing_transform" else ""
                elif k == "stonecutting": b.string(); ingredient(); r = stack()
                elif k == "brewing_stand": b.string(); i = ingredient(); r = "%s + %s = %s" % (i, ingredient(), stack())
                elif k in ("smelting", "blasting", "smoking", "campfire_cooking"): b.string(); b.varint(); ingredient(); r = stack(); b.fmt("f"); b.varint()
                else:
                    b.string(); b.varint()
                    if of: b.string()
                    if "shapeless" in k: [ingredient() for _ in range(b.varint())]
                    else: pattern()
                    r = stack()
                    if of: [b.string() for _ in range(b.varint())]
                    elif "shaped" == k[-6:]: b.u8()
                found[str(kind)] += 1
                if found[str(kind)] == 1: print("RECETA", last, r, flush=True)
            print("RECETAS", sum(found.values()), dict(found), "sobran", len(b.rest()), flush=True)
        except Exception as e: at = b.d.find(last.split(" ")[0].encode()); print("BYTES", b.d[at:at + 420].hex(" "), flush=True); print("RECETAS MAL en", last, repr(e), dict(found), flush=True)
    def play_recipe(self, b):
        state, books = b.varint(), list(b.take(10)); known = [b.string() for _ in range(b.varint())]; new = [b.string() for _ in range(b.varint())] if state == 0 else []
        print("LIBRO", ["INIT", "ADD", "REMOVE"][state], books, len(known), [k for k in known if not k.startswith("minecraft:")][:8], "nuevas", new[:8], "sobran", len(b.rest()), flush=True)
    def play_place_ghost_recipe(self, b): print("FANTASMA", b.u8(), b.string(), flush=True)
    def play_open_screen(self, b):
        self.window, kind = b.varint(), b.varint(); self.state = 0
        print("MENU", self.window, self.registries.get("minecraft:menu", {}).get(kind, kind), b.rest(), flush=True)
    def play_container_set_content(self, b):
        w = b.u8(); self.state = b.varint(); out = []; self.inside = {}
        try:
            for i in range(b.varint()):
                one = self.slot(b)
                if one != "-": out.append(f"{i}:{one}"); self.inside[one.split("x", 1)[1]] = i
            out.append("cursor:" + self.slot(b))
        except EOFError as e: out.append(repr(e))
        print("CONTENIDO", w, *out, flush=True)
    def play_container_set_data(self, b): print("DATO", b.u8(), *b.fmt("hh"), flush=True)
    def play_container_close(self, b): print("CIERRA", b.u8(), flush=True)
    vehicle = None
    def play_set_passengers(self, b):
        i = b.varint(); riders = [b.varint() for _ in range(b.varint())]; print("PASAJEROS", i, self.entities.get(i), riders, "yo", self.eid, flush=True)
        if self.eid in riders: self.vehicle = i
        elif self.vehicle == i: self.vehicle = None
    def play_move_vehicle(self, b): print("CORRIGE", b.fmt("dddff"), flush=True)
    def play_teleport_entity(self, b):
        i = b.varint(); self.told.add(i)
        if i in self.where: self.where[i] = list(b.fmt("ddd")); return self.mons and [m[1].__setitem__(slice(None), self.where[i]) for m in self.mons if m[0] == i]
        for ids, pos in self.mons:
            if i == ids: pos[:] = b.fmt("ddd"); break
    def play_block_update(self, b):
        p, = b.fmt("Q"); s = lambda v, n: v - (1 << n) if v >> n - 1 else v
        at = s(p >> 38, 26), s(p & 0xFFF, 12), s(p >> 12 & 0x3FFFFFF, 26)
        if max(abs(a - c) for a, c in zip(at, self.pos)) < 6:
            state = b.varint(); print("BLOQUE", *at, state, flush=True)
            # What `!place` number n put, for `!useon #n`: the click may replace a plant instead of going on it.
            if state and self.placed and self.placed[-1] is None: self.placed[-1] = at
    def play_block_entity_data(self, b):
        p, = b.fmt("Q"); kind = b.varint(); print("ENTIDAD DE BLOQUE", hex(p), kind, b.rest()[:150], flush=True)
    def play_remove_entities(self, b):
        gone = [b.varint() for _ in range(b.varint())]
        if any(i in gone for i, _ in self.mons): print("DESAPARECE", gone, flush=True)
        if any("bobber" in str(self.entities.get(i)) for i in gone): print("FLOTADOR FUERA", gone, flush=True)
    def look(self, pos):
        d = [a - c for a, c in zip(pos, (self.pos[0], self.pos[1] + 1.62, self.pos[2]))]; flat = math.hypot(d[0], d[2])
        self.yaw, self.pitch = math.degrees(math.atan2(-d[0], d[2])), -math.degrees(math.atan2(d[1], flat))
        self.send("move_player_rot", struct.pack(">ffB", self.yaw, self.pitch, 1)); return math.sqrt(sum(v * v for v in d))
    def action(self, text):
        name, *args = text[1:].split(); self.seq += 1
        if name == "slot": self.send("set_carried_item", struct.pack(">h", int(args[0])))
        elif name in ("throw", "use"):
            if name == "throw": i, pos = self.mon(args); print("apunto a", i, "a", round(self.look([pos[0], pos[1] + .3, pos[2]]), 1), "bloques")
            self.send("use_item", varint(0) + varint(self.seq) + struct.pack(">ff", self.yaw, self.pitch))
        elif name == "battle":
            i, pos = self.mon(args); print("reto a", i, "a", round(self.look([pos[0], pos[1] + .3, pos[2]]), 1), "bloques", flush=True)
            kind = string("singles") + b"\x08" + struct.pack(">H", 7) + b"singles" + b"\1\1"
            self.payload("cobblemon:battle_challenge", struct.pack(">i", i) + self.party[-1] + string("cobblemon") + kind + b"\0" + struct.pack(">i", -1))
        elif name in ("scan", "scanned"):  # !scan SPECIES, a second later !scanned SPECIES
            i, _ = self.mon(args); self.payload("cobblemon:" + ("start" if name == "scan" else "finish") + "_scanning_packet", struct.pack(">ii", i, 0))
        elif name == "say": self.payload("cobblemon:input_to_dialogue", self.input + string(args[0] if args else ""))
        elif name in ("pasture", "unpasture"):
            one = self.box[int(args[0])]; self.payload(f"cobblemon:{name}_pokemon", one + self.pasture if name == "pasture" else self.pasture + one)
        elif name == "take": self.action("!click %d" % self.inside[args[0]])
        elif name == "teach":  # !teach MOVE: with its TM on the cursor, to the last of the party
            number = lambda reg, name: varint(next(i for i, n in self.registries[reg].items() if n == name))
            tm = varint(1) + number("minecraft:item", "cobblemon:technical_machine") + varint(1) + varint(0) + number("minecraft:data_component_type", "cobblemon:tm_move") + b"\x0a\x08\0\4move" + struct.pack(">H", len(args[0])) + args[0].encode() + b"\0"
            self.payload("cobblemon:teach_move", self.party[-1] + b"\1" + string(args[0]) + b"\1" + tm)
        elif name == "rival":
            here = os.path.dirname(os.path.abspath(__file__))
            subprocess.Popen([sys.executable, __file__, sys.argv[1], args[0]], env={**os.environ, "RIVAL": "1"}, stdout=open(here + "/rival.out", "w"), stderr=subprocess.STDOUT)
        elif name == "challenge":
            i = self.player(); kind = string("singles") + b"\x08" + struct.pack(">H", 7) + b"singles" + b"\1\1"; print("reto al jugador", i, flush=True)
            self.payload("cobblemon:battle_challenge", struct.pack(">i", i) + self.party[-1] + string("cobblemon") + kind + b"\0" + struct.pack(">i", -1))
        elif name == "move":
            m = self.moves[int(args[0]) if args else 0]
            self.payload("cobblemon:battle_select_actions", self.battle + b"\1" + b"\1" + string(m) + (b"\1" + string(self.foe if args[1] == "foe" else args[1]) if len(args) > 1 else b"\0") + b"\0")
        elif name == "acts":  # !acts MOVE:TARGET…, one for each of the bot's active ones
            each = [one.split(":") for one in args]
            self.payload("cobblemon:battle_select_actions", self.battle + bytes([len(each)]) + b"".join(b"\1" + string(m) + (b"\1" + string(t) if t else b"\0") + b"\0" for m, t in each))
        elif name == "relevo":  # !relevo N…: the party's Nth for each fainted active one
            new = [self.party[int(n)] for n in args]
            self.payload("cobblemon:battle_select_actions", self.battle + bytes([len(self.force)]) + b"".join(b"\0" + new.pop(0) if f and new else b"\4" for f in self.force))
        elif name == "aim": self.yaw, self.pitch = float(args[0]), float(args[1]); self.send("move_player_rot", struct.pack(">ffB", self.yaw, self.pitch, 1))
        elif name in ("flee", "forfeit", "switch"):  # the ordinal of ShowdownActionResponseType
            self.payload("cobblemon:battle_select_actions", self.battle + b"\1" + (b"\0" + self.party[int(args[0])] if name == "switch" else b"\7" if name == "forfeit" else b"\x08"))
        elif name in ("place", "useon"):  # !useon DX DY DZ [face], from the block the bot stands in
            if args[0][0] == "#":
                n, up = (args[0][1:].split("+") + ["0"])[:2]; at = self.placed[int(n)] if int(n) < len(self.placed) else None
                if at is None: return print("SIN COLOCAR", args[0], flush=True)
                x, y, z = at[0], at[1] + int(up), at[2]; face = 1
            else: x, y, z = (math.floor(p) + int(a) for p, a in zip(self.pos, args)); face = int(args[3]) if len(args) > 3 else 1
            if name == "place": self.placed.append(None)
            self.look([x + .5, y + 1, z + .5]); print("uso el bloque", x, y, z, flush=True)
            self.send("use_item_on", varint(0) + struct.pack(">Q", (x & 0x3FFFFFF) << 38 | (z & 0x3FFFFFF) << 12 | y & 0xFFF) + varint(face) + struct.pack(">fff", .5, 1, .5) + b"\0" + varint(self.seq))
        elif name == "click":  # !click SLOT [button] [mode]: the server corrects what the bot does not foretell
            slot, button, mode = (list(map(int, args)) + [0, 0])[:3]
            self.send("container_click", bytes([self.window]) + varint(self.state) + struct.pack(">hb", slot, button) + varint(mode) + varint(0) + varint(0))
        elif name == "recipe": print("pido la receta", *args, flush=True); self.send("place_recipe", bytes([getattr(self, "window", 0)]) + string(args[0]) + bytes([int(args[1]) if len(args) > 1 else 0]))
        elif name == "button": self.send("container_button_click", varint(self.window) + varint(int(args[0])))
        elif name == "close": self.send("container_close", bytes([self.window]))
        elif name == "send": self.payload(args[0], bytes.fromhex(args[1]) if len(args) > 1 else b"")
        elif name == "out": self.payload("cobblemon:send_out_pokemon", bytes([int(args[0])]))
        elif name == "interact": i, pos = self.mon(args); self.look(pos); self.send("interact", varint(i) + varint(2) + struct.pack(">fff", 0, 1, 0) + varint(0) + b"\0"); self.send("interact", varint(i) + varint(0) + varint(0) + b"\0")
        elif name == "mount":  # !mount KIND: the last entity of that kind
            i = [e for e, n in self.entities.items() if args[0] in str(n)][-1]; print("subo a", i, self.where[i], flush=True); self.look(self.where[i])
            self.send("interact", varint(i) + varint(2) + struct.pack(">fff", 0, .3, 0) + varint(0) + b"\0"); self.send("interact", varint(i) + varint(0) + varint(0) + b"\0")
        elif name == "ride": i, pos = self.mon(args); self.look(pos); print("monto", i, pos, flush=True); self.payload("cobblemon:interact_pokemon", self.uuids[i] + struct.pack(">i", 3))
        elif name == "shoulder": i, pos = self.mon(args); self.look(pos); self.payload("cobblemon:interact_pokemon", self.uuids[i] + struct.pack(">i", 0))
        elif name == "drive":  # !drive DX DY DZ: the vehicle, from where the server last had it
            i = self.vehicle; self.where[i] = [a + float(d) for a, d in zip(self.where[i], args)]
            self.send("move_vehicle", struct.pack(">dddff", *self.where[i], self.yaw, 0.0)); self.pos = list(self.where[i])
        elif name == "paddle": self.send("paddle_boat", bytes([int(args[0]), int(args[1])]))
        elif name == "steer": self.send("player_input", struct.pack(">ffB", float(args[0]), float(args[1]), int(args[2])))  # 1 jumps, 2 dismounts
        elif name == "stats": self.send("client_command", varint(1))
        elif name == "hit": i, pos = self.mon(args); self.look(pos); self.send("interact", varint(i) + varint(1) + b"\0")
    def play_update_mob_effect(self, b):  # vanilla's ids of effects are synced by nobody: the mods' come after them
        who, effect, level, ticks = b.varint(), b.varint(), b.varint(), b.varint()
        if who == self.eid: print("EFECTO", self.registries.get("minecraft:mob_effect", {}).get(effect, effect), "nivel", level, "ticks", ticks, "marcas", b.fmt("B")[0], flush=True)
    def play_remove_mob_effect(self, b):
        if b.varint() == self.eid: effect = b.varint(); print("SIN EFECTO", self.registries.get("minecraft:mob_effect", {}).get(effect, effect), flush=True)
    def play_award_stats(self, b):
        names = ["block", "item", "item", "item", "item", "item", "entity_type", "entity_type", "custom_stat"]; found = []
        for _ in range(b.varint()):
            kind, value, count = b.varint(), b.varint(), b.varint()
            found.append("%d/%s=%d" % (kind, self.registries.get("minecraft:" + names[kind], {}).get(value, value), count))
        print("ESTADISTICAS", len(found), *sorted(found), flush=True)
    def play_add_entity(self, b):
        eid = b.varint(); b.take(16); kind = b.varint(); pos = b.fmt("ddd")
        name = self.registries.get("minecraft:entity_type", {}).get(kind, kind); self.entities[eid] = name; self.where[eid] = list(pos)
        if not str(name).startswith("minecraft:"): print("ENTIDAD", eid, name, pos, flush=True)
        elif str(name) in ("minecraft:item", "minecraft:experience_orb") and math.dist(pos, self.pos) < 16 and os.environ.get("ANGLER", "1"): print("CAE", eid, name, pos, flush=True)
    def command(self, text): self.send("chat_command", string(text.lstrip("/")))
    def run(self, seconds, commands=()):
        commands = list(commands); start = None; end = time.time() + 120
        while time.time() < end:
            self.s.settimeout(1)
            try: name, b = self.packet()
            except TimeoutError: name = None
            if name:
                try: self.handle(name, b)
                except (EOFError, AssertionError, UnicodeDecodeError) as e: print("MAL", self.phase, name, repr(e), len(b.d), flush=True)
            if self.phase == "play" and self.log and start is None:
                start = time.time(); end = start + seconds; due = start + 5
            if start and self.goal and time.time() > self.goal[3]:
                kind, left, hits, _, text = self.goal
                if left and not (self.battle if kind == "!battle" else self.hits > hits):
                    self.goal = (kind, left - 1, hits, time.time() + 1.5, text); self.action(text); due = max(due, time.time() + 6)
                else: self.goal = None
            if start and commands and time.time() > due:
                print(">", commands[0], flush=True); text = commands.pop(0); due = time.time() + 3
                if text.startswith("!wait"): due = time.time() + float(text.split()[1])
                elif text.startswith("!"):
                    try:
                        self.action(text); kind = text.split()[0]
                        if kind in ("!battle", "!throw"): self.goal = (kind, 12, self.hits, time.time() + 1.5, text)
                    except (IndexError, StopIteration, ValueError, KeyError, AttributeError) as e: print("SIN HACER", repr(e), flush=True)
                else: self.command(text)

if __name__ == "__main__":
    c = Client(int(sys.argv[1]), "Rival" if os.environ.get("RIVAL") else "Bot")
    try: c.run(float(sys.argv[2]), sys.argv[3:])
    except EOFError as e: print("FIN", e)
    finally:
        print("paquetes", {f"{p}/{n}": k for (p, n), k in sorted(c.seen.items())})
        print("canales", dict(c.channels)); print("dinámicos", getattr(c, "dynamic", {}))
        print("entidades", collections.Counter(c.entities.values()))
        with open(os.path.dirname(os.path.abspath(__file__)) + "/%s-payloads.bin" % c.name.lower(), "wb") as f:
            for ch, d in c.payloads: f.write(struct.pack(">I", len(ch)) + ch.encode() + struct.pack(">I", len(d)) + d)
