# Two seeds in a cell, and triangles in chunks.
exec(open('/runs/fh.py').read())
# two seeds in one cell: seeds of points in a window of 2 m, cells of 5 m
def case(f,ws,res):
    rm()
    if os.path.exists(J): os.remove(J)
    run(D+f+'.las',[rst(res=res),lm(J,ws),{"algoname":"region_growing","uid":"g","connect1":"r","connect2":"lm","th_tree":2,"th_seed":.45,"th_cr":.55,"max_cr":20,"output":g,"filter":[""]}])
    a,_=ras(g); ids={i for i,*_ in raw(J)}; print(f,'ws',ws,'cells of',res,'trees',len(ids),'with a crown',len(ids&{int(v) for v in np.unique(a) if v!=-9999}),flush=True)
case('MixedConifer',2,5); case('MixedConifer',3,1); case('Megaplot',3,1); case('Megaplot',5,1)
# the triangles of chunks together, against one chunk
def mesh(**k):
    o='/runs/m.geojson'
    if os.path.exists(o): os.remove(o)
    run(D+'Topography.las',[tri(out=o)],**k); n=collections.Counter()
    for x in json.load(open(o))['features']:
        for t in x['geometry']['coordinates']: n[tuple(sorted((round(a,2),round(b,2)) for a,b,*_ in t[0][:3]))]+=1
    return n
A=mesh()
for c,b in ((100,0),(100,20),(100,60)):
    B_=mesh(chunk=c,buffer=b); print('triangles: one chunk',len(A),'chunks',c,'buffer',b,'written',sum(B_.values()),'different',len(B_),'missing',len(set(A)-set(B_)),'others',len(set(B_)-set(A)),flush=True)
