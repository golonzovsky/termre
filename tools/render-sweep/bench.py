import os,subprocess,json,sys
R=os.environ.get('MU','mupdf-out'); L=os.environ.get('BLOOD_LIB','blood-out'); HERE=os.path.dirname(os.path.abspath(__file__)); OUT=os.environ.get('SWEEP_DIR','/tmp/re-sweep'); os.makedirs(OUT,exist_ok=True)
subprocess.run(['/usr/bin/cc','-O2','-w','-I'+R+'/include','-I'+L,HERE+'/bench.c',L+'/libre.a',R+'/lib/libmupdf.a',R+'/lib/libmupdf-third.a','-lm','-lc++' if sys.platform=='darwin' else '-lstdc++','-o',OUT+'/bench'],check=True)
books=sorted(os.path.join(r,f) for r,_,fs in os.walk(os.path.expanduser(os.environ.get('BOOKS','~/Documents/books'))) for f in fs if f.lower().endswith('.pdf'))
o=subprocess.run([OUT+'/bench']+books,capture_output=True,text=True,timeout=3000).stdout
rows=[json.loads(l) for l in o.split('\n') if l.startswith('{"book"')]
json.dump(rows,open(OUT+'/bench.json','w'))
def q(v,p): v=sorted(v); return v[min(len(v)-1,int(len(v)*p))]
for ps,name in ((0,'first visit'),(1,'revisit')):
    r=[x for x in rows if x['pass']==ps and x['ok'] and x['mupdf']>=0]
    b=[x['blood'] for x in r]; m=[x['mupdf'] for x in r]
    print('%-11s pages %d | blood median %.1f p90 %.1f p99 %.1f max %.0f total %.1fs | mupdf median %.1f p90 %.1f p99 %.1f max %.0f total %.1fs | blood faster on %d%%'%(name,len(r),q(b,.5),q(b,.9),q(b,.99),max(b),sum(b)/1e3,q(m,.5),q(m,.9),q(m,.99),max(m),sum(m)/1e3,100*sum(1 for x in r if x['blood']<x['mupdf'])//len(r)))
print('failed blood draws',sum(1 for x in rows if not x['ok']))
from collections import defaultdict
per=defaultdict(lambda:[0,0])
for x in rows:
    if x['pass']==0: per[x['book']][0]+=x['blood']; per[x['book']][1]+=x['mupdf']
worst=sorted(per.items(),key=lambda kv:kv[1][0]-kv[1][1])[-8:]
print('books costing blood most (book, blood ms, mupdf ms for 20 pages):',[(k,round(v[0]),round(v[1])) for k,v in worst])
