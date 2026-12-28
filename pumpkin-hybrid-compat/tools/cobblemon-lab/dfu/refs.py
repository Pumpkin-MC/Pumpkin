"""Member references of a jar's classes: refs.py <jar> <regex over 'owner.name desc'>"""
import sys,re,zipfile,struct,collections
rx=re.compile(sys.argv[2]);out=collections.Counter()
for n in (z:=zipfile.ZipFile(sys.argv[1])).namelist():
    if not n.endswith('.class'):continue
    b=z.read(n);k=struct.unpack('>H',b[8:10])[0];p=10;c=[None]*k;i=1
    while i<k:
        t=b[p]
        if t==1:
            l=struct.unpack('>H',b[p+1:p+3])[0];c[i]=b[p+3:p+3+l].decode('utf8','replace');p+=3+l
        elif t in(7,8,16,19,20):c[i]=(t,struct.unpack('>H',b[p+1:p+3])[0]);p+=3
        elif t in(9,10,11,12,17,18):c[i]=(t,)+struct.unpack('>HH',b[p+1:p+5]);p+=5
        elif t==15:p+=4
        elif t in(5,6):p+=9;i+=1
        else:p+=5
        i+=1
    for e in c:
        if isinstance(e,tuple) and e[0] in(9,10,11):
            nt=c[e[2]];s=f"{c[c[e[1]][1]]}.{c[nt[1]]} {c[nt[2]]}"
            if rx.search(s):out[s]+=1
for s,q in out.most_common():print(q,s)
