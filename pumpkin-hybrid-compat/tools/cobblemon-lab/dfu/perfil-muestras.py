"""Where the module's time goes, by the sampled profile: python3 dfu/perfil-muestras.py PROFILE MODULE_DIR HOST_BIN TRACE_WITH_FN [ONLY]
ONLY: samples with a frame whose name contains it. Prints the innermost function, then every function on the stack."""
import bisect, collections, re, subprocess, sys
profile, module, host, trace = sys.argv[1:5]; only = sys.argv[5] if len(sys.argv) > 5 else ''
def symbols(path):
    out = subprocess.run(['nm', '-C', path], capture_output=True, text=True).stdout
    rows = sorted((int(m[1], 16), m[2]) for m in re.finditer(r'^([0-9a-f]+) [tTwW] (.+)$', out, re.M))
    return [a for a, _ in rows], [n for _, n in rows]
names = {}
for line in open(trace, errors='replace'):
    if line.startswith('FN '):
        parts = line.split(); names[parts[1]] = ' '.join(parts[2:])[:130]
mod, srv = symbols(module + '/module.so'), symbols(host)
def name(table, at):
    i = bisect.bisect_right(table[0], at) - 1
    if i < 0: return '?'
    found = table[1][i]; key = found.removeprefix('.Lfn')
    if found.startswith('.Lfn'): return names.get(key, found)
    return re.sub(r'::h[0-9a-f]{16}$', '', found)[:130]
inner, every, total = collections.Counter(), collections.Counter(), 0
for line in open(profile):
    if line.startswith('T '): continue
    stack = []
    for word in line.split():
        if word == '>0': stack.append('[sistema]')
        elif word[0] == '>': stack.append('H ' + name(srv, int(word[1:], 16)))
        else: stack.append(name(mod, int(word, 16)))
    if len(stack) < 2 and stack[:1] and (stack[0][0] in '[H'): continue
    if not stack or only not in '\n'.join(stack): continue
    total += 1; inner[stack[0]] += 1; every.update(set(stack))
print(total, 'muestras de 10 ms')
for title, counts in (('== dentro', inner), ('== con lo que llama', every)):
    print(title)
    for key, count in counts.most_common(45): print(f'{100 * count / total:5.1f}% {key}')
