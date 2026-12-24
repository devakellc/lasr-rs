# Compares the results of chunks.R.
from compare import *
D='/runs/f5_'
for b in (20,40,80,160): print('dtm whole / chunks of 100, buffer',b,cmp(D+'w.tif',f'{D}{b}.tif'))
a,_,_=las(D+'w.las')
for b in (20,80):
    q,_,_=las(f'{D}{b}.las'); print('normalize, buffer',b,'points',len(a),len(q),'xyz in one only',len(set(map(tuple,a))-set(map(tuple,q))))
