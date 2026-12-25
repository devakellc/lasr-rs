# Tops of four tiles by file, and crowns by threads, chunks and buffers.
from t import *
gdal.PushErrorHandler('CPLQuietErrorHandler')
B=[D+f'bcts/bcts_{i}.laz' for i in (1,2,3,4)]
o='/runs/f.gpkg'; g='/runs/f.tif'
def rm():
    for q in (o,g):
        if os.path.exists(q): os.remove(q)
def raw(f): return [(x.get('id'),*x['geometry']['coordinates']) for x in json.load(open(f))['features']]
J='/runs/f.geojson'
def tops(files,st,**k):
    if os.path.exists(J): os.remove(J)
    run(files,st,**k); return collections.Counter((round(a,2),round(b,2),round(c,2)) for _,a,b,c in raw(J))
for t,st in (('points',lambda:[lm(J,5,mh=330)]),('raster',lambda:[rst(filt=["ReturnNumber == 1"]),lm(J,5,mh=330,connect='r')])):
    one=tops(B,st(),chunk=5000); fl=tops(B,st()); print('bcts',t,'one chunk',sum(one.values()),len(one),'by file',sum(fl.values()),len(fl),'missing, more',diff(collections.Counter(set(one)),collections.Counter(set(fl))),flush=True)
# crowns
def crowns(f,ws=5,cr=20,mh=2,seeds='pts',res=1,**k):
    rm(); st=[rst(res=res),lm('/runs/f.geojson',ws,mh=mh,**({'connect':'r'} if seeds!='pts' else {})),{"algoname":"region_growing","uid":"g","connect1":"r","connect2":"lm","th_tree":mh,"th_seed":0.45,"th_cr":0.55,"max_cr":cr,"output":g,"filter":[""]}]
    if os.path.exists(J): os.remove(J)
    run(f,st,**k); R=raw(J); a,_=ras(g); by=collections.defaultdict(set)
    for i,x,y,z in R: by[i].add((round(x,2),round(y,2)))
    return a,by
def same(A,B):
    a,ia=A; b,ib=B; ids=0; d=0
    ka=np.empty(a.shape,object); n=0; both=0
    for r in range(a.shape[0]):
        for c in range(a.shape[1]):
            u,v=a[r,c],b[r,c]
            if u==-9999 and v==-9999: continue
            n+=1
            if u==-9999 or v==-9999 or not (ia[int(u)]&ib[int(v)]): d+=1
    return d,n
for f in ('MixedConifer','Megaplot'):
    for seeds in ('pts','ras'):
        A=crowns(D+f+'.las',seeds=seeds); print(f,seeds,'tops',len(A[1]),'crowns',len(np.unique(A[0]))-1,'cells',(A[0]!=-9999).sum(),end=' ')
        print('8 threads',same(A,crowns(D+f+'.las',seeds=seeds,n=8)),end=' ')
        for c in (50,100):
            for b in (0,10,20,30,40,60): print((c,b),same(A,crowns(D+f+'.las',seeds=seeds,chunk=c,buffer=b)),end=' ')
        print(flush=True)
