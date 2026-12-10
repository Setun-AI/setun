"""Actual import-free guest memory acceptance, not native fallback."""
import copy, hashlib, json, pathlib
import wasmtime
path=pathlib.Path(__file__).resolve().parents[1]/'artifacts/setun_guest.wasm'
c=wasmtime.Config();c.consume_fuel=True
e=wasmtime.Engine(c);m=wasmtime.Module.from_file(e,str(path));assert not m.imports
s=wasmtime.Store(e);s.set_limits(memory_size=64*1024*1024);s.set_fuel(2_000_000_000)
x=wasmtime.Instance(s,m,[]).exports(s)
records=[]
def call(q):
 s.set_fuel(2_000_000_000);data=json.dumps(q,allow_nan=False).encode();p=x['alloc'](s,len(data));assert p;x['memory'].write(s,data,p);v=x['run'](s,p,len(data))&((1<<64)-1);out=json.loads(bytes(x['memory'].read(s,v>>32,(v>>32)+(v&0xffffffff))));records.append(out);return out
def req(op,tasks=None,cursor=None,version=0,ids=None,children=None):
 return dict(mode='mem',protocol_version=1,project='p',branch='b',session='s',command_id='c',version=version,cursor=cursor,reserved_ids=ids or [],tasks=tasks or [],facts=[],children=children or [],catalog_complete=True,next_cursor=None,op=op)
def ok(q):
 o=call(q);assert o['ok'],o;return o['mem']
a=ok(req(dict(op='todo',title='plan',children=['first','second'],parent_id=None),ids=['p1','c1','c2']))
tasks={t['id']:t for t in a['task_writes']}
a=ok(req(dict(op='next'),list(tasks.values()),version=1));assert a['effect']['ancestry']==['p1'];tasks.update({t['id']:t for t in a['task_writes']})
a=ok(req(dict(op='next'),list(tasks.values()),'p1',2));assert a['effect']['ancestry']==['p1','c1'];tasks.update({t['id']:t for t in a['task_writes']})
a=ok(req(dict(op='think',text='Port issue',evidence=['exec:1']),list(tasks.values()),'c1',3,['f1']));f=a['fact_writes'];assert f[0]['task_id']=='c1'
q=req(dict(op='recall',query='PORT',cursor=None),version=4);q['facts']=f;assert ok(q)['facts']==f
q=req(dict(op='pop',result='done',evidence=[],unresolved=[]),list(tasks.values()),'c1',4,children=[dict(parent_id='c1',version=4,total=0,open=0,active=0,complete=True)])
a=ok(q);assert a['effect']['kind']=='return';tasks.update({t['id']:t for t in a['task_writes']})
for mutate in ['owner','open','incomplete','stale']:
 bad=copy.deepcopy(q)
 if mutate=='owner':bad['session']='other'
 elif mutate=='open':bad['children'][0].update(total=1,open=1)
 elif mutate=='incomplete':bad['children'][0]['complete']=False
 else:bad['children'][0]['version']=3
 assert not call(bad)['ok'],mutate
# Historical catalog can exceed resident page cap: pop parent with 1000 done children omitted.
parent=copy.deepcopy(tasks['p1'])
q=req(dict(op='pop',result='all done',evidence=[],unresolved=[]),[parent],'p1',1005,children=[dict(parent_id='p1',version=1005,total=1000,open=0,active=0,complete=True)])
assert ok(q)['task_writes'][0]['status']=='done'
for op in [dict(op='show',task_id=None,cursor=None),dict(op='push',task_id='c2'),dict(op='fact',text='workspace fact',evidence=[])]:
 q=req(op,list(tasks.values()),'p1',5,['f2']);assert call(q)['ok']
a=ok(req(dict(op='reopen',task_id='c1'),list(tasks.values()),'p1',5));assert a['task_writes'][0]['episode']==1
# Sequential historical catalog: only relevant current record crosses ABI.
for i in range(1000):
 base=10+i*3;tid=f'history:{i}'
 a=ok(req(dict(op='todo',title='unit',children=[],parent_id=None),version=base,ids=[tid]));t=a['task_writes']
 a=ok(req(dict(op='next'),t,version=base+1));t=a['task_writes']
 a=ok(req(dict(op='pop',result='done',evidence=[],unresolved=[]),t,tid,base+2,children=[dict(parent_id=tid,version=base+2,total=0,open=0,active=0,complete=True)]));assert a['task_writes'][0]['status']=='done'
print(json.dumps(dict(sha256=hashlib.sha256(path.read_bytes()).hexdigest(),imports=len(m.imports),exports=[a.name for a in m.exports],calls=len(records),passed=True),indent=2))
