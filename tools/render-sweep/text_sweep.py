import os,subprocess,sys,re,json,difflib,random,unicodedata
T=os.environ.get('SWEEP_DIR','/tmp/re-sweep'); RE=os.environ.get('RE_BIN',T+'/re-blood'); TXT=os.environ.get('TXT_BIN',T+'/txt')
books=sorted(os.path.join(r,f) for r,_,fs in os.walk(os.path.expanduser(os.environ.get('BOOKS','~/Documents/books'))) for f in fs if f.lower().endswith('.pdf'))
fr=[float(x) for x in (sys.argv[1] if len(sys.argv)>1 else '0.1,0.5,0.9').split(',')]
random.seed(7)
def run(cmd,to=60):
    try:
        p=subprocess.run(cmd,capture_output=True,timeout=to,stdin=subprocess.DEVNULL); return p.returncode,p.stdout.decode('utf8','replace'),p.stderr.decode('utf8','replace')
    except subprocess.TimeoutExpired: return -9,'','TIMEOUT'
def words(s):
    s=unicodedata.normalize('NFKC',s).replace('\u00ad','').replace('-','')
    return s.split()
rows=[]
for bi,b in enumerate(books):
    rc,out,_=run([RE,b,'1','0.2',T+'/sw.png']); m=re.search(r'pages=(\d+)',out)
    if not m: rows.append(dict(book=bi,page=0,status='open-fail')); continue
    n=int(m.group(1))
    for f in fr:
        pg=max(1,min(n,int(n*f)+1))
        rc,ours,err=run([RE,'text',b,str(pg)])
        rc2,ref,err2=run([TXT,b,str(pg)])
        row=dict(book=bi,page=pg)
        if rc!=0: row.update(status='fail',err=err.strip()[-100:]); rows.append(row); continue
        a,c=words(ours),words(ref)
        row['ref_words']=len(c); row['our_words']=len(a)
        row['ratio']=difflib.SequenceMatcher(None,a,c,autojunk=False).ratio() if (a or c) else 1.0
        ja,jc=''.join(a),''.join(c)
        row['char_ratio']=difflib.SequenceMatcher(None,ja,jc,autojunk=False).ratio() if (ja or jc) and len(ja)+len(jc)<20000 else row['ratio']
        row['fffd']=ours.count('\ufffd')
        cand=[w for w in set(c) if re.fullmatch(r'[A-Za-z]{5,12}',w)]
        qs=random.sample(sorted(cand),min(3,len(cand)))
        if qs:
            flat=' '.join(re.sub(r'-\s*\n\s*','',ref).split()).lower(); flat2=' '.join(ref.split()).lower()
            refhits=[max(flat.count(q.lower()),flat2.count(q.lower())) for q in qs]
            ourhits=[]
            for q in qs:
                _,o3,_=run([RE,'search',b,str(pg),q]); mm=re.search(r'hits=(\d+)',o3); ourhits.append(int(mm.group(1)) if mm else -1)
            row['search']=list(zip(qs,refhits,ourhits)); row['search_ok']=sum(1 for x,y in zip(refhits,ourhits) if x==y); row['search_n']=len(qs)
        row['status']='ok'; rows.append(row)
json.dump(rows,open(T+'/tsweep.json','w'))
ok=[r for r in rows if r['status']=='ok']; txt=[r for r in ok if r['ref_words']>=20]
print('pages',len(rows),'ok',len(ok),'with text (>=20 words in mupdf)',len(txt))
def q(v,p): v=sorted(v); return v[int(len(v)*p)] if v else None
print('word ratio: median %.3f p10 %.3f min %.3f'%(q([r['ratio'] for r in txt],.5),q([r['ratio'] for r in txt],.1),min(r['ratio'] for r in txt)))
print('char ratio (spaces ignored): median %.3f p10 %.3f'%(q([r['char_ratio'] for r in txt],.5),q([r['char_ratio'] for r in txt],.1)))
print('pages word ratio >=0.98:',sum(1 for r in txt if r['ratio']>=.98),' >=0.90:',sum(1 for r in txt if r['ratio']>=.9),' <0.5:',sum(1 for r in txt if r['ratio']<.5))
print('pages with U+FFFD:',sum(1 for r in ok if r['fffd']),'search queries',sum(r.get('search_n',0) for r in ok),'same hit count',sum(r.get('search_ok',0) for r in ok))
for r in rows:
    if r['status']!='ok': print(r)
for r in sorted(txt,key=lambda r:r['ratio'])[:18]: print({k:(round(v,3) if isinstance(v,float) else v) for k,v in r.items() if k not in('status','search')})
