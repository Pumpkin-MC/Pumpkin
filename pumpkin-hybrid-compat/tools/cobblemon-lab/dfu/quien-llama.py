"""Who calls a function in the sampled profile: python3 dfu/quien-llama.py PROFILE MODULE_DIR HOST_BIN TRACE FUNCTION"""
import collections, runpy, sys, io, contextlib
target = sys.argv.pop()
with contextlib.redirect_stdout(io.StringIO()): g = runpy.run_path('dfu/perfil-muestras.py')
callers, total, hits = collections.Counter(), 0, 0
for line in open(sys.argv[1]):
    if line.startswith('T '): continue
    total += 1
    stack = [g['name'](g['srv'], int(w[1:], 16)) if w[0] == '>' else g['name'](g['mod'], int(w, 16)) for w in line.split() if w != '>0']
    at = max((i for i, f in enumerate(stack[:6]) if target in f), default=None)
    if at is None: continue
    hits += 1; callers[' < '.join(f[-70:] for f in stack[at + 1:at + 4])] += 1
print(f'{target}: {hits} de {total}')
for key, count in callers.most_common(14): print(f'{100 * count / total:5.2f}% {key}')
