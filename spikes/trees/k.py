# The points whose features differ with a buffer of 5 m and more.
from t import *
exec(open('/runs/xb.py').read())
S={"algoname":"svd","uid":"v","k":10,"r":0,"features":"*","always_up":False,"filter":[""],"output":""}
W={"algoname":"write_las","uid":"w","output":"/runs/v.las","filter":[""],"keep_buffer":False}
f=D+'MixedConifer.las'
def go(**q): run(f,[S,W],**q); return xb('/runs/v.las')
A=go(); q=A['key'][:,:12].copy().view('<i4').astype(float)*np.frombuffer(open(f,'rb').read(155),'<f8',3,131)
at={bytes(k):i for i,k in enumerate(A['key'])}
for b in (5,10,20,60):
    B=go(chunk=50,buffer=b); ix=np.array([at[bytes(k)] for k in B['key']])
    bad=np.flatnonzero(~np.isclose(A['eigensum'][ix],B['eigensum'],rtol=1e-5))
    for i in bad: d=np.sort(np.linalg.norm(q-q[ix[i]],axis=1)); print('buffer',b,'point',ix[i],'distances 9 to 12:',d[8:12])
