"""Live heap of a jemalloc profile by the first frames that are not the allocator's: monton.py HEAP BIN [DEPTH]"""
import sys,re,subprocess,bisect,collections,math
heap,binary=sys.argv[1:3]; depth=int(sys.argv[3]) if len(sys.argv)>3 else 4
text=open(heap,errors='replace').read()
rate=int(re.match(r'heap_v2/(\d+)',text)[1])
maps=[(int(a,16),int(b,16),int(o,16),f) for a,b,o,f in re.findall(r'^([0-9a-f]+)-([0-9a-f]+) \S+ ([0-9a-f]+) \S+ \d+ +(\S+)$',text,re.M)]
base=min(a-o for a,b,o,f in maps if f.endswith(binary.split('/')[-1]))
syms=[]
for l in subprocess.run(['nm','-C','--defined-only',binary],capture_output=True,text=True,errors='replace').stdout.splitlines():
    p=l.split(' ',2)
    if len(p)==3 and p[1] in 'tTwW': syms.append((int(p[0],16),p[2]))
syms.sort(); at=[s[0] for s in syms]
def name(pc):
    for a,b,o,f in maps:
        if a<=pc<b:
            if f.endswith(binary.split('/')[-1]):
                i=bisect.bisect_right(at,pc-1-base)-1
                return syms[i][1] if i>=0 else '?'
            return '['+f.split('/')[-1]+']'
    return '?'
skip=re.compile(r'^(<?(alloc|hashbrown|core|std|bytes|__rust|smallvec|indexmap|serde|tokio|rayon|crossbeam)|__rustc|\[lib|<alloc|<&|malloc|realloc|calloc|<hashbrown|<core|<std)')
tot=collections.Counter(); al=0
for m in re.finditer(r'^@ ([0-9a-fx ]+)\n\s+t\*: (\d+): (\d+)',text,re.M):
    n,b=int(m[2]),int(m[3])
    if not n: continue
    b*=1/(1-math.exp(-(b/n)/rate))
    fr=[name(int(x,16)) for x in m[1].split()]
    own=[re.sub(r'::<.*','',f)[:110] for f in fr if not skip.match(f)]
    ded=[]
    for f in own:
        if not ded or ded[-1]!=f: ded.append(f)
    tot[' < '.join(ded[:depth]) or 'std: '+' < '.join(f[:70] for f in fr[:5])]+=b; al+=b
print(f'{al/2**20:.0f} MiB')
for k,v in tot.most_common(60): print(f'{v/2**20:7.1f}  {k}')
