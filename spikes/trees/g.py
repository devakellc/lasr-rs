# svd and neighborhood_metrics.
from t import *
gdal.PushErrorHandler('CPLQuietErrorHandler')
exec(open('/runs/xb.py').read())
def svd(k=0,r=0,f='*',**q): return {"algoname":"svd","uid":"v","k":k,"r":r,"features":f,"always_up":False,"filter":[""],"output":"",**q}
W=lambda o:{"algoname":"write_las","uid":"w","output":o,"filter":[""],"keep_buffer":False}
N=['lambda1','lambda2','lambda3','anisotropy','planarity','sphericity','linearity','omnivariance','curvature','eigensum','inclination','normalX','normalY','normalZ']
def go(f,k,r,**q):
    run(f,[svd(k,r),W('/runs/v.las')],**q); return xb('/runs/v.las')
f=D+'MixedConifer.las'
A=go(f,10,0); print({n:(float(np.nanmin(A[n])),float(np.nanmax(A[n])),int(np.isnan(A[n]).sum())) for n in N})
B_=go(f,10,0,n=8)
def cmpv(A,B,t=1e-5):
    ka={bytes(k):i for i,k in enumerate(A['key'])}; ix=np.array([ka[bytes(k)] for k in B['key']]); r={}
    for n in N+['coeff00']:
        a,b=A[n][ix].astype(float),B[n].astype(float); r[n]=int((~(np.isclose(a,b,rtol=t,atol=1e-6)|(np.isnan(a)&np.isnan(b)))).sum())
    return r
print('8 threads',cmpv(A,B_))
for b in (0,1,2,5,10): print('chunks of 50, buffer',b,cmpv(A,go(f,10,0,chunk=50,buffer=b)))
# few, on a plane, on a line, at one place
rng=np.random.default_rng(1); O=np.array([500000,4000000,0.])
for t,p in (('plane',np.c_[rng.integers(0,1000,(200,2))/100,np.zeros(200)]),('line',np.c_[np.arange(50)*.1,np.zeros((50,2))]),('one place',np.ones((20,3))),('one',np.ones((1,3))),('two',np.array([(0,0,0),(1,1,1.)]))):
    mk('/runs/x.las',p+O,off=tuple(O)); X=go('/runs/x.las',8,0); print(t,{n:[None if np.isnan(z) else float(f'{z:.3g}') for z in X[n][:4]] for n in N})
# neighbours of tops
J='/runs/n.geojson'
nn=lambda **q:{"algoname":"neighborhood_metrics","uid":"n","connect":"lm","k":10,"r":0,"metrics":["count","z_mean"],"output":J,"filter":[""],**q}
def nm(f,st,**k):
    for q in (J,'/runs/l.geojson'):
        if os.path.exists(q): os.remove(q)
    run(f,st,**k); return json.load(open(J))['features']
F=nm(f,[lm('/runs/l.geojson',5),nn()]); print('metrics',len(F),json.dumps(F[0]))
key=lambda F: {tuple(x['geometry']['coordinates'][:2]):x['properties']['z_mean'] for x in F}
for c,b in ((50,0),(50,10)):
    G=nm(f,[lm('/runs/l.geojson',5),nn()],chunk=c,buffer=b); a,g=key(F),key(G); print('chunks',c,b,len(G),'places',len(g),'other values',sum(a.get(k)!=v for k,v in g.items()))
F=nm(f,[lm('/runs/l.geojson',5),nn(k=0,r=4.)]); print('radius 4: counts',sorted({x['properties']['count'] for x in F})[-3:])
F=nm(f,[rst(),lm('/runs/l.geojson',5,connect='r'),nn(k=0,r=.01)]); print('nothing near',open(J).read()[180:520])
