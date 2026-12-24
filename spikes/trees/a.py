# local_maximum: threads, order of the points, chunks.
from t import *
o='/runs/a.geojson'
print('version',gdal.VersionInfo())
# 1 repeats, threads, order, chunks
for name in ('MixedConifer','Megaplot','Topography'):
    f=D+name+'.las'
    for ws in (3,5):
        k={} if name!='Topography' else {'mh':800}
        run(f,[lm(o,ws,**k)]); a=pts(o); A=feats(o)
        res=[]
        for n in (1,8,8,8):
            run(f,[lm(o,ws,**k)],n); b=pts(o); res.append(diff(a,b)+(sorted(feats(o))==sorted(A),))
        so=[]
        for s in (1,2,3):
            if f.endswith('.las'): shuffled(f,'/runs/s.las',s); run('/runs/s.las',[lm(o,ws,**k)]); so.append(diff(a,pts(o)))
        ch=[]
        for c in (50,37):
            for n in (1,8):
                run(f,[lm(o,ws,**k)],n,chunk=c); B=feats(o); ch.append((c,n)+diff(a,pts(o))+(len({x[3] for x in B})==len(B),max(x[3] for x in B)))
        print(name,ws,'tops',sum(a.values()),'heights that others have',sum(v for v in collections.Counter(z for *_,z in a.elements()).values() if v>1),'1,8,8,8 threads (missing, more, same ids)',res,'shuffled',so,'chunks',ch,flush=True)
# 2 raster
for name in ('MixedConifer','Megaplot'):
    f=D+name+'.las'
    st=lambda: [rst(),lm(o,5,connect='r')]
    run(f,st()); a=pts(o); out=[]
    for n,c in ((1,0),(8,0),(1,50),(8,50),(1,37)):
        r=run(f,st(),n,chunk=c); out.append((n,c)+diff(a,pts(o))); 
        if 'dupl' in r.stdout+r.stderr: out.append((r.stdout+r.stderr)[-200:])
    print(name,'raster tops',sum(a.values()),out,flush=True)
b=[D+f'bcts/bcts_{i}.laz' for i in (1,2)]
for st,t in (([lm(o,5,mh=330)],'points'),([rst(),lm(o,5,mh=330,connect='r')],'raster')):
    ref=None
    for n in (1,2,8,8):
        r=run(b,st,n); p=pts(o); ref=ref or p; F=feats(o)
        print('bcts',t,n,sum(p.values()),diff(ref,p),'max id',max(x[3] for x in F),(r.stdout+r.stderr)[-160:].strip(),flush=True)
# 3 attributes
run(D+'MixedConifer.las',[lm(o,5,record_attributes=True)]); print(feats(o)[:3]); print(open(o).read()[:1100])
h,r=split(D+'MixedConifer.las'); print('format',h[104]&63,'classes',np.unique(r[:,15]&31),'times',r[:3,20:28].copy().view('<f8').ravel())
run(D+'MixedConifer.las',[lm(o,3,mh=1000)]); print('none:',open(o).read() if os.path.exists(o) else 'no file')
