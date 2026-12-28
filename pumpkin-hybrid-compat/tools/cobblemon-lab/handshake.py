"""Boot an instance (MODS dir or none) and log in raw with protocols 767 (1.21.1) and 26.3's; print the login reply."""
import os, socket, struct, sys, shutil, time, json, uuid
from pathlib import Path
sys.path.insert(0, "@BASE@/Pumpkin-Hybrid/pumpkin-hybrid-compat/benchmarks")
from idle import wait_for
from tin_networks import launch, free_port

def varint(n):
    out = b""
    while True:
        b = n & 0x7F; n >>= 7
        out += bytes([b | (0x80 if n else 0)])
        if not n: return out
def read_varint(s):
    n = shift = 0
    while True:
        b = s.recv(1)
        if not b: raise EOFError
        n |= (b[0] & 0x7F) << shift; shift += 7
        if not b[0] & 0x80: return n
def string(t): t = t.encode(); return varint(len(t)) + t
def packet(pid, body): body = varint(pid) + body; return varint(len(body)) + body

trial = Path(sys.argv[1]); folder = trial / "pumpkin"; shutil.rmtree(folder, ignore_errors=True)
(folder / "mods").mkdir(parents=True)
for jar in sorted(Path(os.environ["MODS"]).glob("*.jar")) if os.environ.get("MODS") else []:
    shutil.copy2(jar, folder / "mods")
(folder / "pumpkin.toml").write_text('seed = "20261119"\n')
port = free_port(); log = folder / "server.log"
with launch([os.environ["COMPAT_BIN"], "run-content-aot", str(folder), os.environ["HOST_BIN"], str(port)], folder, log) as server:
    wait_for(server, log, lambda r: "FABRIC_EXPERIMENT_READY" in r, 300)
    for proto in map(int, sys.argv[2:]):
        s = socket.create_connection(("127.0.0.1", port), timeout=10)
        s.sendall(packet(0, varint(proto) + string("127.0.0.1") + struct.pack(">H", port) + varint(2)))
        s.sendall(packet(0, string("hs" + str(proto)) + uuid.uuid4().bytes))
        try:
            length = read_varint(s); data = b""
            while len(data) < length: data += s.recv(length - len(data))
            pid = data[0]
            print(proto, "login reply id", pid, data[1:400].decode("utf-8", "replace"), flush=True)
        except Exception as e:
            print(proto, "error", e, flush=True)
        s.close()
