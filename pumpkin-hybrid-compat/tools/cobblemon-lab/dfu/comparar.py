"""comparar.py A B: seconds of CPU by thread kind and by function in two muestreo.c files."""
import bisect, collections, re, subprocess, sys
def read(path):
    maps, found = [], []
    for l in open(path, errors="replace"):
        if l[0] == "M":
            f = l.split(); a, b = (int(x, 16) for x in f[1].split("-")); maps.append((a, b, int(f[3], 16), f[6]))
        else: _, at, name = l.rstrip("\n").split(" ", 2); found.append((int(at, 16), re.sub(r"[-\d]+$", "", name)))
    symbols, base = {}, {}
    for a, _, off, f in maps: base[f] = min(base.get(f, a), a)
    def name(at):
        for a, b, off, f in maps:
            if a <= at < b:
                if f not in symbols:
                    rows = [l.split(" ", 2) for l in subprocess.run(["nm", "-C", "--defined-only"] + ["-D"] * ("/lib" in f) + [f], capture_output=True, text=True).stdout.splitlines()]
                    symbols[f] = sorted((int(r[0], 16), r[2]) for r in rows if len(r) == 3 and r[1] in "tTwWiu")
                t = symbols[f]; i = bisect.bisect(t, (at - base[f], "\x7f")) - 1
                return re.sub(r"::h[0-9a-f]{16}$", "", t[i][1]) if i >= 0 else f
        return "núcleo/otro"
    seen = {}
    fun, thr = collections.Counter(), collections.Counter()
    for at, t in found: n = seen.setdefault(at, None) or name(at); seen[at] = n; fun[n] += .004; thr[t] += .004
    return fun, thr
(fa, ta), (fb, tb) = read(sys.argv[1]), read(sys.argv[2])
print("total %.1f %.1f" % (sum(ta.values()), sum(tb.values())))
for title, a, b, n in (("HILOS", ta, tb, 14), ("FUNCIONES", fa, fb, 45)):
    print(title)
    for k in sorted(set(a) | set(b), key=lambda k: -abs(b[k] - a[k]))[:n]: print("%+7.2f  %6.2f %6.2f  %s" % (b[k] - a[k], a[k], b[k], k[:150]))
