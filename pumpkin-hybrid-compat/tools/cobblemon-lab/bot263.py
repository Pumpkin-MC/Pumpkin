"""A vanilla 26.3 client at protocol level that joins and stays: bot263.py PORT SECONDS PROTOCOL. The console moves it."""
import json, struct, sys, uuid, bot
P = json.load(open(bot.L + "/claude-versions/26.3/gen/reports/packets.json"))
bot.ids = {(phase, side, name[10:]): v["protocol_id"] for phase, sides in P.items() for side, names in sides.items() for name, v in names.items()}
bot.names = {(phase, side, i): n for (phase, side, n), i in bot.ids.items()}
class Client(bot.Client):
    def __init__(self, port, protocol):
        varint = bot.varint; bot.varint = lambda n: varint(protocol if n == 767 else n)
        super().__init__(port); bot.varint = varint
    def handle(self, name, b):
        # Only what keeps the connection: the rest of `bot.Client` reads 1.21.1's formats.
        if self.phase != "play" or name in ("keep_alive", "ping", "disconnect", "login", "player_position", "chunk_batch_finished"): super().handle(name, b)
    def login_login_finished(self, b): self.login_game_profile(b)
    def configuration_select_known_packs(self, b):
        self.send("client_information", bot.string("es_es") + b"\x08" + bot.varint(0) + b"\x01\x7f" + bot.varint(1) + b"\x00\x01" + bot.varint(0))
        self.send("select_known_packs", b.d[b.p:])
    def play_login(self, b): super().play_login(b); self.send("player_loaded")
    def play_player_position(self, b):
        which = b.varint(); self.pos = b.fmt("ddd"); b.fmt("ddd"); turn = b.fmt("ff"); print("EN", *self.pos, flush=True)
        # Since 26.3 it echoes where it is.
        self.send("accept_teleportation", bot.varint(which) + struct.pack(">dddff", *self.pos, *turn))
c = Client(int(sys.argv[1]), int(sys.argv[3]))
try: c.run(float(sys.argv[2]))
finally: print("trozos", c.seen["play", "level_chunk_with_light"], "entidades", c.seen["play", "add_entity"])
