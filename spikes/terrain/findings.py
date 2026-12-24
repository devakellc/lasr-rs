# findings.py make writes the rasters for findings.R, findings.py check looks at its results.
import sys,subprocess
from compare import *
from osgeo import osr
D='/runs/f2_'
def head(f):
    b=open(f,'rb').read(400); return np.frombuffer(b,'<f8',12,131)
h=head('/data/lasr/Topography.las'); sx,sy,_,ox,oy,_=h[:6]; xM,xm,yM,ym=h[6:10]
geo={'al':(10.,10.,0.,0.),'half':(10.,10.,4.,4.),'rect':(10.,5.,0.,0.)}
if sys.argv[1]=='make':
    for n,(rx,ry,dx,dy) in geo.items():
        x0=np.floor(xm/10)*10-20+dx; y1=np.ceil(yM/10)*10+20+dy
        W,H=int((xM-x0)/rx)+4,int((y1-ym)/ry)+4
        d=gdal.GetDriverByName('GTiff').Create(D+n+'.tif',W,H,1,gdal.GDT_Float32); d.SetGeoTransform((x0,rx,0,y1,0,-ry)); d.GetRasterBand(1).WriteArray(np.arange(W*H,dtype='f4').reshape(H,W)); d.GetRasterBand(1).SetNoDataValue(-9999); d=None
else:
    for n in geo:
        d=gdal.Open(D+n+'.tif'); g=d.GetGeoTransform(); a=d.ReadAsArray()
        b=open(D+n+'.las','rb').read(); u=lambda o,k:int.from_bytes(b[o:o+k],'little'); off,l=u(96,4),u(105,2)
        r=np.frombuffer(b,np.uint8,(len(b)-off)//l*l,off).reshape(-1,l)
        q=r[:,:12].copy().view('<i4'); v=r[:,-8:].copy().view('<f8')[:,0]; hh=np.frombuffer(b,'<f8',6,131)
        X=q[:,0]*hh[0]+hh[3]; Y=q[:,1]*hh[1]+hh[4]
        c=np.floor((X-g[0])/g[1]).astype(int); w=np.floor((g[3]-Y)/-g[5]).astype(int)
        t=a[w,c]; ok=v==t; bad=~ok
        dc=(v%a.shape[1]-c)[bad]; dw=(v//a.shape[1]-w)[bad]
        print(n,'points',len(v),'value of their own cell',int(ok.sum()),'column shifts',np.unique(dc[:],return_counts=True)[0][:8],'row shifts',np.unique(dw,return_counts=True)[0][:8],'no value',int((v==-9999).sum()))
    o=las('/data/lasr/Topography.las')
    rb=open('/data/lasr/Topography.las','rb').read(); u=lambda a,k:int.from_bytes(rb[a:a+k],'little'); off,l=u(96,4),u(105,2)
    R=np.frombuffer(rb,np.uint8,(len(rb)-off)//l*l,off).reshape(-1,l); first=(R[:,14]&7)==1; g2=(o[1]==2)
    z,c,_=las(D+'ptd.las'); print('ptd filter first: not first',int((~first).sum()),'of which class 2 before',int((~first&g2).sum()),'and after',int((~first&(c==2)).sum()),'classes changed among them',int((c!=o[1])[~first].sum()))
    a,b=las(D+'topo.las')[0],las(D+'matrix.las')[0]
    print('identity matrix: points moved',int((a!=b).any(1).sum()),'of',len(a))
    c=las(D+'grid.las')[1]; print('filter_grid on ground: points left',len(c),'of',len(a),'classes',np.unique(c))
    for n in ('sor','csf','ptd'):
        p,q=(las(f'{D}{n}_chunks{k}.las') for k in (0,100))
        p,q=(set(map(tuple,np.c_[t[0],t[1]])) for t in (p,q)); print(n,'chunks of 100 m: points that differ from the whole',len(p-q))
