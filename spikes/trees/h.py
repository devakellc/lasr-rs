# Crowns without a tree, and crowns wider than the buffer of lasR.
exec(open('/runs/fh.py').read())
# lasR against itself: the cells of crowns whose tree has no feature
for f in ('MixedConifer','Megaplot'):
    A=crowns(D+f+'.las',seeds='ras'); w=len([v for v in np.unique(A[0]) if v!=-9999 and int(v) not in A[1]]); print(f,'raster seeds: against itself',same(A,A),'crowns without a feature',w,flush=True)
# wider crowns than the 10 of lasR's buffer
for f,cr,ws,mh in (('Megaplot',40,5,2),('Megaplot',40,10,2),('Megaplot',60,10,2),('MixedConifer',40,10,2)):
    A=crowns(D+f+'.las',ws=ws,cr=cr,mh=mh); print(f,'max_cr',cr,'ws',ws,'tops',len(A[1]),end=' ')
    for b in (0,20,30,40,60): print((50,b),same(A,crowns(D+f+'.las',ws=ws,cr=cr,mh=mh,chunk=50,buffer=b)),end=' ',flush=True)
    print()
