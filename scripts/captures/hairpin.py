# Writes a hairpin tube as an OBJ: two fingers side by side, joined at the bend, 0.12 apart, for
# scripts/captures/topological.sh. Usage: python3 scripts/captures/hairpin.py hairpin.obj
import math, sys
R=0.18; HALF=0.24; LEG=1.4; N_RING_SEG=72
path=[]  # (point, tangent2d)
# left leg going down, x=-HALF, from y=LEG to 0
n=int(LEG/0.012)
for i in range(n): path.append(((-HALF, LEG-LEG*i/n),(0,-1)))
# bend: semicircle centre (0,0), radius HALF, from angle pi to 2pi (through bottom)
m=int(math.pi*HALF/0.012)
for i in range(m):
    a=math.pi+math.pi*i/m
    path.append(((HALF*math.cos(a),HALF*math.sin(a)),(-math.sin(a),math.cos(a))))
for i in range(n+1): path.append(((HALF, LEG*i/n),(0,1)))
L=len(path)
cap=int(R/0.012)
verts=[];tris=[]
rings=[]
def ring(p,t,r):
    nx,ny=-t[1],t[0]   # in-plane normal
    out=[]
    for k in range(N_RING_SEG):
        a=2*math.pi*k/N_RING_SEG
        c,s=math.cos(a),math.sin(a)
        verts.append((p[0]+r*c*nx,p[1]+r*c*ny,r*s)); out.append(len(verts)-1)
    return out
# caps: hemispherical, extending beyond each end of the path
def cap_rings(p,t,sign):
    res=[]
    for j in range(cap,0,-1):
        th=(math.pi/2)*j/cap  # 0 at tube, pi/2 at pole
        r=R*math.cos(th); off=R*math.sin(th)
        q=(p[0]+sign*t[0]*off,p[1]+sign*t[1]*off)
        res.append((q,t,r))
    return res
spec=[]
start=path[0]
head=cap_rings(start[0],start[1],-1)  # beyond the start, against the tangent
spec+=list(reversed(head))
spec+=[(p,t,R) for p,t in path]
end=path[-1]
spec+=cap_rings(end[0],end[1],1)
spec=[spec[0]]+spec[1:]
# fix order: head rings should go from pole outward: reversed(head) gives r small to R
# poles
pole0=(start[0][0]-start[1][0]*R,start[0][1]-start[1][1]*R,0.0)
verts.append(pole0); p0=len(verts)-1
rs=[ring(p,t,r) for p,t,r in spec]
verts.append((end[0][0]+end[1][0]*R,end[0][1]+end[1][1]*R,0.0)); p1=len(verts)-1
for k in range(N_RING_SEG):
    tris.append((p0,rs[0][(k+1)%N_RING_SEG],rs[0][k]))
for i in range(len(rs)-1):
    for k in range(N_RING_SEG):
        a,b=rs[i][k],rs[i][(k+1)%N_RING_SEG]
        c,d=rs[i+1][k],rs[i+1][(k+1)%N_RING_SEG]
        tris.append((a,b,d));tris.append((a,d,c))
for k in range(N_RING_SEG):
    tris.append((p1,rs[-1][k],rs[-1][(k+1)%N_RING_SEG]))
with open(sys.argv[1] if len(sys.argv) > 1 else 'hairpin.obj','w') as f:
    for v in verts: f.write("v %f %f %f\n"%v)
    for t in tris: f.write("f %d %d %d\n"%(t[0]+1,t[1]+1,t[2]+1))
print(len(verts),len(tris))
