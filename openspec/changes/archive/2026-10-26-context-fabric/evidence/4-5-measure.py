import json,subprocess,re,sys
base=sys.argv[1] if len(sys.argv)>1 else '.'  # directory of the *.compiled.json answers, rendered.json; rows.json is written there
base=base.rstrip('/')+'/'
merges={'mar31':'2fa10b198ff1eccc513b352a09a9835a0ccc3e95','mar12':'1c6d746636589c9ade5ef166481bb3cb14dae482','mro12':'87a0043a18426fa63909fba2bc20a80f3e871bc6','mar41':'5dac87cd8e700de5f29aeca282c22bb17fa0fabd','mro11':'4282acdc8749e30deb69234e6f2b51891dd6ffbb','art12':'7c9bc8a29e31ea650687f9acf3064a0b83dfe7a7','mar71':'68706174b8a82f821f4e26cda52f61a719d77bcb','art11':'9c31ea9571b0b7f6845242204f862e25a6f1eb2a','mar69':'8339ca89a17aa1da01ef7b787269fbf5f72ff12a','peb21':'a185fe62ed8ffb46352e44aba7671c0620c18f20','peb15':'dd8fd28100631817db1facc1730c1a7700b8a984','hte41':'dc57e3fc0731725f0ae6af64e9ed3a825b7b9190'}
rend=json.load(open(base+'rendered.json'))
CODE=re.compile(r'\.(rs|ts|tsx|sql|sh|yaml|yml|toml|py)$')
def fit(items,b):
    inc=[];used=0;out=[]
    for i in items:
        if used+i['tokens']<=b: inc.append(i);used+=i['tokens']
        else: out.append(i)
    return inc,out,used
def paths_of(i):
    k=i['key']
    if k.startswith('scope_file:'): return [('scope',k[11:])]
    if k.startswith('code:'): return [('code',k.split(':',2)[2].rsplit(':',1)[0])]
    if k.startswith('file:'): return [('file',k.split(':',2)[2])]
    return []
rows=[]
for n,mc in merges.items():
    st=subprocess.run(['git','diff','--name-status',mc+'^1',mc],capture_output=True,text=True).stdout.split('\n')
    mod=[l.split('\t')[1] for l in st if l.startswith('M\t') and CODE.search(l.split('\t')[1])]
    add=[l for l in st if l.startswith('A\t')]
    d=json.load(open(base+n+'.compiled.json')); items=d['manifest']['items']
    tasktext=d['contents'][[i['key'] for i in items if i['key'].startswith('task:')][0]]
    named=[p for p in mod if p in tasktext or p.split('/')[-1] in tasktext]
    unnamed=[p for p in mod if p not in named]
    inc,out,used=fit(items,6000)
    full_scope={p for i in items for t,p in paths_of(i) if t=='scope'}
    comp_scope={p for i in inc for t,p in paths_of(i) if t=='scope'}
    comp_hit={p for i in inc for t,p in paths_of(i) if t in('code','file')}
    full_hit={p for i in items for t,p in paths_of(i) if t in('code','file')}
    r=rend[n]; base_shown=set(r['shown_paths']) if r else set()
    rows.append(dict(n=n,mod=len(mod),named=len(named),unnamed=len(unnamed),
      base_hit=len([p for p in mod if p in base_shown]),base_hit_unnamed=len([p for p in unnamed if p in base_shown]),
      comp_scope=len([p for p in mod if p in comp_scope]),comp_hit=len([p for p in mod if p in comp_hit and p not in comp_scope]),
      comp_hit_unnamed=len([p for p in unnamed if p in comp_scope or p in comp_hit]),
      full_scope=len([p for p in mod if p in full_scope]),full_hit=len([p for p in mod if p in full_hit and p not in full_scope]),
      base_tok=(r['chars']//4 if r else 0),comp_tok=used,full_tok=sum(i['tokens'] for i in items),
      scope_n=len(full_scope),added=len(add),full_unnamed=len([p for p in unnamed if p in full_scope or p in full_hit]),comp_named=len([p for p in named if p in comp_scope or p in comp_hit]),base_named=len([p for p in named if p in base_shown])))
keys=list(rows[0].keys())
print('\t'.join(keys))
for r in rows: print('\t'.join(str(r[k]) for k in keys))
tot={k:sum(r[k] for r in rows) for k in keys if k!='n'}
print('TOT',tot)
json.dump(rows,open(base+'rows.json','w'))

# 4.5: separate "in the pack" and "named in the not-shown list". The list is the one the worker prompt builds (3.8):
# keys of files (scope_file, code, file) first, then the rest, in manifest order; 30 names at most.
def ordered(keys):
    is_file=lambda k: k.startswith(('scope_file:','code:','file:'))
    return [k for k in keys if is_file(k)]+[k for k in keys if not is_file(k)]
tot=dict(pack=0,named30=0,named_all=0)
per=[]
for n,mc in merges.items():
    st=subprocess.run(['git','diff','--name-status',mc+'^1',mc],capture_output=True,text=True).stdout.split('\n')
    mod=[l.split('\t')[1] for l in st if l.startswith('M\t') and CODE.search(l.split('\t')[1])]
    items=json.load(open(base+n+'.compiled.json'))['manifest']['items']
    inc,out,used=fit(items,6000)
    by_key={i['key']:i for i in out}
    first30=[by_key[k] for k in ordered([i['key'] for i in out])[:30]]
    pk={p for i in inc for t,p in paths_of(i)}
    o30={p for i in first30 for t,p in paths_of(i)}
    oall={p for i in out for t,p in paths_of(i)}
    a=len([p for p in mod if p in pk]); b=len([p for p in mod if p in o30 and p not in pk]); c=len([p for p in mod if p in oall and p not in pk])
    tot['pack']+=a; tot['named30']+=b; tot['named_all']+=c; per.append((n,len(mod),a,b,c))
print('4.5 per task (modified, in pack, named in first 30, named in all left_out):')
for x in per: print(*x)
print('4.5',tot)
