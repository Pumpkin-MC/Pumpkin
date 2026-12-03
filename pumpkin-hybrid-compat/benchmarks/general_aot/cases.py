import random, struct, sys
manifest, out = sys.argv[1], sys.argv[2]
rng = random.Random(2611)
def f32(x): return struct.unpack('<I', struct.pack('<f', x))[0]
def f64(x): return struct.unpack('<Q', struct.pack('<d', x))[0]
M32, M64 = (1 << 32) - 1, (1 << 64) - 1
special = {
 'I': [0, 1, -1, 2, -2, 3, 7, -13, 15, 16, 31, 32, 33, 63, 64, 100, 255, 256, -256, 1000, 65535, 65536, 2**31 - 1, -2**31, 2**31 - 2, -2**31 + 1],
 'J': [0, 1, -1, 2, -2, 31, 32, 63, 64, 1000, 2**32, -2**32, 2**63 - 1, -2**63, 2**62, 12345678901],
 'F': [0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 1.5, 2.5, -2.5, 0.1, 3.14159, 1e10, -1e-10, 16.0, 255.9, float('inf'), float('-inf'), float('nan'), 3.4028235e38, 1.4e-45, 2147483648.0, -2147483649.0],
 'Z': [0, 1], 'B': [0, 1, -1, 127, -128, 5], 'C': [0, 1, 65, 65535, 32768], 'S': [0, 1, -1, 32767, -32768, 300],
}
special['D'] = special['F'] + [1e300, -1e300, 9.223372036854776e18, 4.9e-324, 0.49999999999999994]
# Strings and server objects (handles; 0 is null), for methods that take them.
special['str'] = ['', 'a', 'hello', 'Hola ñandú', 'help', 'reload', 'x' * 40, 'list']
special['obj'] = [0, 1, 2, 3, 4, 7]
def parameters(descriptor):
    inner, kinds, i = descriptor[1:descriptor.index(')')], [], 0
    while i < len(inner):
        if inner[i] == '[':
            # An array argument has no case form: the method gets no cases.
            while inner[i] == '[': i += 1
            i = inner.index(';', i) + 1 if inner[i] == 'L' else i + 1
            kinds.append('arr')
        elif inner[i] == 'L':
            end = inner.index(';', i)
            kinds.append('str' if inner[i:end + 1] == 'Ljava/lang/String;' else 'obj')
            i = end + 1
        else:
            kinds.append(inner[i])
            i += 1
    return kinds
def rand(t):
    if t == 'I': return rng.randint(-2**31, 2**31 - 1) if rng.random() < .5 else rng.randint(-1000, 1000)
    if t == 'J': return rng.randint(-2**63, 2**63 - 1) if rng.random() < .5 else rng.randint(-100000, 100000)
    if t in 'FD': return rng.choice([rng.uniform(-1000, 1000), rng.uniform(-1, 1), rng.uniform(-1e9, 1e9)])
    if t == 'Z': return rng.randint(0, 1)
    if t == 'str': return rng.choice(special['str'])
    if t == 'obj': return rng.randint(0, 9)
    if t == 'B': return rng.randint(-128, 127)
    if t == 'C': return rng.randint(0, 65535)
    return rng.randint(-32768, 32767)
def token(t, v):
    if t == 'str': return 's' + v.encode().hex()
    if t == 'obj': return 'h%d' % v
    return '%x' % bits(t, v)
def bits(t, v):
    if t == 'F': return f32(v)
    if t == 'D': return f64(v)
    if t == 'J': return v & M64
    return v & M64  # ints sign-extended to 64 bits
lines = []
for row in open(manifest):
    symbol, cls, name, desc = row.rstrip('\n').split('\t')
    params = parameters(desc)
    if 'arr' in params: continue
    tuples = []
    for i in range(12):
        tuples.append([special[t][(i + k) % len(special[t])] for k, t in enumerate(params)])
    for _ in range(36):
        tuples.append([rng.choice(special[t]) if rng.random() < .3 else rand(t) for t in params])
    for args in tuples:
        lines.append(symbol + '\t' + ','.join(token(t, v) for t, v in zip(params, args)))
open(out, 'w').write('\n'.join(lines) + '\n')
print(len(lines), 'cases')
