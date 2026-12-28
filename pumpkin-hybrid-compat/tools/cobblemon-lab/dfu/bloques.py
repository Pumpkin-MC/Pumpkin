"""Block entities of the mod as the region files keep them (raw NBT around each id)."""
import os,sys,struct,zlib,gzip,re,shutil,subprocess
p='cob-boot/world/dimensions/minecraft/overworld/region/'
for f in sorted(os.listdir(p)):
    d=open(p+f,'rb').read()
    for i in range(1024):
        o=int.from_bytes(d[i*4:i*4+3],'big')*4096
        if not o or o+5>len(d): continue
        n,c=struct.unpack('>IB',d[o:o+5]); b=d[o+5:o+4+n]
        if c==4: # LZ4 block stream of lz4-java
            r=b''; k=0
            while k+21<=len(b) and b[k:k+8]==b'LZ4Block':
                t=b[k+8]; cl,dl=struct.unpack('<II',b[k+9:k+17]); q=b[k+21:k+21+cl]; k+=21+cl
                if t&0xf0==0x10: r+=q; continue
                out=bytearray(); j=0
                while j<len(q):
                    x=q[j]; j+=1; l=x>>4
                    if l==15:
                        while True:
                            y=q[j]; j+=1; l+=y
                            if y!=255: break
                    out+=q[j:j+l]; j+=l
                    if j>=len(q): break
                    off=q[j]|q[j+1]<<8; j+=2; m=x&15
                    if m==15:
                        while True:
                            y=q[j]; j+=1; m+=y
                            if y!=255: break
                    for _ in range(m+4): out.append(out[-off])
                r+=bytes(out)
        else: r={1:gzip.decompress,2:zlib.decompress,3:bytes}[c](b)
        for m in re.finditer(rb'cobblemon:(chest|campfire_pot)(?![a-z_])|minecraft:chest(?![a-z_])',r):
            print(f,i%32,i//32,c,r[max(0,m.start()-260):m.end()+260])
