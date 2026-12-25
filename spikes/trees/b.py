# local_maximum: numbers, edges, copies, recorded attributes, two files.
from t import *
gdal.PushErrorHandler('CPLQuietErrorHandler')
def raw(f): return [(x.get('id'),*x['geometry']['coordinates']) for x in json.load(open(f))['features']]
o='/runs/b.geojson'
def dup(R): 
    c=collections.Counter(x[0] for x in R); return [x for x in R if c[x[0]]>1][:4]
for tag,st,f in (('pts',lambda:[lm(o,3)],'Megaplot'),('ras',lambda:[rst(),lm(o,5,connect='r')],'MixedConifer'),('ras',lambda:[rst(),lm(o,5,connect='r')],'Megaplot')):
    for n,c in ((1,0),(8,0),(1,50),(8,50)):
        run(D+f+'.las',st(),n,chunk=c); R=raw(o); print(tag,f,n,c,len(R),dup(R))
run([D+f'bcts/bcts_{i}.laz' for i in (1,2)],[lm(o,5,mh=330)],8); R=raw(o); print('bcts',len(R),dup(R))
# two copies of a point
mk('/runs/x.las',[(0,0,5),(0,0,5),(3,0,9),(10,10,8),(10,10,7)])
run('/runs/x.las',[lm(o,3)]); print('two copies',raw(o))
# two files whose offsets differ, the same stored numbers
g=[(1,1,5),(20,20,9),(40,40,7)]
mk('/runs/x1.las',g); mk('/runs/x2.las',np.array(g)+[1000,0,1],off=(1000,0,0))
for e in ('geojson','gpkg'):
    q='/runs/b2.'+e
    if os.path.exists(q): os.remove(q)
    r=run(['/runs/x1.las','/runs/x2.las'],[lm(q,3)]); print(e,'of 6 tops',len(feats(q)),[x[3] for x in feats(q)],r.stdout[-160:])
q='/runs/b3.gpkg'; r=run([D+f'bcts/bcts_{i}.laz' for i in (1,2,3,4)],[rst(),lm(q,5,mh=330,connect='r')]); a=len(feats(q)); r2=run([D+f'bcts/bcts_{i}.laz' for i in (1,2,3,4)],[rst(),lm(o,5,mh=330,connect='r')]); print('bcts 4 raster gpkg',a,r.stdout[-200:],'geojson',len(raw(o)))
# the edge of a chunk
mk('/runs/x.las',[(0,0,1),(50,20,9),(100,40,1)])
for c in (0,50):
  for e in ('geojson','gpkg'):
    q='/runs/b4.'+e
    if os.path.exists(q): os.remove(q)
    run('/runs/x.las',[lm(q,3,mh=0)],chunk=c); print('edge',c,e,[x[:4] for x in feats(q)])
# few points
for n in (0,1,2,3):
    r=run('/runs/x.las',[tri(out='/runs/t.geojson',filt=[f"X < {[-1,10,60,1000][n]}"])],ok=True); print('triangulate of',n,'exit',r.returncode,(r.stdout+r.stderr)[-150:])
print(open('/runs/t.geojson').read())
# hulls
u=[(x+dx,y,0) for dx in (0,30) for x in range(5) for y in range(5)]
mk('/runs/x.las',u)
def hull(f,edge,o='/runs/h.geojson',**k):
    if os.path.exists(o): os.remove(o)
    r=run(f,[tri(edge=edge),{"algoname":"hulls","uid":"h","connect":"t","output":o,"filter":[""]}],ok=True,**k); return r,[json.dumps(x['geometry']) for x in json.load(open(o))['features']] if os.path.exists(o) else None
r,G=hull('/runs/x.las',3); print('two parts',r.returncode,G,[ogr.CreateGeometryFromJson(g).IsValid() for g in G])
# ring with an island
import math
def field(keep): return [(x,y,0) for x in range(21) for y in range(21) if keep(x,y)]
f=lambda x,y: max(abs(x-10),abs(y-10))
mk('/runs/x.las',field(lambda x,y: f(x,y)>=7 or f(x,y)<=2)); r,G=hull('/runs/x.las',2); print('island',r.returncode,G and [(len(json.loads(g)['coordinates']),ogr.CreateGeometryFromJson(g).IsValid(),ogr.CreateGeometryFromJson(g).Area()) for g in G])
mk('/runs/x.las',field(lambda x,y: not((3<x<8 and 3<y<8) or (7<x<12 and 7<y<12)))); r,G=hull('/runs/x.las',2); print('holes that touch',r.returncode,G and [([len(c) for c in json.loads(g)['coordinates']],ogr.CreateGeometryFromJson(g).IsValid(),ogr.CreateGeometryFromJson(g).Area()) for g in G])
r,G=hull('/runs/x.las',0.5); print('no triangle kept',r.returncode,G,(r.stdout+r.stderr)[-200:])
for c in (0,100):
    r,G=hull(D+'Topography.las',15,chunk=c); P=[ogr.CreateGeometryFromJson(g) for g in G]; print('Topography hull chunk',c,len(P),'areas',round(sum(p.Area() for p in P),2),'valid',[p.IsValid() for p in P],'rings',[p.GetGeometryCount() for p in P])
    if c:
        U=P[0].Buffer(0)
        for p in P[1:]: U=U.Union(p.Buffer(0))
        print('  union',U.Area())
r,G=hull(D+'Topography.las',0); print('hull of all',len(json.loads(G[0])['coordinates'][0]))
for k in ({},{'buffer':10},{'chunk':100},{'chunk':100,'buffer':10}):
    h='/runs/h.geojson'; run(D+'Topography.las',[{"algoname":"hulls","uid":"h","output":h,"filter":[""]}],**k); P=[ogr.CreateGeometryFromJson(json.dumps(x['geometry'])) for x in json.load(open(h))['features']]; print('hulls alone',k,len(P),sum(p.Area() for p in P),json.load(open(h))['features'][0]['geometry']['coordinates'])
