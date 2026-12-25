# Trees that lasR loses: tops beside the box of a file, and tops that share a number.
exec(open('/runs/fh.py').read())
a,by=crowns(D+'Megaplot.las',seeds='ras'); r,gt=ras(g); b=np.frombuffer(open(D+'Megaplot.las','rb').read(227),'<f8',6,179); has=set(by)
for v in np.unique(a):
    if v==-9999 or int(v) in has: continue
    w=np.argwhere(a==v); z=[(gt[0]+(c+.5),gt[3]-(i+.5)) for i,c in w]; out=[p for p in z if p[0]<b[1] or p[0]>b[0] or p[1]<b[3] or p[1]>b[2]]
    print('crown',int(v),'without a feature, cells',len(w),'of which with a centre beyond the box',len(out))
def count(st,o,**k):
    if os.path.exists(o): os.remove(o)
    run(B,st,**k); d=ogr.Open(o); return d.GetLayer(0).GetFeatureCount()
for name,c in (('by file',0),('in one chunk',5000)): print('four tiles',name,[(e,count([rst(filt=["ReturnNumber == 1"]),lm('/runs/m.'+e,5,mh=330,connect='r')],'/runs/m.'+e,chunk=c)) for e in ('geojson','gpkg')])
