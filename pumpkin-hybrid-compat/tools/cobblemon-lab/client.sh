#!/usr/bin/env bash
# A vanilla client of version $VERSION (1.21.1, 26.3...) joining 127.0.0.1:$1 as $2, in Xvfb, off NVIDIA.
set -euo pipefail
s=@LOCAL@
mkdir -p game
cp "$s/pot-engine-registry.hIZ9ZA/connected-moving.ApIoCt/PumpkinBench/options.txt" game/
python3 - "$1" <<'NBT'
from pathlib import Path
import struct, sys
def name(v): v = v.encode(); return struct.pack(">H", len(v)) + v
def tag(k, v): return bytes([8]) + name(k) + name(v)
server = tag("name", "Pumpkin Hybrid") + tag("ip", "127.0.0.1:" + sys.argv[1])
server += bytes([1]) + name("acceptTextures") + bytes([1, 0])
root = bytes([10]) + name("") + bytes([9]) + name("servers") + struct.pack(">Bi", 10, 1)
Path("game/servers.dat").write_bytes(root + server + bytes([0]))
NBT
unset WAYLAND_DISPLAY WAYLAND_SOCKET WAYLAND_DEBUG XAUTHORITY
export LIBGL_ALWAYS_SOFTWARE=1 XDG_SESSION_TYPE=x11 VK_LOADER_DRIVERS_DISABLE="*nvidia*" SDL_VIDEO_FORCE_EGL=1 __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json
display=240
while [[ -e "/tmp/.X11-unix/X$display" || -e "/tmp/.X$display-lock" ]]; do display=$((display + 1)); done
"$s/xvfb/usr/bin/Xvfb" ":$display" -screen 0 640x480x24 -nolisten tcp -noreset >xvfb.log 2>&1 &
xvfb=$!
for ((i=0; i<100; i++)); do kill -0 "$xvfb"; [[ ! -e "/tmp/.X11-unix/X$display" ]] || break; sleep 0.1; done
export DISPLAY=":$display"
echo "$display" > display.txt
exec "$s/client-tools/bin/portablemc" --main-dir "$s/game" start "${VERSION:?}" \
    --mc-dir "$PWD/game" --jvm "$s/java25/bin/java" --jvm-arg=-Xms256m,-Xmx1200m,-XX:ActiveProcessorCount=4 \
    --join-server 127.0.0.1 --join-server-port "$1" --username "$2"
