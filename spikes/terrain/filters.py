# V301: the filter of the stages that classify noise. And places that hold several points.
import json,subprocess
from compare import *
f='/data/lasr/Topography.las'; o=las(f)
def go(name, st, nc=1, extra=[]):
    out=f'/runs/f3_{name}.las'
    p={"processing":{"ncores":[nc,0],"progress":False,"verbose":False},"pipeline":[
     {"algoname":"build_catalog","uid":"a0","files":[f],"buffer":0,"type":"files","output":"","filter":""},
     {"algoname":"reader","uid":"a1","filter":[""],"output":""},*st,
     {"algoname":"write_las","uid":"w1","output":out,"filter":[""],"keep_buffer":False}]}
    json.dump(p,open('/runs/p.json','w'))
    r=subprocess.run(["lasr-run",'/runs/p.json','-o','/runs/r.json'],capture_output=True,text=True,timeout=60)
    if r.returncode: print(name,(r.stdout+r.stderr)[-300:]); return None
    return las(out)
F=["Classification == 2"]
for n,s in (("sor",{"algoname":"classify_with_sor","uid":"s","k":8,"m":1,"class":18,"filter":F}),("ipf",{"algoname":"classify_with_ipf","uid":"s","radius":2.0,"n":3,"class":18,"filter":F}),("ivf",{"algoname":"classify_with_ivf","uid":"s","res_x":5.0,"res_y":5.0,"res_z":5.0,"n":6,"class":18,"filter":F})):
    a=go(n,[s])
    if a: c=a[1]; print(n,'class 18:',int((c==18).sum()),'of which not of class 2 before:',int(((c==18)&(o[1]!=2)).sum()))
for m in (0,1,3):
  for F in ([""],["Classification == 2"]):
    a=go("sor",[{"algoname":"classify_with_sor","uid":"s","k":8,"m":m,"class":18,"filter":F}])
    if a: c=a[1]; print('sor m',m,F,'class 18:',int((c==18).sum()),'not of class 2:',int(((c==18)&(o[1]!=2)).sum()))
for n in ('/runs/dense.las','/data/lasr/MixedConifer.las',f):
    b=open(n,'rb').read(); u=lambda o,k:int.from_bytes(b[o:o+k],'little'); off,l,fm=u(96,4),u(105,2),b[104]&63
    r=np.frombuffer(b,np.uint8,(len(b)-off)//l*l,off).reshape(-1,l); z=r[:,:12].copy().view('<i4')
    first=(r[:,14]&(15 if fm>5 else 7))==1; c=r[:,16] if fm>5 else r[:,15]&31
    for nm,k in (('first returns',first),('ground',c==2)):
        q=z[k]; _,i,cnt=np.unique(q[:,:2],axis=0,return_inverse=True,return_counts=True); i=i.ravel()
        lo=np.full(len(cnt),2**31-1); hi=np.full(len(cnt),-2**31); np.minimum.at(lo,i,q[:,2]); np.maximum.at(hi,i,q[:,2])
        print(n.split('/')[-1],nm,len(q),'places with several points',int((cnt>1).sum()),'with another Z',int((hi>lo).sum()),'largest difference in steps',int((hi-lo).max()))
