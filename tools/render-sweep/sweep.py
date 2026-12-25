import os,subprocess,sys,re,json,time
T=os.environ.get('SWEEP_DIR','/tmp/re-sweep'); os.makedirs(T,exist_ok=True); RE=os.environ.get('RE_BIN',T+'/re-blood'); CMP=os.environ.get('CMP_BIN',T+'/cmp')
books=[]
for r,_,fs in os.walk(os.path.expanduser(os.environ.get('BOOKS','~/Documents/books'))):
    for f in fs:
        if f.lower().endswith('.pdf'): books.append(os.path.join(r,f))
books.sort()
fr=[float(x) for x in (sys.argv[1] if len(sys.argv)>1 else '0.1,0.5,0.9').split(',')]
rows=[]
def run(cmd,to=60):
    try:
        t=time.time(); p=subprocess.run(cmd,capture_output=True,text=True,timeout=to,stdin=subprocess.DEVNULL); return p.returncode,p.stdout+p.stderr,time.time()-t
    except subprocess.TimeoutExpired: return -9,'TIMEOUT',to
for bi,b in enumerate(books):
    rc,out,_=run([RE,b,'1','1',T+'/sw.png'])
    m=re.search(r'pages=(\d+)',out)
    if not m: rows.append(dict(book=bi,page=0,status='open-fail',rc=rc,out=out.strip()[-120:])); continue
    n=int(m.group(1))
    for f in fr:
        pg=max(1,min(n,int(n*f)+1))
        rc,out,dt=run([RE,b,str(pg),'2',T+'/sw.png'])
        row=dict(book=bi,page=pg,rc=rc)
        if rc!=0: row['status']='render-fail'; row['out']=out.strip()[-160:]; rows.append(row); continue
        for k,v in re.findall(r'(\w+)=(\d+)',out): row[k]=int(v)
        rc2,o2,_=run([CMP,b,str(pg),'2',T+'/sw.png'])
        m=re.search(r'mean_diff=([\d.]+) big_diff_px=([\d.]+)% ink_px=([\d.]+)% mupdf_ms=(\d+)',o2)
        if m: row.update(status='ok',mean=float(m.group(1)),big=float(m.group(2)),ink=float(m.group(3)),mupdf_ms=int(m.group(4)))
        else: row.update(status='cmp-'+o2.split()[0] if o2.split() else 'cmp-fail',out=o2.strip()[:100])
        rows.append(row)
json.dump(rows,open(T+'/sweep.json','w'))
tot=len(rows); ok=[r for r in rows if r['status']=='ok']
print('pages tried',tot,'rendered+compared',len(ok))
from collections import Counter
print('status',dict(Counter(r['status'] for r in rows)))
good=[r for r in ok if r['big']<3.0 and r['missing']==0 and r['fonts_failed']==0 and r['images']==0 and r['shadings']==0]
print('close match (big diff <3%, nothing skipped):',len(good))
print('pages with skipped images',sum(1 for r in ok if r['images']),'missing glyphs',sum(1 for r in ok if r['missing']),'failed fonts',sum(1 for r in ok if r['fonts_failed']),'shadings',sum(1 for r in ok if r['shadings']))
if ok:
    print('median render_ms blood',sorted(r['render_ms'] for r in ok)[len(ok)//2],'mupdf',sorted(r['mupdf_ms'] for r in ok)[len(ok)//2])
for r in rows:
    if r['status']!='ok': print(r)
for r in sorted(ok,key=lambda r:-r['big'])[:25]: print({k:r[k] for k in ('book','page','big','mean','ink','glyphs','missing','fonts_failed','images','shadings','render_ms','mupdf_ms')})
