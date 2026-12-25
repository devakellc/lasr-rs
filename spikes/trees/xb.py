# The extra bytes of a LAS file.
def xb(f):
    "the columns of the extra bytes of a LAS file"
    b=open(f,'rb').read(); u=lambda o,n:int.from_bytes(b[o:o+n],'little'); off,l=u(96,4),u(105,2); n=(len(b)-off)//l
    r=np.frombuffer(b,np.uint8,n*l,off).reshape(n,l); o=u(94,2); d={}
    for _ in range(u(100,4)):
        rid,ln=u(o+18,2),u(o+20,2)
        if rid==4 and b[o+2:o+10]==b'LASF_Spe':
            T={0:None,1:1,2:1,3:2,4:2,5:4,6:4,7:8,8:8,9:4,10:8}; at=[]
            for i in range(ln//192):
                q=o+54+192*i; at.append((b[q+4:q+36].rstrip(b'\0').decode(),b[q+2]))
            p=l-sum(T[t] or 0 for _,t in at)
            for a,t in at:
                if t==9: d[a]=r[:,p:p+4].copy().view('<f4')[:,0]
                p+=T[t] or 0
        o+=54+ln
    d['key']=r[:,:20]; return d
