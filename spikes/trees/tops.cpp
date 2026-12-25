// The tops of a cloud by two rules for equal heights: lasR's, in the order of the
// points, and one that looks at the window alone. tops file.las ws min_height
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cmath>
#include <vector>
#include <fstream>
#include <iterator>
using namespace std;
int main(int c,char**v){ ifstream f(v[1],ios::binary); vector<char> b((istreambuf_iterator<char>(f)),{});
 auto u=[&](size_t o,int n){unsigned long r=0;memcpy(&r,&b[o],n);return r;}; auto d=[&](size_t o){double r;memcpy(&r,&b[o],8);return r;};
 size_t off=u(96,4),len=u(105,2),n=u(107,4); double r=atof(v[2])/2,mh=atof(v[3]); vector<double>x(n),y(n);vector<int>z(n);
 for(size_t i=0;i<n;i++){int q[3];memcpy(q,&b[off+i*len],12);x[i]=q[0]*d(131)+d(155);y[i]=q[1]*d(139)+d(163);z[i]=q[2];}
 double x0=1e300,y0=1e300,x1=-1e300,y1=-1e300;for(size_t i=0;i<n;i++){x0=min(x0,x[i]);y0=min(y0,y[i]);x1=max(x1,x[i]);y1=max(y1,y[i]);}
 long nx=(x1-x0)/r+1,ny=(y1-y0)/r+1;vector<int>h(nx*ny,-1),nxt(n);
 for(size_t i=n;i-->0;){long k=long((y[i]-y0)/r)*nx+long((x[i]-x0)/r);nxt[i]=h[k];h[k]=i;}
 vector<char>g(n),l(n);long G=0,L=0,both=0,dup=0;
 for(size_t i=0;i<n;i++){ if(z[i]*d(147)+d(171)<mh)continue; long cx=(x[i]-x0)/r,cy=(y[i]-y0)/r; bool hi=false,eqg=false,eql=false,du=false;
  for(long a=max(0l,cy-1);a<=min(ny-1,cy+1)&&!hi;a++)for(long e=max(0l,cx-1);e<=min(nx-1,cx+1)&&!hi;e++)for(int j=h[a*nx+e];j>=0;j=nxt[j]){
   double p=(x[j]-x[i])*(x[j]-x[i])+(y[j]-y[i])*(y[j]-y[i]);if(p>=r*r)continue;if(z[j]>z[i]){hi=true;break;}
   if(z[j]==z[i]&&(size_t)j<i){ if(p==0)du=true; else if(g[j])eqg=true; eql=true;}}
  if(hi)continue; if(!eqg){g[i]=1;G++;dup+=du;} if(!eql){l[i]=1;L++;} if(!eqg&&!eql)both++; }
 printf("%s ws %s: lasR's rule %ld (%ld a second time at one place), by the window alone %ld, both %ld\n",v[1],v[2],G,dup,L,both);}
