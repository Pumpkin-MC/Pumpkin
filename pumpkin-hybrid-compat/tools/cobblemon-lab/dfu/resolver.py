import sys,bisect
s=[l.split() for l in open(sys.argv[1])]
a=[int(x[0],16) for x in s]
for o in sys.argv[2:]:
    i=bisect.bisect_right(a,int(o,16))-1
    print(o,s[i][2],hex(int(o,16)-a[i]))
