# What the order of the points changes in lasR's spikefree and PTD, on one
# thread; which point PTD leaves out; how full `max` rasters are. Run like run.sh.
import json,subprocess
from compare import *
def go(f,st,out,write=True):
    p={"processing":{"ncores":[1,0],"progress":False,"verbose":False},"pipeline":[
     {"algoname":"build_catalog","uid":"a0","files":[f],"buffer":0,"type":"files","output":"","filter":""},
     {"algoname":"reader","uid":"a1","filter":[""],"output":""},*st]}
    if write: p["pipeline"].append({"algoname":"write_las","uid":"w1","output":out,"filter":[""],"keep_buffer":False})
    json.dump(p,open('/runs/o.json','w'))
    r=subprocess.run(["lasr-run",'/runs/o.json','-o','/runs/o_r.json'],capture_output=True,text=True)
    if r.returncode: raise SystemExit((r.stdout+r.stderr)[-400:])
def split(f):
    b=open(f,'rb').read(); u=lambda o,n:int.from_bytes(b[o:o+n],'little'); off,l=u(96,4),u(105,2)
    n=(len(b)-off)//l; return b[:off],np.frombuffer(b,np.uint8,n*l,off).reshape(n,l)
def put(f,h,r):
    h=bytearray(h); n=len(r); h[107:111]=n.to_bytes(4,'little')
    if h[25]>=4: h[247:255]=n.to_bytes(8,'little')
    open(f,'wb').write(bytes(h)+r.tobytes())
SF=lambda o:[{"algoname":"spikefree","uid":"s","res":0.5,"freeze_distance":1.0,"height_buffer":0.5,"output":o,"filter":[""]}]
PT=[{"algoname":"classify_with_ptd","uid":"s","distance":2.0,"angle":30.0,"res":10.0,"spacing":0.25,"max_iter":50,"class":2,"output":"","filter":[""]}]
rng=np.random.default_rng(1)
for name,f in (('Topography','/data/lasr/Topography.las'),('MixedConifer','/data/lasr/MixedConifer.las'),('square','/runs/dense.las')):
    h,r=split(f); z=r[:,8:12].copy().view('<i4')[:,0]
    _,first,cnt=np.unique(z,return_index=True,return_counts=True)
    print(name,'points',len(z),'of class 7',int((las(f)[1]==7).sum()),'whose height no other has',int((cnt==1).sum()),'heights',len(cnt))
    for kind,q in (('all',r),('one point of each height',r[np.sort(first)])):
        res=[]
        for k in range(4):
            s=q if k==0 else q[rng.permutation(len(q))]
            put('/runs/o.las',h,s); go('/runs/o.las',SF(f'/runs/o_{k}.tif'),'',False)
            go('/runs/o.las',PT,'/runs/o_out.las'); a,c,_=las('/runs/o_out.las')
            key=np.c_[split('/runs/o_out.las')[1][:,:15],c]; res.append(({bytes(x[:15]) for x in key if x[15]==2},{bytes(x[:15]) for x in key if x[15]==7}))
        print(f' {kind}, {len(q)} points')
        for k in (1,2,3): print('  spikefree order',k,cmp('/runs/o_0.tif',f'/runs/o_{k}.tif'))
        for k in range(1,len(res)): print('  ptd order',k,'class 2:',len(res[0][0]),'other',len(res[0][0]^res[k][0]),'class 7:',len(res[0][1]),'other',len(res[0][1]^res[k][1]))
# 100 points about 10 m apart, each alone in its cells and so a seed, and no
# iteration: every point should be ground
h,r=split('/data/lasr/Topography.las'); r=r[:100].copy(); g=np.arange(100); sx=np.frombuffer(h,'<f8',3,131)[0]
q=np.round(np.c_[(g%10)*10+5+rng.uniform(-1,1,100),(g//10)*10+5+rng.uniform(-1,1,100),rng.uniform(0,.1,100)]/sx).astype('<i4')
r[:,:12]=q.view(np.uint8).reshape(100,12); r[:,15]=1
h=bytearray(h); h[179:227]=np.c_[q.max(0),q.min(0)].ravel().astype('<f8').__mul__(sx).__add__(np.repeat(np.frombuffer(bytes(h),'<f8',3,155),2)).tobytes()
for it in (0,50):
    PT[0]['max_iter']=it; put('/runs/field.las',h,r); go('/runs/field.las',PT,'/runs/field_out.las'); z,c,s=las('/runs/field_out.las')
    print('field of 100, max_iter',it,'ground',int((c==2).sum()),'left out',(z[c!=2][:,:2]*s[0]).round(2).tolist(),'the two westernmost',(q[np.argsort(q[:,0])[:2],:2]*sx).round(2).tolist())
for f in ('/data/lasr/Topography.las','/data/lasr/MixedConifer.las'):
    for res in (0.5,1,2,3,5):
        o='/runs/m.tif'; go(f,[{"algoname":"rasterize","uid":"r","res":res,"window":res,"method":["max"],"filter":[""],"output":"/runs/m0.tif"},{"algoname":"pit_fill","uid":"p","connect":"r","lap_size":3,"thr_lap":0.1,"thr_spk":-0.1,"med_size":3,"dil_radius":0,"output":o,"filter":[""]}],'',False)
        a=gdal.Open('/runs/m0.tif').ReadAsArray(); b=gdal.Open(o).ReadAsArray(); print(f.split('/')[-1],'max',res,'cells',a.size,'with data',int((a!=-9999).sum()),'after pit_fill',int((b!=-9999).sum()))
