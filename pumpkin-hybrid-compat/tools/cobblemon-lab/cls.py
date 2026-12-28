#!/usr/bin/env python3
# Classes below an interface of a JAR that have no code for a method: cls.py JAR INTERFACE NAME DESCRIPTOR
import zipfile,sys,struct
z=zipfile.ZipFile(sys.argv[1])
def parse(b):
    n=struct.unpack(">H",b[8:10])[0]; i=10; cp=[None]*n; k=1
    while k<n:
        t=b[i]
        if t==1:
            l=struct.unpack(">H",b[i+1:i+3])[0]; cp[k]=b[i+3:i+3+l].decode("utf8","replace"); i+=3+l
        elif t in(7,8,16,19,20): cp[k]=struct.unpack(">H",b[i+1:i+3])[0]; i+=3
        elif t==15: i+=4
        elif t in(5,6): i+=9; k+=1
        else: i+=5
        k+=1
    f,this,sup,ni=struct.unpack(">HHHH",b[i:i+8]); i+=8
    ifs=[cp[x] for x in struct.unpack(">%dH"%ni,b[i:i+2*ni])]; i+=2*ni
    for sect in range(2):
        c=struct.unpack(">H",b[i:i+2])[0]; i+=2; ms=[]
        for _ in range(c):
            a,nn,dd,ac=struct.unpack(">HHHH",b[i:i+8]); i+=8; ms.append((cp[nn],cp[dd],a))
            for _ in range(ac): i+=6+struct.unpack(">I",b[i+2:i+6])[0]
    return cp[cp[this]],cp[cp[sup]] if sup else None,[cp[x] for x in ifs],f,ms
C={t[0]:t for t in (parse(z.read(n)) for n in z.namelist() if n.endswith(".class"))}
def ups(c):
    s=set(); st=[c]
    while st:
        x=st.pop()
        if x and x not in s:
            s.add(x)
            if x in C: st+=[C[x][1]]+C[x][2]
    return s
P,N,D=sys.argv[2:5]
for k,t in C.items():
    if t[3]&0x600: continue
    u=ups(k)
    if P in u and not any(x in C and any(m[0]==N and m[1]==D and not m[2]&0x400 for m in C[x][4]) for x in u):
        print(k,"extends",t[1],[x for x in u if x not in C][:4])
