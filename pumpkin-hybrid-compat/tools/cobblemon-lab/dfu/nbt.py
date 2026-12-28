import sys,struct,gzip
def rd(b):
    p=0
    def u(f):
        nonlocal p
        s=struct.calcsize(f); v=struct.unpack_from(f,b,p)[0]; p+=s; return v
    def st():
        nonlocal p
        n=u('>H'); v=b[p:p+n].decode('utf8','replace'); p+=n; return v
    def val(t):
        if t in(1,2,3,4,5,6): return u({1:'>b',2:'>h',3:'>i',4:'>q',5:'>f',6:'>d'}[t])
        if t==7: return [u('>b') for _ in range(u('>i'))]
        if t==8: return st()
        if t==9: k=u('>b'); return [val(k) for _ in range(u('>i'))]
        if t==10:
            d={}
            while (k:=u('>b')): n=st(); d[n]=val(k)
            return d
        if t==11: return [u('>i') for _ in range(u('>i'))]
        if t==12: return [u('>q') for _ in range(u('>i'))]
        raise ValueError((t,p))
    t=u('>b'); st(); v=val(t); return v,len(b)-p
for f in sys.argv[1:]:
    b=open(f,'rb').read(); b=gzip.decompress(b) if b[:2]==b'\x1f\x8b' else b
    v,rest=rd(b); print(f.split('/')[-3], 'sobran',rest, [k for k in v][:20])
    def show(d,path=''):
        for k,x in d.items():
            if isinstance(x,dict):
                if 'Species' in x: print('  ',path+k,x.get('Species'),'nivel',x.get('Level'),'brillante',x.get('Shiny'),'PS',x.get('Health'),x.get('Nature'),x.get('Ability',{}).get('AbilityName') if isinstance(x.get('Ability'),dict) else '')
                else: show(x,path+k+'/')
    show(v)
