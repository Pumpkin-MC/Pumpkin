# Members that the compiled code calls on server objects and the host never names. missing.py OWNERS_REGEX [CALLER_REGEX]
import re,glob,sys,collections
W='wt/pumpkin-hybrid-compat/tests/experiments/cooking-pot-world/src/'
src=[open(p).read() for p in glob.glob(W+'**/*.rs',recursive=True)]
S='@LAB@/javap'
taken=[t.rstrip('/') for t in re.findall(r'"net/minecraft/([\w/$]+)[/;]?"',re.search(r'const MINECRAFT.*?\n\];',open('wt/pumpkin-hybrid-compat/src/remap/official.rs').read(),re.S)[0])]
own=re.compile(sys.argv[1]); call=re.compile(sys.argv[2] if len(sys.argv)>2 else '.')
served=set()
# What a companion class answers, and the classes compiled with the module, are not missing.
for p in glob.glob('wt/pumpkin-hybrid-compat/src/aot/jdk/pumpkin/codecs/*.java'):
    served|=set(re.findall(r'public static [^=;(]*?(\w+)\(',open(p).read()))
for t in src: served|=set(re.findall(r'"(?:get\.|static\.)?([\w<>$]{2,60})"',t))
# With PAIRS=1, also the names that only another class's arm serves (superclasses' included: weak).
import os
pairs=set()
for t in src:
    for a in re.finditer(r'\(\s*((?:"[\w$]+"\s*\|?\s*)+),\s*((?:"[\w.<>$]+"\s*\|?\s*)+)',t):
        for o in re.findall(r'"([^"]+)"',a[1]):
            for n in re.findall(r'"(?:static\.|get\.)?([^"]+)"',a[2]): pairs.add((o,n))
PAIRS=os.environ.get('PAIRS')
w=collections.Counter(); who=collections.defaultdict(set)
for f in ('lib.code','all/code.txt'):
    cls=m=None
    for l in open(S+'/'+f,errors='replace'):
        if l[0:1] not in ' \t' and l.rstrip().endswith('{'):
            x=re.search(r'(?:class|interface) ([\w.$]+)',l); cls=x.group(1) if x else None; continue
        x=re.match(r'  \S.*?([\w$<>]+)\(.*\).*;$',l)
        if x: m=x.group(1)
        if 'invokespecial' in l and '<init>' not in l: continue
        x=re.search(r'// (?:Interface)?(?:Method|Field) net/minecraft/([\w/$]+)\.("?[\w<>$]+"?):(\S+)',l)
        if x and cls and call.search(cls) and own.search(x[1]) and not any(x[1]==t or x[1].startswith((t+'/',t+'$')) for t in taken):
            n=x[2].strip('"')
            if n not in served or PAIRS and (x[1].split('/')[-1],n) not in pairs:
                k=((x[1].split('/')[-1]+'.' if PAIRS else '')+n,x[3].replace('net/minecraft/','')); w[k]+=1; who[k].add(cls.split('.')[-1])
for (n,d),c in w.most_common(): print(c,n+d,'<-',','.join(sorted(who[(n,d)]))[:70])
