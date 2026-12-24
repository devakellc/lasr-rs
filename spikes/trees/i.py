# Tops and crowns by the rules of FX-30 and FX-33, against those of lasR.
exec(open('/runs/fh.py').read())
# tops of a raster by both rules, and crowns by the rules as the specification has them
def both(z,gt,d,mh):
    k=int(d/2/gt)+1; W=[(r,c) for r in range(-k,k+1) for c in range(-k,k+1) if (r or c) and (r*r+c*c)*gt*gt<d*d/4]
    R,C=z.shape; a=set(); b=set()
    for r in range(R):
        for c in range(C):
            v=z[r,c]
            if v==-9999 or v<mh: continue
            hi=False; ga=gb=True
            for i,j in W:
                p,q=r+i,c+j
                if 0<=p<R and 0<=q<C and z[p,q]!=-9999:
                    if z[p,q]>v: hi=True; break
                    if z[p,q]==v:
                        if (p,q) in a: ga=False
                        if (p,q)<(r,c): gb=False
            if hi: continue
            if ga: a.add((r,c))
            if gb: b.add((r,c))
    return a,b
def grow(z,seeds,th_tree,lim=min,th_seed=.45,th_cr=.55,max_cr=20,res=1.):
    lab=-np.ones(z.shape,int); S={}
    for r,c,h in sorted(seeds): S[r,c]=h
    reg={k:[[k],round(float(h),3),float(z[k]),n] for n,(k,h) in enumerate(S.items())}
    order=sorted(reg)
    for n,k in enumerate(order): lab[k]=n
    D2=(max_cr/2)**2; R,C=z.shape; grown=True
    while grown:
        grown=False
        for n,k in enumerate(order):
            g=reg[k]; hs=g[1]
            for (r,c) in list(g[0]):
                m=g[2]/len(g[0])
                for p,q in ((r-1,c),(r,c-1),(r,c+1),(r+1,c)):
                    if not(0<=p<R and 0<=q<C) or lab[p,q]>=0 or z[p,q]==-9999: continue
                    v=float(z[p,q])
                    if v>th_tree and v>lim(hs*th_seed,m*th_cr) and v<=hs*1.05 and ((p-k[0])**2+(q-k[1])**2)*res*res<D2:
                        lab[p,q]=n; g[0].append((p,q)); g[2]+=v; grown=True
    return lab,order
def cellsof(f,**k):
    o='/runs/h.tif'
    if os.path.exists(o): os.remove(o)
    run(f,[{**rst(res=1),"output":o}],**k); return ras(o)
for f in ('MixedConifer','Megaplot'):
    z,G=cellsof(D+f+'.las')
    for w in (3,5,10):
        a,b=both(z,1.,w,2); print(f,'raster ws',w,'lasR rule',len(a),'window alone',len(b),'both',len(a&b),flush=True)
    a,b=both(z,1.,5,2); la,oa=grow(z,[(r,c,z[r,c]) for r,c in a],2); lb,ob=grow(z,[(r,c,z[r,c]) for r,c in b],2)
    A=crowns(D+f+'.las',seeds='ras'); L=A[0]
    def cmpl(l,o,L):
        m={}; bad=0
        for n,k in enumerate(o): m[n]=L[k]
        for r in range(L.shape[0]):
            for c in range(L.shape[1]):
                x=-9999 if l[r,c]<0 else m[l[r,c]]
                bad+=x!=L[r,c]
        return bad
    lc,oc=grow(z,[(r,c,z[r,c]) for r,c in a],2,lim=max); print(f,'both limits instead of the lower: cells',cmpl(lc,oc,L),'of',(L!=-9999).sum(),'in a crown there',(lc>=0).sum()); print(f,'crowns grown here, cells that differ from lasR: its tops',cmpl(la,oa,L),'tops by the window alone',cmpl(lb,ob,L),flush=True)
