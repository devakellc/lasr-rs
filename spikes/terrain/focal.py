# V295: the window of focal against the disc of its size.
import json, subprocess, sys
from osgeo import gdal
import numpy as np
gdal.UseExceptions()
D="/runs/"
f="/data/lasr/MixedConifer.las"
for res,size in [(0.1,0.3),(0.1,0.44),(0.1,0.45),(0.25,0.6),(0.25,0.75),(0.5,0.9),(0.5,1.0),(1,1.4),(1,2),(1,3),(2,4),(10,20)]:
    src,out=D+"in.tif",D+"out.tif"
    p={"processing":{"ncores":[1,0],"progress":False,"verbose":False},"pipeline":[
     {"algoname":"build_catalog","uid":"a0","files":[f],"buffer":0,"type":"files","output":"","filter":""},
     {"algoname":"reader","uid":"a1","filter":["-keep_xy 481260 3812920 481300 3812960"],"output":""},
     {"algoname":"rasterize","uid":"r1","res":res,"window":res,"method":["max"],"filter":[""],"output":src},
     {"algoname":"focal","uid":"r2","connect":"r1","size":size,"fun":"max","output":out,"filter":[""]}]}
    json.dump(p,open(D+"p.json","w"))
    r=subprocess.run(["lasr-run",D+"p.json","-o",D+"r.json"],capture_output=True,text=True)
    if r.returncode: print(res,size,r.stdout[-300:],r.stderr[-500:]); continue
    a=gdal.Open(src).ReadAsArray(); b=gdal.Open(out).ReadAsArray()
    # the disc as documented: cells whose centre is within size/2
    k=int(np.ceil(size/2/res))
    want=np.full(a.shape,-9999.,'f4')
    n=0
    for i in range(-k,k+1):
        for j in range(-k,k+1):
            if (i*res)**2+(j*res)**2<=(size/2)**2*(1+1e-6):
                n+=1
                s=np.full(a.shape,-9999.,'f4')
                H,W=a.shape
                s[max(0,-i):H-max(0,i),max(0,-j):W-max(0,j)]=a[max(0,i):H-max(0,-i),max(0,j):W-max(0,-j)]
                want=np.maximum(want,s)
    print(f"res {res} size {size}: cells {a.size} data in {int((a!=-9999).sum())} data out {int((b!=-9999).sum())} out==in {bool((a==b).all())} disc of {n} cells, equals lasR in {int((want==b).sum())}")
