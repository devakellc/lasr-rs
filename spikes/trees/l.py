# The rules of FX-35 in numpy, against the svd of lasR.
exec(open('/runs/k.py').read().split('at={')[0])
n=len(q); L=np.zeros((n,3)); N=np.zeros((n,3)); tie=np.zeros(n,bool)
for i in range(0,n,200):
    d=((q[i:i+200,None]-q[None])**2).sum(2); o=np.argpartition(d,11,axis=1)[:,:12]; e=np.take_along_axis(d,o,1); w=np.argsort(e,axis=1); o=np.take_along_axis(o,w,1); e=np.take_along_axis(e,w,1)
    tie[i:i+200]=np.isclose(e[:,9],e[:,10],rtol=1e-9); p=q[o[:,:10]]-q[i:i+200,None]; p=p-p.mean(1,keepdims=True); v,u=np.linalg.eigh(np.einsum('nki,nkj->nij',p,p)/9); L[i:i+200]=v[:,::-1]; N[i:i+200]=u[:,:,0]
ok=~tie; T=L.sum(1); print('points',n,'with a tie at the tenth',tie.sum())
F={'lambda1':L[:,0],'lambda2':L[:,1],'lambda3':L[:,2],'anisotropy':(L[:,0]-L[:,2])/L[:,0],'planarity':(L[:,1]-L[:,2])/L[:,0],'sphericity':L[:,2]/L[:,0],'linearity':(L[:,0]-L[:,1])/L[:,0],'omnivariance':np.cbrt(L.prod(1)),'curvature':L[:,2]/T,'eigensum':T}
for k,v in F.items(): r=np.abs(A[k]-v)[ok]/np.abs(v[ok]); print(k,'largest relative difference',f'{r.max():.2g}','above 1e-5:',(r>1e-5).sum())
c=np.abs(sum(N[:,j]*A['normal'+'XYZ'[j]] for j in range(3)))[ok]; a=np.degrees(np.arccos(np.clip(np.abs(N[:,2]),0,1)))[ok]; b=A['inclination'][ok]
print('normal: largest 1 - |cos|',f'{(1-c).max():.2g}','inclination, up to 180 - it:',f'{np.minimum(abs(a-b),abs(180-a-b)).max():.2g}')
