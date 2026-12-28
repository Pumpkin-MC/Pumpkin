#!/usr/bin/env python3
"""Counts the mod's blocks (and structure starts) in a world's region files: palette.py WORLD [NAMESPACE]"""
import sys, glob, zlib, gzip, struct, collections, math
world, ns = sys.argv[1], (sys.argv[2] if len(sys.argv) > 2 else 'cobblemon') + ':'
def nbt(b):
    p = 0
    def rd(t):
        nonlocal p
        if t in (1,2,3,4,5,6):
            f = {1:'>b',2:'>h',3:'>i',4:'>q',5:'>f',6:'>d'}[t]; n = struct.calcsize(f)
            v = struct.unpack_from(f, b, p)[0]; p += n; return v
        if t == 8:
            n = struct.unpack_from('>H', b, p)[0]; p += 2 + n; return b[p-n:p].decode('utf8', 'replace')
        if t in (7,11,12):
            n = struct.unpack_from('>i', b, p)[0]; w = {7:1,11:4,12:8}[t]; p += 4 + n*w
            return b[p-n*w:p] if t == 7 else struct.unpack_from('>%d%s' % (n, 'i' if t == 11 else 'Q'), b, p-n*w)
        if t == 9:
            k, n = struct.unpack_from('>bi', b, p); p += 5; return [rd(k) for _ in range(n)]
        d = {}
        while True:
            k = b[p]; p += 1
            if not k: return d
            name = rd(8); d[name] = rd(k)
    p = 3; return rd(10)
def lz4(b):
    """Java's LZ4BlockOutputStream frames, or a plain LZ4 frame's blocks."""
    out = bytearray(); p = 0
    def block(p, end):
        base = len(out)
        while p < end:
            t = b[p]; p += 1; n = t >> 4
            if n == 15:
                while True:
                    x = b[p]; p += 1; n += x
                    if x != 255: break
            out.extend(b[p:p+n]); p += n
            if p >= end: break
            o = b[p] | b[p+1] << 8; p += 2; m = t & 15
            if m == 15:
                while True:
                    x = b[p]; p += 1; m += x
                    if x != 255: break
            m += 4; s = len(out) - o
            if o >= m: out.extend(out[s:s+m])
            else: out.extend((out[s:] * (m // o + 1))[:m])
    if b[:8] == b'LZ4Block':
        while b[p:p+8] == b'LZ4Block':
            token = b[p+8]; n, d = struct.unpack_from('<ii', b, p+9); p += 21
            if token & 0xf0 == 0x10: out.extend(b[p:p+n])
            elif n: block(p, p+n)
            p += n
        return bytes(out)
    flg = b[4]; p = 7 + (8 if flg & 8 else 0)
    while True:
        n = struct.unpack_from('<I', b, p)[0]; p += 4
        if not n: return bytes(out)
        if n >> 31: n &= 0x7fffffff; out.extend(b[p:p+n])
        else: block(p, p+n)
        p += n + (4 if flg & 16 else 0)
blocks, starts, chunks, where = collections.Counter(), collections.Counter(), 0, {}
for f in glob.glob(world + '/**/region/*.mca', recursive=True):
    data = open(f, 'rb').read()
    for i in range(0, 4096, 4):
        off = int.from_bytes(data[i:i+3], 'big') * 4096
        if not off: continue
        n, kind = struct.unpack_from('>IB', data, off); raw = data[off+5:off+4+n]
        c = nbt({1: gzip.decompress, 2: zlib.decompress, 3: bytes, 4: lz4}[kind](raw)); chunks += 1
        for k, v in (c.get('structures', {}).get('starts', {}) or {}).items():
            if v.get('id') != 'INVALID': starts[k] += 1; where.setdefault(k, (c['xPos']*16, c['zPos']*16))
        for s in c.get('sections', []):
            bs = s.get('block_states', {}); pal = bs.get('palette', [])
            hit = {j: e['Name'] for j, e in enumerate(pal) if e['Name'].startswith(ns)}
            if not hit: continue
            if 'data' not in bs:
                blocks[hit[0]] += 4096; continue
            bits = max(4, math.ceil(math.log2(len(pal)))); per = 64 // bits; left = 4096
            for w in bs['data']:
                for j in range(min(per, left)):
                    e = (w >> (j*bits)) & ((1 << bits) - 1)
                    if e in hit:
                        blocks[hit[e]] += 1
                        at = 4096 - left + j; where.setdefault(hit[e], (c['xPos']*16 + at % 16, s['Y']*16 + at // 256, c['zPos']*16 + at // 16 % 16))
                left -= per
print(chunks, 'chunks')
for table in (blocks, starts):
    for k, v in table.most_common(): print(v, k, where.get(k))
