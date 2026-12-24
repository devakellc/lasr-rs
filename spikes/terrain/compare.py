# Compares the runs of two.R with each other.
import sys, glob, re, os
import numpy as np
from osgeo import gdal
gdal.UseExceptions()
def las(f):
    b=open(f,'rb').read(); u=lambda o,n:int.from_bytes(b[o:o+n],'little')
    off,fmt,l=u(96,4),b[104]&63,u(105,2)
    n=(len(b)-off)//l
    r=np.frombuffer(b,np.uint8,n*l,off).reshape(n,l)
    z=r[:,:12].copy().view('<i4').reshape(n,3); sc=np.frombuffer(b,'<f8',3,131)
    c=r[:,16] if fmt>=6 else r[:,15]&31
    return z,c,sc
def cmp(x,y):
    if x.endswith('tif'):
        a,b=(gdal.Open(f).ReadAsArray().astype('f8') for f in (x,y))
        if a.shape!=b.shape: return f"shapes {a.shape} {b.shape}"
        na,nb=a==-9999,b==-9999; both=~na&~nb; d=np.abs(a-b)[both]; d=d if d.size else np.zeros(1)
        return f"cells {a.size} data {int((~na).sum())} no-data differs {int((na!=nb).sum())} differ {int((d>0).sum())} max {d.max():.3g} >1e-5 {int((d>1e-5).sum())} >1e-3 {int((d>1e-3).sum())} >0.01 {int((d>.01).sum())} >0.1 {int((d>.1).sum())}"
    (za,ca,sc),(zb,cb,_)=las(x),las(y)
    if len(ca)!=len(cb): return f"points {len(ca)} {len(cb)}"
    d=np.abs(za[:,2].astype('i8')-zb[:,2]); 
    return f"points {len(ca)} class differs {int((ca!=cb).sum())} (class 2: {int((ca==2).sum())}, {int((cb==2).sum())}; 7/18: {int(np.isin(ca,[7,18]).sum())}, {int(np.isin(cb,[7,18]).sum())}) Z differs {int((d>0).sum())} max {d.max()} steps of {sc[2]}"
if __name__=='__main__':
    D='/runs/'
    names=sorted({re.sub(r'_[a-z]_\d+(\.\w+)$',r'\1',os.path.basename(f)) for f in glob.glob(D+'*_*_*.*')})
    for n in names:
        s,e=n.rsplit('.',1)
        for p,q in (('a_1','b_1'),('a_1','a_8'),('a_8','b_8')):
            x,y=f"{D}{s}_{p}.{e}",f"{D}{s}_{q}.{e}"
            if os.path.exists(x) and os.path.exists(y): print(s,p,q,cmp(x,y))
