# triangulate with an output and few points, and hulls.
from t import *
gdal.PushErrorHandler('CPLQuietErrorHandler')
def J(g):
    q=ogr.CreateGeometryFromJson(g); return q if q is not None else ogr.Geometry(ogr.wkbPolygon)
mk('/runs/x.las',[(0,0,1),(50,20,9),(100,40,1)])
# few points
for n in (0,1,2,3):
    os.path.exists('/runs/t.geojson') and os.remove('/runs/t.geojson')
    r=run('/runs/x.las',[tri(out='/runs/t.geojson',filt=[f"X < {[-1,10,60,1000][n]}"])],ok=True); print('triangulate of',n,'exit',r.returncode,(r.stdout+r.stderr)[-150:])
print(open('/runs/t.geojson').read()[:900])
# hulls
u=[(x+dx,y,0) for dx in (0,30) for x in range(5) for y in range(5)]
mk('/runs/x.las',u)
def hull(f,edge,o='/runs/h.geojson',**k):
    if os.path.exists(o): os.remove(o)
    r=run(f,[tri(edge=edge),{"algoname":"hulls","uid":"h","connect":"t","output":o,"filter":[""]}],ok=True,**k); return r,[json.dumps(x['geometry']) for x in json.load(open(o))['features']] if os.path.exists(o) else None
r,G=hull('/runs/x.las',3); print('two parts',r.returncode,G); print([J(g).IsValid() for g in G])
# ring with an island
import math
def field(keep): return [(x,y,0) for x in range(21) for y in range(21) if keep(x,y)]
f=lambda x,y: max(abs(x-10),abs(y-10))
mk('/runs/x.las',field(lambda x,y: f(x,y)>=7 or f(x,y)<=2)); r,G=hull('/runs/x.las',2); print('island',r.returncode,G and [(len(json.loads(g)['coordinates']),J(g).IsValid(),J(g).Area()) for g in G])
mk('/runs/x.las',field(lambda x,y: not((3<x<8 and 3<y<8) or (7<x<12 and 7<y<12)))); r,G=hull('/runs/x.las',2); print('holes that touch',r.returncode,G and [([len(c) for c in json.loads(g)['coordinates']],J(g).IsValid(),J(g).Area()) for g in G])
r,G=hull('/runs/x.las',0.5); print('no triangle kept',r.returncode,G,(r.stdout+r.stderr)[-200:])
for c in (0,100):
    r,G=hull(D+'Topography.las',15,chunk=c); P=[J(g) for g in G]; print('Topography hull chunk',c,len(P),'areas',round(sum(p.Area() for p in P),2),'valid',[p.IsValid() for p in P],'rings',[p.GetGeometryCount() for p in P])
    if c:
        U=P[0].Buffer(0)
        for p in P[1:]: U=U.Union(p.Buffer(0))
        print('  union',U.Area())
r,G=hull(D+'Topography.las',0); print('hull of all',len(json.loads(G[0])['coordinates'][0]))
for k in ({},{'buffer':10},{'chunk':100},{'chunk':100,'buffer':10}):
    h='/runs/h.geojson'; os.path.exists(h) and os.remove(h); run(D+'Topography.las',[{"algoname":"hulls","uid":"h","output":h,"filter":[""]}],**k); P=[J(json.dumps(x['geometry'])) for x in json.load(open(h))['features']]; print('hulls alone',k,len(P),sum(p.Area() for p in P),json.load(open(h))['features'][0]['geometry']['coordinates'])
