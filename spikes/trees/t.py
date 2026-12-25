# Helpers: pipelines, features, rasters and made LAS files.
import json,subprocess,os,struct,collections,itertools,sys
import numpy as np
from osgeo import gdal,ogr
gdal.UseExceptions()
D='/data/lasr/'
def run(files,stages,n=1,chunk=0,buffer=0,filt=[""],name='p',ok=False,proc=None):
    p={"processing":{"ncores":proc or [n,0],"progress":False,"verbose":False},"pipeline":[
     {"algoname":"build_catalog","uid":"a0","files":files if isinstance(files,list) else [files],"buffer":buffer,"chunk":chunk,"type":"files","output":"","filter":""},
     {"algoname":"reader","uid":"a1","filter":filt,"output":""},*stages]}
    json.dump(p,open(f'/runs/{name}.json','w'))
    r=subprocess.run(["lasr-run",f'/runs/{name}.json','-o',f'/runs/{name}_r.json'],capture_output=True,text=True)
    if r.returncode and not ok: raise SystemExit(f'{name} {r.returncode} '+(r.stdout+r.stderr)[-600:])
    return r
def lm(out,ws=3,**k): return {"algoname":"local_maximum","uid":k.pop('uid','lm'),"ws":ws,"min_height":k.pop('mh',2),"filter":k.pop('filt',[""]),"use_attribute":"Z","record_attributes":False,"store_in_attribute":"","output":out,**k}
def feats(f):
    ds=ogr.Open(f); l=ds.GetLayer(0); r=[]
    for x in l:
        g=x.GetGeometryRef(); r.append((g.GetX(),g.GetY(),g.GetZ(),x.GetFID(),x.items()))
    return r
def pts(f): return collections.Counter((round(a,3),round(b,3),round(c,3)) for a,b,c,_,_ in feats(f))
def diff(a,b): return sum((a-b).values()),sum((b-a).values())
def ras(f):
    d=gdal.Open(f); return d.ReadAsArray(),d.GetGeoTransform()
def split(f):
    b=open(f,'rb').read(); u=lambda o,n:int.from_bytes(b[o:o+n],'little'); off,l=u(96,4),u(105,2)
    n=(len(b)-off)//l; return b[:off],np.frombuffer(b,np.uint8,n*l,off).reshape(n,l)
H,R=split(D+'MixedConifer.las')
def mk(f,xyz,off=(0,0,0),cls=2,scale=0.01):
    "a LAS file of points with the record of MixedConifer"
    lax=f.rsplit('.',1)[0]+'.lax'
    if os.path.exists(lax): os.remove(lax) # lasR writes one, and reads it for another file of this name
    xyz=np.asarray(xyz,float); q=np.round((xyz-np.array(off))/scale).astype('<i4'); n=len(q)
    r=np.repeat(R[:1],n,0).copy(); r[:,:12]=q.view(np.uint8).reshape(n,12); r[:,15]=cls
    h=bytearray(H); h[107:111]=n.to_bytes(4,'little'); h[111:115]=n.to_bytes(4,'little'); h[115:131]=bytes(16)
    h[131:155]=np.full(3,scale,'<f8').tobytes(); h[155:179]=np.array(off,'<f8').tobytes()
    c=q*scale+np.array(off); h[179:227]=np.c_[c.max(0),c.min(0)].ravel().astype('<f8').tobytes()
    open(f,'wb').write(bytes(h)+r.tobytes())
def shuffled(f,g,seed):
    h,r=split(f); open(g,'wb').write(h+r[np.random.default_rng(seed).permutation(len(r))].tobytes())
def tri(uid='t',edge=0,out='',filt=["Classification == 2"]): return {"algoname":"triangulate","uid":uid,"max_edge":edge,"filter":filt,"use_attribute":"Z","output":out}
def rst(uid='r',res=1,out='',m='max',filt=[""],**k): return {"algoname":"rasterize","uid":uid,"res":res,"window":res,"method":[m],"filter":filt,"output":out,**k}
