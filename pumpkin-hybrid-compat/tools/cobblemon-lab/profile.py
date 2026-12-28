"""Names cob-boot/profile.txt's samples. profile.py [FROM TO (seconds of the profile)] [--under NAME]"""
import sys, bisect, subprocess, collections, glob, os
args = sys.argv[1:]; under = None
if "--under" in args: i = args.index("--under"); under = args[i + 1]; del args[i:i + 2]
lo, hi = (int(args[0]), int(args[1])) if args else (0, 10**9)
so = max(glob.glob("cob-boot/.aot-cache/general/*/module.so"), key=os.path.getmtime)
fn = {}
for l in open("cob-boot/compile-trace.log", errors="replace"):
    if l.startswith("FN "): _, i, n = l.rstrip("\n").split(" ", 2); fn[i] = n
syms = []
for l in subprocess.run(["nm", "-n", so], capture_output=True, text=True).stdout.splitlines():
    f = l.split()
    if len(f) == 3 and f[1] in "tT": syms.append((int(f[0], 16), f[2]))
at = [a for a, _ in syms]
srv = []
for l in subprocess.run(["nm", "-n", "-C", os.environ.get("HOST_BIN", "target-host/debug/cooking-pot-world-test")], capture_output=True, text=True).stdout.splitlines():
    f = l.split(" ", 2)
    if len(f) == 3 and f[0] and f[1] in "tTwW": srv.append((int(f[0], 16), "> " + f[2]))
sat = [a for a, _ in srv]
def name(t):
    if t[0] == ">":
        a = int(t[1:], 16)
        return srv[bisect.bisect_right(sat, a) - 1][1] if a else "> (biblioteca)"
    a = int(t, 16)
    s = syms[max(0, bisect.bisect_right(at, a) - 1)][1]
    return fn.get(s[4:], s) if s.startswith(".Lfn") else s
self_, total, stacks, n, second, per = collections.Counter(), collections.Counter(), collections.Counter(), 0, 0, {}
for l in open("cob-boot/profile.txt"):
    if l.startswith("T "): second += 1; per[second] = 0; continue
    if not lo <= second <= hi or not l.strip(): continue
    s = [name(a) for a in l.split()]; per[second] += len(s) > 1
    if under and not any(under in f for f in s): continue
    n += 1; self_[s[0]] += 1; stacks[" < ".join(f.split("(")[0].rsplit("/", 1)[-1] for f in s[:9])] += 1
    for f in set(s): total[f] += 1
print(f"{second} s, {n} muestras")
print("por segundo dentro del módulo:", " ".join(f"{k}:{v}" for k, v in per.items() if v))
for title, c in (("PROPIO", self_), ("TOTAL", total), ("PILAS", stacks)):
    print("--", title)
    for f, k in c.most_common(14): print(f"{100 * k / max(n, 1):5.1f}% {f[:330]}")
