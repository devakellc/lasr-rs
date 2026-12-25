# hulls of parts, islands and holes, and in chunks.
from t import *
gdal.PushErrorHandler('CPLQuietErrorHandler')
def hull(f,edge,o='/runs/h.geojson',filt=["Classification == 2"],**k):
    for q in (o,'/runs/t.geojson'):
        if os.path.exists(q): os.remove(q)
    r=run(f,[tri(edge=edge,out='/runs/t.geojson',filt=filt),{"algoname":"hulls","uid":"h","connect":"t","output":o,"filter":[""]}],ok=True,**k); return r,[x['geometry'] for x in json.load(open(o))['features']] if os.path.exists(o) else None
def show(t,off=(0,0),filt=["Classification == 2"],edge=3,pts=None):
    r,G=hull('/runs/x.las',edge,filt=filt)
    T=ogr.CreateGeometryFromJson(json.dumps(json.load(open('/runs/t.geojson'))['features'][0]['geometry'])) if r.returncode==0 else None
    for g in G or []:
        p=ogr.CreateGeometryFromJson(json.dumps(g)); print(t,r.returncode,'triangles',T.GetGeometryCount(),round(T.Area(),2),'hull area',round(p.Area(),2),'valid',p.IsValid(),'rings',[(len(c),c[0]) for c in g['coordinates']][:6])
O=np.array([500000,4000000,0])
u=np.array([(x+dx,y,0) for dx in (0,30) for x in range(5) for y in range(5)],float)
rng=np.random.default_rng(3)
j=lambda a: np.asarray(a,float)+np.c_[rng.uniform(-.1,.1,(len(a),2)),np.zeros(len(a))]
for off in (0*O,O):
    mk('/runs/x.las',j(u)+off,off=tuple(off)); show(f'two parts {off[0]}')
    mk('/runs/x.las',u+off,off=tuple(off)); show(f'two parts, lattice {off[0]}'); show(f'the same, no filter {off[0]}',filt=[""])
def field(keep): return j([(x,y,0) for x in range(21) for y in range(21) if keep(x,y)])
f=lambda x,y: max(abs(x-10),abs(y-10))
mk('/runs/x.las',field(lambda x,y: f(x,y)>=7 or f(x,y)<=2)+O,off=tuple(O)); show('island',edge=2)
mk('/runs/x.las',field(lambda x,y: not((3<x<8 and 3<y<8) or (7<x<12 and 7<y<12)))+O,off=tuple(O)); show('holes',edge=2)
mk('/runs/x.las',field(lambda x,y: (x<=10 and y<=10) or (x>=10 and y>=10))+O,off=tuple(O)); show('two squares that touch at a point',edge=1.7)
